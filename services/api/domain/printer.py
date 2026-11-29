"""Single-owner printer coordinator and normalized observation store."""

from __future__ import annotations

import logging
import os
import threading
import time
from dataclasses import asdict
from pathlib import Path

from services.api.adapters.printers import CAPABILITIES, PHYSICAL, TERMINAL, AdapterError, Observation, capabilities
from services.api.adapters.printers.p2s_lan import P2SLan, valid_host
from services.api.adapters.printers.simulator import Simulator
from services.api.core import ApiError, ProcessLock, digest, json_text, new_id, utcnow

from .printer_dispatch import Dispatch
from .printer_types import iso, obj, problem, required
from .printer_workflows import Workflows

FRESH_FOR = 12.0
log = logging.getLogger(__name__)


class PrinterService(Dispatch, Workflows):
    def __init__(self, db, assets, secrets, *, clock=time.time, background=True, adapter_factory=None,
                 simulator_enabled=True, device_lock_dir=None):
        self.db, self.assets, self.secrets = db, assets, secrets
        self.clock, self.background, self.simulator_enabled = clock, background, simulator_enabled
        self._factory = adapter_factory or self._build_adapter
        self._lock = ProcessLock(db.root / 'printer-transport.lock')
        self._lifecycle = threading.Lock()
        self._gate = threading.RLock()
        self._dispatch_guard = threading.Lock()
        self._observer_guard = threading.Lock()
        self._quit, self._wake = threading.Event(), threading.Event()
        self._adapters = {}
        self._device_lock_dir = device_lock_dir or Path.home() / '.vocs-3d-studio-printers'
        self._device_locks = {}
        self._camera_sessions = {}
        self._threads = []
        self._owner, self._pid = None, None

    def start(self) -> bool:
        """Return false for an observer-only process; never steal a stale-looking lock."""
        with self._lifecycle:
            if self.owns_transport:
                return True
            if self._pid is not None or not self._lock.acquire():
                return False
            try:
                with self._gate:
                    self._quit.clear()
                    self._wake.clear()
                    self._recover(self.db.root / 'restore-hold')
                    self._owner, self._pid = new_id(), os.getpid()
                if self.background:
                    self._threads = [threading.Thread(target=target, name=name, daemon=True) for name, target in (
                        ('printer-observe', self._observe_loop), ('printer-dispatch', self._dispatch_loop),
                    )]
                    for thread in self._threads:
                        thread.start()
            except BaseException:
                self._stop()
                raise
            return True

    def close(self) -> None:
        with self._lifecycle:
            if self._pid is not None and self._pid != os.getpid():
                return  # Don't close a parent coordinator or join its threads after a fork.
            self._stop()

    def _stop(self):
        self._quit.set()
        self._wake.set()
        for thread in self._threads:
            if thread.ident is not None:
                thread.join()
        self._threads.clear()
        # Also drain callers of dispatch_once()/observe_once() in a fixture.
        with self._dispatch_guard, self._observer_guard, self._gate:
            for _, adapter in self._adapters.values():
                adapter.close()
            self._adapters.clear()
            for lock in self._device_locks.values():
                lock.close()
            self._device_locks.clear()
            self._camera_sessions.clear()
            self._owner, self._pid = None, None
            self._lock.close()

    @property
    def owns_transport(self) -> bool:
        return self._owner is not None and self._pid == os.getpid() and not self._quit.is_set()

    def _need_owner(self):
        if not self.owns_transport:
            raise problem('PRINTER_TRANSPORT_NOT_OWNED', 'The active printer coordinator is unavailable here.', status=503, retryable=True)

    def _observe_loop(self):
        while not self._quit.is_set():
            try:
                self.observe_once()
            except Exception:
                log.error('Printer observation tick failed; previous samples will expire.')
            self._quit.wait(0.4)

    def _dispatch_loop(self):
        while not self._quit.is_set():
            try:
                did_work = self.dispatch_once()
            except Exception:
                log.error('Printer dispatch tick failed; durable markers are never replayed.')
                did_work = False
            if not did_work:
                self._wake.wait(0.4)
                self._wake.clear()

    @staticmethod
    def _row(conn, workspace, printer_id):
        return required(conn.execute('SELECT * FROM printers WHERE workspace_id=? AND id=?', (workspace, printer_id)).fetchone())

    @staticmethod
    def _configured_model(row):
        return 'P2S Simulator' if row['adapter'] == 'simulator' else 'P2S'

    def _build_adapter(self, row):
        if row['adapter'] == 'simulator':
            return Simulator(row['serial'], self.clock)
        return P2SLan(row['host'], row['serial'], row['pin'], lambda: self.secrets.get(row['secret_ref']), self.clock)

    def _adapter(self, row):
        if row['adapter'] == 'p2s_lan' and row['id'] not in self._device_locks:
            # Independent of the state root, so a second install/restore under the
            # same OS account also cannot obtain this physical serial's transport.
            try:
                self._device_lock_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
                lock = ProcessLock(self._device_lock_dir / (digest(['P2S', row['serial'].casefold()]) + '.lock'))
                acquired = lock.acquire()
            except OSError:
                acquired = False
            if not acquired:
                raise problem('PRINTER_DEVICE_LOCKED', 'Close the other coordinator or check the printer lock directory.', retryable=True)
            self._device_locks[row['id']] = lock
        cached = self._adapters.get(row['id'])
        if cached is None or cached[0] != row['connection_revision']:
            if cached:
                cached[1].close()
            cached = (row['connection_revision'], self._factory(dict(row)))
            self._adapters[row['id']] = cached
        return cached[1]

    def _observe_under_gate(self, workspace, printer_id, *, completed_remap=False):
        """Use a new sample where possible; passive MQTT only exposes received samples."""
        self._need_owner()
        with self.db.tx() as conn:
            row = self._row(conn, workspace, printer_id)
            if completed_remap:
                self._require_review_simulator(row, 'completed print')
            adapter = self._adapter(row)
            sample = adapter.request_snapshot()
            self._save_observation(conn, row, sample, adapter.capabilities(sample), reconcile=not completed_remap)
        return adapter

    def observe_once(self) -> None:
        with self._observer_guard:
            if not self.owns_transport:
                return
            with self.db.read() as conn:
                devices = conn.execute('SELECT * FROM printers ORDER BY id').fetchall()
            for old in devices:
                # Only the observer thread owns MQTT polling. Don't hold the shared
                # gate or a SQLite write transaction over a DNS/TLS round trip.
                with self._gate:
                    if not self.owns_transport:
                        return
                    with self.db.read() as conn:
                        row = self._row(conn, old['workspace_id'], old['id'])
                    try:
                        adapter = self._adapter(row)
                    except ApiError as exc:
                        sample = Observation('UNREACHABLE', issue=exc.code)
                        with self.db.tx() as conn:
                            self._save_observation(conn, row, sample, capabilities(sample, 'p2s-lan-passive/1', {}, 'Device transport not owned.'))
                        continue
                try:
                    adapter.poll()
                except AdapterError:
                    continue  # A previously usable sample ages out rather than being renewed.
                with self._gate, self.db.tx() as conn:
                    if not self.owns_transport:
                        return
                    current = self._row(conn, old['workspace_id'], old['id'])
                    if current['connection_revision'] == row['connection_revision']:
                        sample = adapter.request_snapshot()
                        self._save_observation(conn, current, sample, adapter.capabilities(sample))

    def _save_observation(self, conn, row, sample, caps, *, reconcile=True):
        now = self.clock()
        obs = asdict(sample)
        obs['trays'] = list(obs['trays'])
        if obs['identity_verified'] and (obs['serial'], obs['model']) != (row['serial'], self._configured_model(row)):
            obs['connection'], obs['identity_verified'], obs['issue'] = 'AUTH_FAILED', False, 'PRINTER_IDENTITY_MISMATCH'
        if not self._is_sample_fresh(obs, now) or not obs['identity_verified']:
            # Keep diagnostic timestamp/status but nothing stale becomes a new job or configuration fact.
            if obs['connection'] != 'READY' or not obs['identity_verified']:
                obs.update(execution='UNKNOWN', job=None, inventory_complete=False)
        old = obj(row['observation'], {})
        revision = row['inventory_revision']
        signature = row['inventory_hash']
        if obs['inventory_complete'] and self._is_sample_fresh(obs, now) and obs['identity_verified']:
            physical_signature = digest(sorted(obs['trays'], key=lambda t: (t['amsUnitId'], t['trayId'])))
            if signature != physical_signature:
                signature, revision = physical_signature, revision + 1
        old_time, new_time = old.get('sampled_at'), obs['sampled_at']
        safety = row['safety_revision']
        if (row['observation_owner'] != self._owner or self._safety_snapshot(old) != self._safety_snapshot(obs)
                or (old_time is not None and new_time is not None and new_time - old_time > FRESH_FOR)):
            safety += 1
        if self._is_sample_fresh(obs, now) and obs['identity_verified']:
            self._invalidate_contradicted_facts(conn, row, obs, signature)
        if row['adapter'] == 'simulator' and not self.simulator_enabled:
            caps = capabilities(sample, caps['adapterVersion'], {}, 'Simulator is disabled by the server configuration.')
        if (old != obs or row['observation_owner'] != self._owner or obj(row['capabilities']) != caps
                or safety != row['safety_revision'] or revision != row['inventory_revision']):
            conn.execute('''UPDATE printers SET observation=?,observation_owner=?,capabilities=?,safety_revision=?,
                            inventory_hash=?,inventory_revision=? WHERE id=?''',
                         (json_text(obs), self._owner, json_text(caps), safety, signature, revision, row['id']))
        # Completed remap consumes fresh inventory only. The normal observer
        # owns reconciliation, including timeouts, even if enqueue is refused.
        if reconcile:
            if self._is_sample_fresh(obs, now) and obs['identity_verified']:
                self._apply_observed_jobs(conn, row, obs)
            self._expire_unobserved(conn, row, now)

    @staticmethod
    def _invalidate_contradicted_facts(conn, row, obs, signature):
        previous = obj(row['readiness'], {})
        facts = dict(previous)
        if previous and (previous.get('firmware') != obs['firmware'] or previous.get('connectionRevision') != row['connection_revision']):
            facts = {}
        if facts:
            if obs['nozzle_mm'] is not None and facts.get('nozzleMm') not in (None, obs['nozzle_mm']):
                facts['nozzleMm'] = None
            if obs['plate_type'] is not None and facts.get('plateType') not in (None, obs['plate_type']):
                facts['plateType'] = None
            if facts.get('inventoryHash') != signature:
                facts.update(inventoryHash=signature, spools=[])
        if facts != previous:
            conn.execute('UPDATE printers SET readiness=?,readiness_revision=readiness_revision+1 WHERE id=?',
                         (json_text(facts), row['id']))

    @staticmethod
    def _safety_snapshot(obs):
        return tuple(obs.get(key) for key in (
            'connection', 'serial', 'model', 'firmware', 'identity_verified', 'execution', 'job', 'inventory_complete',
            'nozzle_mm', 'plate_type', 'control', 'transfer',
        ))

    @staticmethod
    def _is_sample_fresh(obs, now):
        at = obs.get('sampled_at')
        return obs.get('connection') == 'READY' and at is not None and 0 <= now - at <= FRESH_FOR

    def _fresh(self, row):
        obs = obj(row['observation'], {})
        return self.owns_transport and row['observation_owner'] == self._owner and self._is_sample_fresh(obs, self.clock())

    def _require_fresh(self, row):
        obs = obj(row['observation'], {})
        if obs.get('connection') == 'AUTH_FAILED' and row['observation_owner'] == self._owner:
            raise problem(obs.get('issue') or 'PRINTER_IDENTITY_MISMATCH', 'Verify printer identity, certificate and credentials.')
        if not self._fresh(row):
            raise problem('PRINTER_STATUS_STALE', 'Wait for a fresh printer observation before trying again.', retryable=True)
        if not obs.get('identity_verified'):
            raise problem('PRINTER_IDENTITY_UNVERIFIED', 'Verify the configured printer identity.')
        if obs['execution'] == 'UNKNOWN':
            raise problem('PRINTER_EXECUTION_UNKNOWN', 'Wait for a report with a known printer execution state.', retryable=True)
        return obs

    @staticmethod
    def _require_idle(obs):
        if obs['execution'] not in TERMINAL | {'IDLE'}:
            raise problem('PRINTER_BUSY', 'Wait for the current print to finish; a paused print is still active.', retryable=True)

    @staticmethod
    def _require_capabilities(row, obs, *names):
        features = obj(row['capabilities'], {}).get('features', {})
        for name in names:
            if ((row['adapter'] == 'p2s_lan' and name in (*PHYSICAL, 'camera'))
                    or features.get(name, {}).get('state') != 'supported'):
                raise problem('PRINTER_CAPABILITY_UNVERIFIED', 'This capability is not validated for the printer and firmware.',
                              details={'capability': name, 'firmware': obs.get('firmware')})

    def _holds(self, conn, row, *, starts=True, controls=True, maintenance=True, restore=True, exclude=None):
        ident = row['id']
        if restore and conn.execute('SELECT 1 FROM printer_restore_holds WHERE printer_id=? AND released_at IS NULL', (ident,)).fetchone():
            raise problem('PRINTER_RESTORE_HOLD', 'Reconcile the restored printer and explicitly release its hold.')
        if maintenance and self._active_maintenance(conn, ident):
            raise problem('PRINTER_MAINTENANCE_HOLD', 'Complete maintenance and explicitly release its hold.')
        if starts and (attempt := self._inflight_start(conn, ident)) and attempt['id'] != exclude:
            if attempt['state'] in ('START_UNKNOWN', 'START_ACCEPTED', 'START_PENDING'):
                raise problem('PRINTER_START_UNRESOLVED', 'Reconcile the previous start before continuing.', details={'attemptId': attempt['id']})
            raise problem('PRINTER_SUBMISSION_BUSY', 'An accepted submission owns this printer.', retryable=True)
        if controls and (action := self._inflight_control(conn, ident)) and action['id'] != exclude:
            raise problem('PRINTER_CONTROL_UNRESOLVED', 'Observe or reconcile the previous job action.', details={'actionId': action['id']})

    @staticmethod
    def _binding(row):
        obs = obj(row['observation'], {})
        return {
            'serial': obs.get('serial'), 'model': obs.get('model'), 'firmware': obs.get('firmware'),
            'owner': row['observation_owner'], 'connectionRevision': row['connection_revision'],
            'readinessRevision': row['readiness_revision'], 'inventoryRevision': row['inventory_revision'],
            'safetyRevision': row['safety_revision'], 'capabilityHash': digest(obj(row['capabilities'])),
        }

    def _observed_status(self, row):
        obs = obj(row['observation'], asdict(Observation('CONNECTING')))
        fresh = self._fresh(row)
        state = 'STALE' if obs['connection'] == 'READY' and not fresh else obs['connection']
        caps = obj(row['capabilities'])
        if caps is None:
            # Report the selected adapter's gate even before the first observation.
            caps = capabilities(Observation(state), f'{row["adapter"]}/1', {}, 'Awaiting an observation.')
        return obs, fresh, state, caps

    def _view(self, conn, row) -> dict:
        obs, fresh, state, caps = self._observed_status(row)
        hold = self._restore_view(conn, row['id'])
        return {
            'id': row['id'], 'name': row['name'], 'adapter': row['adapter'], 'host': row['host'],
            'identity': {'serial': row['serial'], 'model': obs['model'] or ('P2S' if row['adapter'] == 'p2s_lan' else 'P2S Simulator'),
                         'firmware': obs['firmware'], 'verified': fresh and obs['identity_verified'],
                         'modelEvidence': 'configured' if row['adapter'] == 'p2s_lan' else 'simulator'},
            'capabilities': caps, 'transportOwned': self.owns_transport, 'configurationRevision': row['connection_revision'],
            'status': {'connection': state, 'observedAt': iso(obs['sampled_at']), 'fresh': fresh,
                       'execution': obs['execution'], 'job': obs['job'], 'progress': obs['progress'], 'remainingMinutes': obs['remaining_minutes'],
                       'temperatures': {'bedC': obs['bed_c'], 'nozzleC': obs['nozzle_c']}, 'freeBytes': obs['free_bytes'],
                       'health': {channel: obs[channel] for channel in ('control', 'transfer', 'camera')},
                       'issue': obs['issue'], 'diagnostics': obs['diagnostics']},
            'inventory': {'revision': row['inventory_revision'], 'complete': obs['inventory_complete'], 'trays': [
                {key: tray[key] for key in ('amsUnitId', 'trayId', 'material', 'color')} for tray in obs['trays']
            ]},
            'readiness': self._readiness_view(row, obs), 'restoreHold': hold,
            'maintenance': self._maintenance_view(self._active_maintenance(conn, row['id'])),
        }

    def get_printer(self, workspace, printer_id) -> dict:
        with self.db.read() as conn:
            return self._view(conn, self._row(conn, workspace, printer_id))

    def list_printers(self, workspace) -> dict:
        with self.db.read() as conn:
            return {'items': [self._view(conn, row) for row in conn.execute(
                'SELECT * FROM printers WHERE workspace_id=? ORDER BY created_at,id', (workspace,),
            )]}

    def diagnostic_status(self, workspace) -> list[dict]:
        """Read the latest durable observation and journals, without an adapter call or a transport lock."""
        with self.db.read() as conn:
            return [self._diagnostic_view(conn, row) for row in conn.execute(
                'SELECT * FROM printers WHERE workspace_id=? ORDER BY created_at,id', (workspace,),
            )]

    def _diagnostic_view(self, conn, row):
        obs, fresh, state, caps = self._observed_status(row)
        printer_id = row['id']
        start = self._inflight_start(conn, printer_id)
        action = self._inflight_control(conn, printer_id)
        maintenance = self._active_maintenance(conn, printer_id)
        hold = self._restore_view(conn, printer_id)
        features = {key: caps['features'].get(key, {}).get('state', 'unverified') for key in CAPABILITIES}
        if row['adapter'] != 'simulator':
            # Same hard gate as dispatch/camera, even if persisted observations predate this build.
            features.update(dict.fromkeys((*PHYSICAL, 'camera'), 'unverified'))
        return {
            'id': printer_id, 'label': row['name'], 'adapter': row['adapter'], 'adapterVersion': caps['adapterVersion'],
            'firmware': obs['firmware'], 'identityVerified': fresh and obs['identity_verified'],
            'connection': state, 'fresh': fresh, 'observedAt': iso(obs['sampled_at']),
            'cameraHealth': 'unverified' if features['camera'] == 'unverified' else obs['camera'] if fresh else 'unknown',
            'features': features, 'unresolvedStart': start['state'] if start else None,
            'unresolvedControl': self._action_view(action)['phase'] if action else None,
            'restoreHeld': bool(hold and hold['active']), 'maintenanceState': maintenance['state'] if maintenance else None,
        }

    @staticmethod
    def _validate_host(host):
        if not host or not valid_host(host):
            raise problem('INVALID_PRINTER_HOST', 'Supply a private LAN address or a printer hostname that resolves only to private addresses.', status=422)

    def _put_secret(self, ref, secret):
        try:
            self.secrets.put(ref, secret.get_secret_value())
        except Exception:
            raise problem('PRINTER_SECRET_UNAVAILABLE', 'The backend secret store is unavailable.', status=503, retryable=True) from None

    def _delete_secret(self, ref):
        if ref:
            try:
                self.secrets.delete(ref)
            except Exception:
                log.warning('Retired printer credentials could not be removed from the backend secret store.')

    def setup(self, workspace, body, correlation):
        ident = new_id()
        ref = None
        serial = body.serial or f'sim-{ident[:12]}'
        if body.adapter == 'p2s_lan':
            self._validate_host(body.host)
            if not all((body.serial, body.certificateSha256, body.accessCode)):
                raise problem('PRINTER_TRUST_REQUIRED', 'Provide the verified serial, certificate fingerprint and access code.', status=422)
            ref = 'printer-' + new_id()
        elif not self.simulator_enabled:
            raise problem('SIMULATOR_DISABLED', 'Enable the simulator on the loopback development server first.')
        elif any((body.host, body.certificateSha256, body.accessCode)):
            raise problem('SIMULATOR_HAS_NO_CONNECTION', 'Do not supply credentials or a host to the simulator.', status=422)
        with self._gate:
            self._need_owner()
            if ref:
                self._put_secret(ref, body.accessCode)
            try:
                with self.db.tx() as conn:
                    if ref and conn.execute('SELECT 1 FROM printers WHERE adapter=? AND serial=? COLLATE NOCASE', (body.adapter, serial)).fetchone():
                        raise problem('PRINTER_ALREADY_CONFIGURED', 'This printer identity already has a coordinator.')
                    conn.execute('''INSERT INTO printers(id,workspace_id,name,adapter,serial,host,pin,secret_ref,created_at)
                                    VALUES (?,?,?,?,?,?,?,?,?)''',
                                 (ident, workspace, body.name, body.adapter, serial, body.host,
                                  body.certificateSha256.lower() if ref else None, ref, utcnow()))
                    self.db.event(conn, workspace, 'printer', ident, 'printer.configured', correlation, {'adapter': body.adapter})
            except BaseException:
                self._delete_secret(ref)
                raise
            if body.adapter == 'simulator':
                self._observe_under_gate(workspace, ident)
        return self.get_printer(workspace, ident)

    def replace_connection(self, workspace, printer_id, body, correlation):
        self._validate_host(body.host)
        with self._observer_guard, self._gate:
            self._need_owner()
            ref = 'printer-' + new_id()
            with self.db.read() as conn:
                row = self._row(conn, workspace, printer_id)
                if row['adapter'] != 'p2s_lan' or row['connection_revision'] != body.expectedRevision:
                    raise problem('PRINTER_CONFIGURATION_CONFLICT', 'Refresh the printer settings and review the change.')
            self._put_secret(ref, body.accessCode)
            try:
                with self.db.tx() as conn:
                    conn.execute('''UPDATE printers SET host=?,pin=?,secret_ref=?,connection_revision=connection_revision+1,
                                    observation=NULL,observation_owner=NULL,capabilities=NULL WHERE id=?''',
                                 (body.host, body.certificateSha256.lower(), ref, printer_id))
                    self.db.event(conn, workspace, 'printer', printer_id, 'printer.connection_updated', correlation, {})
            except BaseException:
                self._delete_secret(ref)
                raise
            cached = self._adapters.pop(printer_id, None)
            if cached:
                cached[1].close()
            self._delete_secret(row['secret_ref'])
        return self.get_printer(workspace, printer_id)


def build_printer(app) -> PrinterService:
    settings = getattr(app.state, 'settings', None)
    enabled = settings is None or (not settings.secure and settings.simulator)
    app.state.printer = PrinterService(app.state.db, app.state.assets, app.state.secrets, simulator_enabled=enabled)
    return app.state.printer
