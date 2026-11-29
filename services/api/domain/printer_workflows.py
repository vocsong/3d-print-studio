"""Operator workflows: manual facts, ordered queue, history, maintenance and restore holds."""

from __future__ import annotations

from services.api.adapters.printers import TERMINAL, AdapterError
from services.api.core import ApiError, digest, json_text, new_id, utcnow

from .printer_dispatch import CONTROL_INFLIGHT, START_INFLIGHT
from .printer_types import iso, obj, problem, required

P2S_MANUAL = 'https://csm.bblcdn.com/hub/9425242c00344b0e801b6179f9a243aa.pdf'
GUIDANCE = {
    'AWAITING_CLOUD_SWITCH': 'On the printer touchscreen, follow the P2S manual to leave LAN Only and enable official connectivity if needed.',
    'CLOUD_MAINTENANCE': 'Use the official touchscreen firmware workflow if an update is needed. Wait for it to finish; do not force an update to test this wizard.',
    'AWAITING_LAN_RETURN': 'On the touchscreen restore LAN Only, Developer Mode, and live-view settings as applicable.',
    'VERIFYING_RETURN': 'Check the observed identity, firmware, inventory and capabilities. Release the hold only after verification.',
    'ACTION_REQUIRED': 'Keep the queue held. Restore local access or resolve the reported mismatch, then verify again.',
    'NORMAL': 'The maintenance hold was released. Each queued job still needs a fresh review and explicit start.',
}
CAMERA_TTL = 60


class Workflows:
    def _readiness_view(self, row, obs):
        facts = obj(row['readiness'], {})
        if facts.get('connectionRevision') != row['connection_revision'] or facts.get('firmware') != obs.get('firmware'):
            facts = {}
        spools = facts.get('spools', []) if obs.get('inventory_complete') and facts.get('inventoryHash') == row['inventory_hash'] else []
        reported_nozzle, reported_plate = obs.get('nozzle_mm'), obs.get('plate_type')
        return {
            'revision': row['readiness_revision'],
            'nozzleMm': reported_nozzle if reported_nozzle is not None else facts.get('nozzleMm'),
            'nozzleSource': 'observed' if reported_nozzle is not None else 'manual' if facts.get('nozzleMm') is not None else None,
            'plateType': reported_plate or facts.get('plateType'),
            'plateSource': 'observed' if reported_plate else 'manual' if facts.get('plateType') else None,
            'spools': spools,
        }

    def record_readiness(self, workspace, printer_id, body, correlation):
        with self._gate:
            self._observe_under_gate(workspace, printer_id)
            with self.db.tx() as conn:
                row = self._row(conn, workspace, printer_id)
                self._holds(conn, row)
                obs = self._require_fresh(row)
                self._require_idle(obs)
                if (row['readiness_revision'], row['inventory_revision']) != (body.expectedRevision, body.inventoryRevision):
                    raise problem('PRINTER_READINESS_CONFLICT', 'Refresh observed configuration and inventory before recording physical checks.')
                if (body.nozzleMm is not None and obs['nozzle_mm'] not in (None, body.nozzleMm)
                        or body.plateType is not None and obs['plate_type'] not in (None, body.plateType)):
                    raise problem('REPORTED_CONFIGURATION_MISMATCH', 'A manual check cannot override a conflicting observation.')
                if body.spools and not obs['inventory_complete']:
                    raise problem('INVENTORY_UNAVAILABLE', 'Wait for a complete AMS inventory before recording spool facts.')
                trays = {(tray['amsUnitId'], tray['trayId']): tray for tray in obs['trays']}
                spools = {}
                for entry in body.spools:
                    key = (entry.amsUnitId, entry.trayId)
                    tray = trays.get(key)
                    material = entry.material.upper().strip()
                    if (key in spools or tray is None or not tray['spoolKey'] or not material
                            or tray['material'] and tray['material'].upper().strip() != material):
                        raise problem('MANUAL_SPOOL_NOT_VERIFIABLE', 'Only record a material for a currently identifiable spool with no conflicting observation.')
                    spools[key] = {**entry.model_dump(), 'material': material}
                previous = self._readiness_view(row, obs)
                recorded = [spools[key] for key in sorted(spools)]
                facts = {'nozzleMm': body.nozzleMm, 'plateType': body.plateType, 'spools': recorded,
                         'inventoryHash': row['inventory_hash'], 'connectionRevision': row['connection_revision'],
                         'firmware': obs['firmware']}
                if obj(row['readiness']) != facts:
                    conn.execute('''UPDATE printers SET readiness=?,readiness_revision=readiness_revision+1,
                                    inventory_revision=inventory_revision+? WHERE id=?''',
                                 (json_text(facts), int(previous['spools'] != recorded), printer_id))
                    self.db.event(conn, workspace, 'printer', printer_id, 'printer.readiness_recorded', correlation, {})
                return self._view(conn, self._row(conn, workspace, printer_id))

    def _queue_view(self, conn, row):
        reasons = []
        try:
            self._holds(conn, row)
        except ApiError as exc:
            reasons.append(exc.code)
        try:
            obs = self._require_fresh(row)
            self._require_idle(obs)
            self._require_capabilities(row, obs, 'upload', 'start')
        except ApiError as exc:
            reasons.append(exc.code)
        return {'version': row['queue_version'], 'autoStart': False, 'holdReasons': reasons, 'items': [
            self._intent_view(item) for item in conn.execute('SELECT * FROM print_intents WHERE printer_id=? AND queue_position IS NOT NULL ORDER BY queue_position,id',
                                                            (row['id'],))
        ]}

    def get_queue(self, workspace, printer_id):
        with self.db.read() as conn:
            return self._queue_view(conn, self._row(conn, workspace, printer_id))

    def set_queue(self, workspace, printer_id, body, correlation):
        with self._gate, self.db.tx() as conn:
            self._need_owner()
            row = self._row(conn, workspace, printer_id)
            if row['queue_version'] != body.expectedVersion:
                raise problem('QUEUE_VERSION_CONFLICT', 'Reload the queue before changing its order.')
            existing = {item[0] for item in conn.execute('SELECT id FROM print_intents WHERE printer_id=? AND queue_position IS NOT NULL', (printer_id,))}
            if len(set(body.intentIds)) != len(body.intentIds) or not set(body.intentIds) <= existing:
                raise problem('QUEUE_INTENTS_CHANGED', 'Order only the currently queued, unsubmitted intents.')
            conn.execute('UPDATE print_intents SET queue_position=NULL WHERE printer_id=? AND queue_position IS NOT NULL', (printer_id,))
            conn.executemany('UPDATE print_intents SET queue_position=? WHERE id=?', enumerate(body.intentIds, start=1))
            conn.execute('UPDATE printers SET queue_version=queue_version+1 WHERE id=?', (printer_id,))
            self.db.event(conn, workspace, 'printer', printer_id, 'printer.queue_changed', correlation, {})
            return self._queue_view(conn, self._row(conn, workspace, printer_id))

    @staticmethod
    def _history_view(row):
        return {'jobId': row['job_id'], 'attemptId': row['attempt_id'], 'external': row['attempt_id'] is None,
                'observedExecution': row['execution'], 'userResult': row['user_result'], 'firstSeenAt': row['first_seen'], 'updatedAt': row['updated_at']}

    def history(self, workspace, printer_id, limit):
        with self.db.read() as conn:
            self._row(conn, workspace, printer_id)
            # A cheap hint for offering the link, not a substitute for the
            # exact immutable receipt check. Don't join the two capped lists.
            items = conn.execute('''
                SELECT h.*, EXISTS(SELECT 1 FROM print_attempts AS a WHERE a.id=h.attempt_id
                    AND a.workspace_id=? AND a.printer_id=h.printer_id AND a.expected_job_id=h.job_id
                    AND h.execution='COMPLETED_REPORTED' AND a.state='START_ACCEPTED'
                    AND a.observed_execution='COMPLETED_REPORTED' AND a.start_marker_at IS NOT NULL) AS matched_completion
                FROM printer_job_history AS h WHERE h.printer_id=? ORDER BY h.updated_at DESC, h.job_id LIMIT ?
            ''', (workspace, printer_id, limit))
            return {
                'items': [{**self._history_view(row), 'matchedCompletion': bool(row['matched_completion'])} for row in items],
                'attempts': [self._attempt_view(row) for row in conn.execute('SELECT * FROM print_attempts WHERE printer_id=? ORDER BY created_at DESC, id LIMIT ?', (printer_id, limit))],
                'actions': [self._action_view(row) for row in conn.execute('SELECT * FROM printer_job_actions WHERE printer_id=? ORDER BY created_at DESC, id LIMIT ?', (printer_id, limit))],
            }

    def record_result(self, workspace, printer_id, job_id, body, correlation):
        with self._gate, self.db.tx() as conn:
            self._need_owner()
            self._row(conn, workspace, printer_id)
            job = required(conn.execute('SELECT * FROM printer_job_history WHERE printer_id=? AND job_id=?', (printer_id, job_id)).fetchone())
            if job['execution'] not in TERMINAL:
                raise problem('JOB_STILL_ACTIVE', 'Wait for a terminal printer observation before recording the print result.')
            conn.execute('UPDATE printer_job_history SET user_result=?,updated_at=? WHERE printer_id=? AND job_id=?',
                         (body.result, utcnow(), printer_id, job_id))
            self.db.event(conn, workspace, 'printer', printer_id, 'printer.result_recorded', correlation, {'jobId': job_id})
            return self._history_view(required(conn.execute('SELECT * FROM printer_job_history WHERE printer_id=? AND job_id=?', (printer_id, job_id)).fetchone()))

    @staticmethod
    def _active_maintenance(conn, printer_id):
        return conn.execute("SELECT * FROM printer_maintenance WHERE printer_id=? AND state<>'NORMAL'", (printer_id,)).fetchone()

    @staticmethod
    def _maintenance_view(row):
        if row is None:
            return None
        baseline = obj(row['baseline'])
        baseline.pop('credentialReference', None)  # backend-only evidence
        mode = {'AWAITING_CLOUD_SWITCH': 'unknown', 'CLOUD_MAINTENANCE': 'cloud_user_confirmed',
                'AWAITING_LAN_RETURN': 'cloud_user_confirmed', 'VERIFYING_RETURN': 'lan_user_confirmed',
                'ACTION_REQUIRED': 'lan_user_confirmed', 'NORMAL': 'lan_user_confirmed'}[row['state']]
        return {
            'id': row['id'], 'printerId': row['printer_id'], 'state': row['state'], 'version': row['version'], 'hold': row['state'] != 'NORMAL',
            'route': row['route'], 'baseline': baseline, 'verification': obj(row['verification']),
            'modeEvidence': mode, 'guide': GUIDANCE[row['state']], 'officialManualUrl': P2S_MANUAL,
            'createdAt': row['created_at'], 'updatedAt': row['updated_at'],
        }

    @staticmethod
    def _maintenance_row(conn, workspace, maintenance_id):
        return required(conn.execute('SELECT * FROM printer_maintenance WHERE workspace_id=? AND id=?', (workspace, maintenance_id)).fetchone())

    def get_maintenance(self, workspace, maintenance_id):
        with self.db.read() as conn:
            return self._maintenance_view(self._maintenance_row(conn, workspace, maintenance_id))

    def begin_maintenance(self, workspace, printer_id, body, correlation):
        if body.route != 'online':
            raise problem('OFFLINE_FIRMWARE_UNVERIFIED', 'No verified P2S USB package or procedure is installed. Use the official online guide.')
        with self._gate:
            self._observe_under_gate(workspace, printer_id)
            with self.db.tx() as conn:
                row = self._row(conn, workspace, printer_id)
                active = self._active_maintenance(conn, printer_id)
                if active:
                    return self._maintenance_view(active)
                # Same gate and BEGIN IMMEDIATE as submission. No mode-switch instructions
                # are returned unless the idle check and hold are committed together.
                self._holds(conn, row, maintenance=False)
                obs = self._require_fresh(row)
                self._require_idle(obs)
                if obs['firmware'] is None:
                    raise problem('PRINTER_FIRMWARE_UNKNOWN', 'Wait for a firmware observation before recording a maintenance baseline.')
                ident, now = new_id(), utcnow()
                baseline = {**self._public_evidence(row, obs), 'credentialReference': row['secret_ref'],
                            'readiness': self._readiness_view(row, obs), 'capabilities': obj(row['capabilities']),
                            'queueIntentIds': [item[0] for item in conn.execute(
                                'SELECT id FROM print_intents WHERE printer_id=? AND queue_position IS NOT NULL ORDER BY queue_position,id', (printer_id,))]}
                conn.execute('''INSERT INTO printer_maintenance(id,workspace_id,printer_id,state,route,baseline,created_at,updated_at)
                                VALUES (?,?,?,'AWAITING_CLOUD_SWITCH',?,?,?,?)''',
                             (ident, workspace, printer_id, body.route, json_text(baseline), now, now))
                # Tokens minted before maintenance cannot be used after release.
                conn.execute('DELETE FROM printer_preflights WHERE intent_id IN (SELECT id FROM print_intents WHERE printer_id=?)', (printer_id,))
                self.db.event(conn, workspace, 'printer_maintenance', ident, 'printer_maintenance.begun', correlation, {'printerId': printer_id})
                return self._maintenance_view(self._maintenance_row(conn, workspace, ident))

    @staticmethod
    def _public_evidence(row, obs):
        return {'serial': obs['serial'], 'model': obs['model'], 'firmware': obs['firmware'], 'observedAt': iso(obs['sampled_at']),
                'execution': obs['execution'], 'inventoryRevision': row['inventory_revision'], 'inventoryComplete': obs['inventory_complete'],
                'configurationRevision': row['connection_revision']}

    def maintenance_step(self, workspace, ident, body, correlation):
        requires_observation = body.step in ('verify', 'release')
        with self._gate:
            self._need_owner()
            if requires_observation:
                session = self.get_maintenance(workspace, ident)
                self._observe_under_gate(workspace, session['printerId'])
            with self.db.tx() as conn:
                session = self._maintenance_row(conn, workspace, ident)
                state, step = session['state'], body.step
                if session['version'] != body.expectedVersion:
                    raise problem('MAINTENANCE_VERSION_CONFLICT', 'Reload the maintenance session before recording another step.')
                targets = {
                    ('AWAITING_CLOUD_SWITCH', 'cloudSwitchConfirmed'): 'CLOUD_MAINTENANCE',
                    ('CLOUD_MAINTENANCE', 'officialMaintenanceComplete'): 'AWAITING_LAN_RETURN',
                    ('AWAITING_LAN_RETURN', 'lanReturnConfirmed'): 'VERIFYING_RETURN',
                }
                evidence = obj(session['verification'])
                if (state, step) in targets:
                    new_state = targets[(state, step)]
                elif (step == 'verify' and state in ('VERIFYING_RETURN', 'ACTION_REQUIRED')
                      or step == 'release' and state == 'VERIFYING_RETURN' and evidence and evidence['passed']):
                    row = self._row(conn, workspace, session['printer_id'])
                    baseline = obj(session['baseline'])
                    try:
                        self._holds(conn, row, maintenance=False)
                        obs = self._require_fresh(row)
                        self._require_idle(obs)
                        if (obs['serial'], obs['model']) != (baseline['serial'], baseline['model']):
                            raise problem('PRINTER_IDENTITY_MISMATCH', 'The returned device does not match the maintenance baseline.')
                        features = obj(row['capabilities'])['features']
                        physical_verified = all(features[name]['state'] == 'supported' for name in ('start', 'upload', 'pause', 'resume', 'stop'))
                        if not obs['firmware'] or (obs['firmware'] != baseline['firmware'] and not physical_verified):
                            raise problem('FIRMWARE_CAPABILITY_UNVERIFIED', 'The returned firmware is unknown or lacks validated capabilities.', details={'firmware': obs['firmware']})
                        if row['adapter'] == 'simulator':
                            self._require_capabilities(row, obs, 'upload', 'start', 'pause', 'resume', 'stop')
                            if not obs['inventory_complete'] or (obs['control'], obs['transfer']) != ('ready', 'ready'):
                                raise problem('RETURN_CHANNEL_UNAVAILABLE', 'Wait for AMS inventory and both printer channels to return.')
                        evidence = {**self._public_evidence(row, obs), 'passed': True, 'firmwareChanged': obs['firmware'] != baseline['firmware'],
                                    'physicalCommandsVerified': physical_verified}
                        new_state = 'NORMAL' if step == 'release' else 'VERIFYING_RETURN'
                    except ApiError as exc:
                        evidence = {'passed': False, 'code': exc.code, 'message': exc.message, 'details': exc.details}
                        new_state = 'ACTION_REQUIRED'
                else:
                    raise problem('INVALID_MAINTENANCE_STEP', 'Complete the visible maintenance step before continuing.')
                conn.execute('UPDATE printer_maintenance SET state=?,version=version+1,verification=?,updated_at=? WHERE id=?',
                             (new_state, json_text(evidence) if evidence is not None else None, utcnow(), ident))
                self.db.event(conn, workspace, 'printer_maintenance', ident, 'printer_maintenance.step_recorded', correlation, {'state': new_state, 'step': step})
                return self._maintenance_view(self._maintenance_row(conn, workspace, ident))

    def _recover(self, sentinel):
        try:
            stat = sentinel.lstat()
            # Shared marker also guards paid generation; never unlink it. A distinct
            # filesystem marker from a new restore gets a new durable receipt.
            restore_marker = digest([stat.st_dev, stat.st_ino, stat.st_mtime_ns, stat.st_ctime_ns, stat.st_size])
        except FileNotFoundError:
            restore_marker = None
        with self.db.tx() as conn:
            # No phase of upload/start/control is automatically replayed after ownership changes.
            for attempt in conn.execute(f'SELECT * FROM print_attempts WHERE {START_INFLIGHT}').fetchall():
                if attempt['start_marker_at'] is None:
                    self._set_attempt(conn, attempt, 'ABORTED', outcome='NOT_SENT', issue='INTERRUPTED_BEFORE_START')
                else:
                    self._set_attempt(conn, attempt, 'START_UNKNOWN',
                                      outcome='ACKNOWLEDGED' if attempt['command_outcome'] == 'ACKNOWLEDGED' else 'UNKNOWN',
                                      issue='RESTART_RECONCILIATION_REQUIRED')
            for action in conn.execute(f'SELECT * FROM printer_job_actions WHERE {CONTROL_INFLIGHT}').fetchall():
                if action['marker_at'] is None:
                    self._set_action(conn, action, 'NOT_SENT', issue='INTERRUPTED_BEFORE_ACTION')
                else:
                    self._set_action(conn, action, 'ACKNOWLEDGED' if action['command_outcome'] == 'ACKNOWLEDGED' else 'UNKNOWN',
                                     issue='RESTART_RECONCILIATION_REQUIRED')
            if restore_marker and conn.execute('INSERT OR IGNORE INTO printer_restore_receipts VALUES (?,?)',
                                               (restore_marker, utcnow())).rowcount:
                conn.execute('DELETE FROM printer_preflights')
                for device in conn.execute('SELECT id,workspace_id FROM printers').fetchall():
                    ident = new_id()
                    conn.execute('''INSERT INTO printer_restore_holds(printer_id,id,created_at) VALUES (?,?,?)
                                    ON CONFLICT(printer_id) DO UPDATE SET id=excluded.id,created_at=excluded.created_at,
                                    released_at=NULL,release_evidence=NULL''', (device['id'], ident, utcnow()))
                    self.db.event(conn, device['workspace_id'], 'printer', device['id'], 'printer.restore_hold_applied', ident, {'holdId': ident})

    @staticmethod
    def _restore_view(conn, printer_id):
        row = conn.execute('SELECT * FROM printer_restore_holds WHERE printer_id=?', (printer_id,)).fetchone()
        return None if row is None else {'id': row['id'], 'active': row['released_at'] is None, 'createdAt': row['created_at'],
                                         'releasedAt': row['released_at'], 'releaseEvidence': obj(row['release_evidence'])}

    def release_restore_hold(self, workspace, printer_id, body, correlation):
        with self._gate:
            self._observe_under_gate(workspace, printer_id)
            with self.db.tx() as conn:
                row = self._row(conn, workspace, printer_id)
                hold = self._restore_view(conn, printer_id)
                if not hold or hold['id'] != body.holdId:
                    raise problem('RESTORE_HOLD_CHANGED', 'Reload the printer and explicitly review its current restore hold.')
                if not hold['active']:
                    return hold  # Stable response to a retry for this exact released hold.
                self._holds(conn, row, restore=False, maintenance=False)
                obs = self._require_fresh(row)
                self._require_idle(obs)
                if not obs['firmware']:
                    raise problem('PRINTER_FIRMWARE_UNKNOWN', 'Wait for identity and firmware before releasing the restore hold.')
                evidence = {**self._public_evidence(row, obs), 'printerAndPlateChecked': True}
                conn.execute('UPDATE printer_restore_holds SET released_at=?,release_evidence=? WHERE printer_id=? AND id=?',
                             (utcnow(), json_text(evidence), printer_id, body.holdId))
                self.db.event(conn, workspace, 'printer', printer_id, 'printer.restore_hold_released', correlation, {'holdId': body.holdId})
                return self._restore_view(conn, printer_id)

    def camera_session(self, workspace, printer_id):
        with self._gate:
            with self.db.read() as conn:
                row = self._row(conn, workspace, printer_id)
                if row['adapter'] != 'simulator':
                    raise problem('CAMERA_UNVERIFIED', 'The P2S camera relay is not validated on this target; no authenticated stream URL is available.')
            self._observe_under_gate(workspace, printer_id)
            with self.db.read() as conn:
                row = self._row(conn, workspace, printer_id)
                obs = obj(row['observation'], {})
                if obs.get('camera') != 'ready':
                    raise problem('CAMERA_UNAVAILABLE', 'The simulator camera is unavailable; printer control is independent.', status=503, retryable=True)
                self._require_capabilities(row, obs, 'camera')
            now, ident = self.clock(), new_id()
            self._camera_sessions = {key: v for key, v in self._camera_sessions.items() if v[2] > now}
            if len(self._camera_sessions) >= 128:
                raise problem('CAMERA_SESSIONS_LIMIT', 'Wait for old camera sessions to expire.', status=429, retryable=True)
            self._camera_sessions[ident] = (workspace, printer_id, now + CAMERA_TTL)
            return {'id': ident, 'kind': 'simulator-snapshot', 'expiresAt': iso(now + CAMERA_TTL),
                    'snapshotUrl': f'/api/v1/printers/{printer_id}/camera-session/{ident}'}

    def camera_frame(self, workspace, printer_id, session_id):
        with self._gate:
            self._need_owner()
            session = self._camera_sessions.get(session_id)
            if not session or session[:2] != (workspace, printer_id) or self.clock() >= session[2]:
                raise problem('CAMERA_SESSION_UNAVAILABLE', 'Request a new authorized snapshot session.', status=404)
            with self.db.read() as conn:
                row = self._row(conn, workspace, printer_id)
                if row['adapter'] != 'simulator':
                    raise problem('CAMERA_UNVERIFIED', 'The P2S camera channel is not verified.')
                adapter = self._adapter(row)
        try:
            return adapter.camera_frame()
        except AdapterError:
            raise problem('CAMERA_UNAVAILABLE', 'The camera is unavailable; printer control is independent.', status=503, retryable=True) from None
