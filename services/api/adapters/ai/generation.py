"""Paid Meshy intent, single-dispatch fence, restart recovery and local retention."""

import json
import logging
import shutil
import tempfile
import threading
import time
from datetime import datetime, timezone
from hashlib import sha256
from pathlib import Path

from services.api.adapters.sources.egress import ExternalFailure, transport_for
from services.api.adapters.sources.settings import connection, configured, credential, options, provider_error
from services.api.core import ApiError, ProcessLock, json_text, new_id, utcnow
from services.api.error_guidance import next_action

from .meshy import GENERATION_MODELS, PRICING_VERSION, REFINE_MODELS, Meshy, checked_asset, cost, image_bytes

PROVIDER = 'meshy'
ESTIMATE_TTL = 600
REMOTE_RETENTION = 3 * 86400
LEASE = 90
CAP_NAMES = ('perRequestCredits', 'dailyCredits', 'monthlyCredits')
SELECT = '''SELECT j.*, e.request, e.estimate, e.expires_at, e.connection_version
            FROM generation_jobs j JOIN generation_estimates e ON e.id=j.estimate_id AND e.workspace_id=j.workspace_id'''
logger = logging.getLogger(__name__)


def now_s():
    return int(time.time())


def timestamp(epoch):
    return datetime.fromtimestamp(epoch, timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')


def restore_hold(db):
    # Treat even a broken symlink as a hold, never as authorization to dispatch.
    marker = db.root / 'restore-hold'
    if not marker.exists() and not marker.is_symlink():
        return False
    review = db.root / 'generation-restore-reviewed'
    try:
        return review.is_symlink() or review.read_bytes() != b'vocs-generation-restore-reviewed-v1\n'
    except OSError:
        return True


def check_restore(db):
    if restore_hold(db):
        raise ApiError('GENERATION_RESTORE_HOLD', 'Generation is disabled for this restored workspace.', 409)


def _get(conn, workspace, job_id):
    row = conn.execute(SELECT + ' WHERE j.workspace_id=? AND j.id=?', (workspace, job_id)).fetchone()
    if row is None:
        raise ApiError('GENERATION_NOT_FOUND', 'This generation job was not found in your workspace.', 404)
    return row


def _view(conn, row):
    local = conn.execute('SELECT role, asset_id, sha256 FROM generation_artifacts WHERE workspace_id=? AND generation_id=? ORDER BY role',
                         (row['workspace_id'], row['id']))
    state, code = row['state'], row['error_code']
    if state == 'collecting' and code == 'INSUFFICIENT_DISK':
        guidance = ('Free space on Studio’s state volume and monitor this job while Studio collects the existing '
                    'task’s files. Do not approve another task to recover them.')
    else:
        guidance = next_action('GENERATION_SUBMISSION_UNKNOWN' if state == 'submission_unknown' else code)
    return {'id': row['id'], 'provider': PROVIDER, 'estimateId': row['estimate_id'], 'state': state,
            'estimate': json.loads(row['estimate']), 'reservedCredits': row['reserved_credits'],
            'actualCredits': row['actual_credits'], 'remoteTaskId': row['remote_task_id'], 'progress': row['progress'],
            'approvedAt': timestamp(row['approved_at']), 'updatedAt': row['updated_at'],
            'finishedAt': timestamp(row['finished_at']) if row['finished_at'] else None,
            'errorCode': code, **({'nextAction': guidance} if code else {}),
            'geometryValidationRequired': True, 'dimensionReviewRequired': True,
            'artifacts': [{'role': asset['role'], 'assetId': asset['asset_id'], 'sha256': asset['sha256']} for asset in local]}


def get_job(db, workspace, job_id):
    with db.read() as conn:
        return _view(conn, _get(conn, workspace, job_id))


def list_jobs(db, workspace):
    with db.read() as conn:
        rows = conn.execute(SELECT + ' WHERE j.workspace_id=? ORDER BY j.approved_at DESC, j.id LIMIT 100', (workspace,))
        return [_view(conn, row) for row in rows]


def _event(db, conn, row, state, code=None):
    db.event(conn, row['workspace_id'], 'generation', row['id'], f'generation.{state}', row['correlation_id'],
             {'code': code} if code else {})


def _settle_unsent(db, conn, row, code):
    conn.execute('''UPDATE generation_jobs SET state='failed', reserved_credits=0, error_code=?,
                    updated_at=?, lease_token=NULL, lease_until=0 WHERE id=?''', (code, utcnow(), row['id']))
    _event(db, conn, row, 'failed', code)


def _mark_unknown(db, conn, row, code):
    conn.execute('''UPDATE generation_jobs SET state='submission_unknown', error_code=?, updated_at=?,
                    lease_token=NULL, lease_until=0 WHERE id=?''', (code, utcnow(), row['id']))
    _event(db, conn, row, 'submission_unknown', code)


def freeze_restored_generations(db, conn):
    """Call inside the restore transaction, before the target database can be activated."""
    if not conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='generation_jobs'").fetchone():
        return
    for row in conn.execute("SELECT * FROM generation_jobs WHERE state IN ('queued','submitting')").fetchall():
        if row['state'] == 'queued':
            _settle_unsent(db, conn, row, 'RESTORE_UNSENT')
        else:
            _mark_unknown(db, conn, row, 'RESTORE_SUBMISSION_UNKNOWN')
    conn.execute('''UPDATE generation_estimates SET expires_at=0 WHERE expires_at>0 AND NOT EXISTS
                    (SELECT 1 FROM generation_jobs WHERE estimate_id=generation_estimates.id)''')
    conn.execute("UPDATE generation_jobs SET lease_token=NULL, lease_until=0 WHERE state IN ('running','collecting') AND lease_token IS NOT NULL")


def release_restored_generation(db):
    """Owner-local review. Never release printer holds or resume old tasks."""
    if not restore_hold(db):
        raise ApiError('GENERATION_RESTORE_NOT_HELD', 'No generation restore hold needs review.', 409)
    lock = ProcessLock(db.root / 'generation-worker.lock')
    if not lock.acquire():
        raise ApiError('GENERATION_RESTORE_BUSY', 'Stop the service before reviewing restored generation.', 409)
    try:
        with db.tx() as conn:
            freeze_restored_generations(db, conn)
            for row in conn.execute("SELECT * FROM generation_jobs WHERE state IN ('running','collecting')").fetchall():
                # Preserve the task ID and cost reservation for manual provider review.
                conn.execute("UPDATE generation_jobs SET state='failed',error_code='RESTORE_CHECK_PROVIDER',updated_at=? WHERE id=?",
                             (utcnow(), row['id']))
                _event(db, conn, row, 'failed', 'RESTORE_CHECK_PROVIDER')
            conn.execute('UPDATE external_connections SET enabled=0,secret_ref=NULL,version=? WHERE provider=?', (new_id(), PROVIDER))
        with (db.root / 'generation-restore-reviewed').open('xb') as review:
            review.write(b'vocs-generation-restore-reviewed-v1\n')
    finally:
        lock.close()


def gate_credential_change(conn, workspace, old_ref, removing):
    if old_ref and removing and conn.execute('''SELECT 1 FROM generation_jobs WHERE workspace_id=? AND credential_ref=?
            AND state IN ('queued','submitting','running','collecting') LIMIT 1''', (workspace, old_ref)).fetchone():
        raise ApiError('GENERATION_CREDENTIAL_IN_USE', 'The current key is needed by active jobs. Let them settle before replacing or removing it.', 409)


def _validate(app, workspace, body, config, key):
    kind = body['kind']
    if body['model'] not in (REFINE_MODELS if kind == 'refine' else GENERATION_MODELS):
        raise ApiError('GENERATION_MODEL_UNSUPPORTED', 'Choose a priced model from generation settings.', 422)
    missing_or_extra = (
        (kind == 'text' and (body['imageAssetId'] or body['previewGenerationId'] or not body['prompt'] or body['texture']))
        or (kind == 'image' and (body['prompt'] or body['previewGenerationId'] or not body['imageAssetId']))
        or (kind == 'refine' and (body['prompt'] or body['imageAssetId'] or not body['previewGenerationId']))
    )
    if missing_or_extra:
        raise ApiError('GENERATION_INPUT_INVALID', 'Use a prompt for text, a local image for image, or a retained text preview for refinement.', 422)
    if body['prompt'] and key in body['prompt']:
        raise ApiError('GENERATION_INPUT_INVALID', 'Do not send provider credentials in a generation prompt.', 422)
    if kind == 'image':
        assets = app.state.assets
        path = assets.path(workspace, body['imageAssetId'])
        try:
            _, _, content = image_bytes(path)
        except (ExternalFailure, OSError):
            raise ApiError('GENERATION_IMAGE_INVALID', 'Use a local PNG or JPEG up to 10 MiB with dimensions at least 32×32.', 422) from None
        body['imageSha256'] = sha256(content).hexdigest()
    if kind == 'refine':
        with app.state.db.read() as conn:
            parent = _get(conn, workspace, body['previewGenerationId'])
            if (json.loads(parent['request'])['kind'] != 'text' or parent['state'] != 'retained'
                    or parent['credential_ref'] != config['secret_ref'] or not parent['remote_task_id']
                    or now_s() >= (parent['finished_at'] or parent['approved_at']) + REMOTE_RETENTION):
                raise ApiError('GENERATION_PREVIEW_UNAVAILABLE', 'Refine a retained text preview from this account before its provider task expires.', 409)
        body['texture'] = True
    return body


def make_estimate(app, workspace, body):
    db = app.state.db
    check_restore(db)
    config = configured(db, workspace, PROVIDER)
    try:
        key = credential(app.state.secrets, config)
    except ExternalFailure as exc:
        raise provider_error(exc) from None
    body = _validate(app, workspace, body, config, key)
    estimate = cost(body)
    transfer = {'provider': PROVIDER, 'data': {'text': 'text_prompt', 'image': 'selected_image_bytes',
                                               'refine': 'provider_preview_task_id'}[body['kind']]}
    expires_at, eid = now_s() + ESTIMATE_TTL, new_id()
    with db.tx() as conn:
        check_restore(db)
        conn.execute('DELETE FROM generation_estimates WHERE workspace_id=? AND expires_at<? AND NOT EXISTS '
                     '(SELECT 1 FROM generation_jobs WHERE estimate_id=generation_estimates.id)', (workspace, now_s()))
        conn.execute('INSERT INTO generation_estimates VALUES (?,?,?,?,?,?)',
                     (eid, workspace, json_text(body), json_text(estimate), config['version'], expires_at))
    return {'estimateId': eid, 'estimate': estimate, 'expiresAt': timestamp(expires_at), 'transfer': transfer}


def _assert_caps(conn, workspace, settings, now, credits, *, excluding=None):
    value = settings.get('perRequestCredits')
    if value is not None and credits > value:
        raise ApiError('GENERATION_BUDGET_EXCEEDED', 'This request exceeds its local credit cap.', 409)
    day = datetime.fromtimestamp(now, timezone.utc).replace(hour=0, minute=0, second=0, microsecond=0)
    for name, since in (('dailyCredits', day), ('monthlyCredits', day.replace(day=1))):
        limit = settings.get(name)
        if limit is None:
            continue
        usage = conn.execute('''SELECT coalesce(sum(max(reserved_credits, coalesce(actual_credits,0))),0)
            FROM generation_jobs WHERE workspace_id=? AND approved_at>=? AND id<>?''',
                             (workspace, int(since.timestamp()), excluding or '')).fetchone()[0]
        if usage + credits > limit:
            raise ApiError('GENERATION_BUDGET_EXCEEDED', 'This request exceeds a local daily or monthly UTC credit cap.', 409)


def approve(app, workspace, estimate_id, approved_credits, correlation, *, idempotency_key=None):
    db = app.state.db
    with db.tx() as conn:
        now = now_s()
        est = conn.execute('SELECT * FROM generation_estimates WHERE id=? AND workspace_id=?', (estimate_id, workspace)).fetchone()
        if est is None:
            raise ApiError('GENERATION_ESTIMATE_NOT_FOUND', 'Create and review a new estimate first.', 404)
        estimate = json.loads(est['estimate'])
        if approved_credits != estimate['credits']:
            raise ApiError('ESTIMATE_APPROVAL_MISMATCH', 'Approve the exact credit estimate displayed for this request.', 409)
        if idempotency_key is not None:
            claim = conn.execute('SELECT estimate_id FROM generation_approval_keys WHERE workspace_id=? AND client_key=?',
                                 (workspace, idempotency_key)).fetchone()
            if claim and claim['estimate_id'] != estimate_id:
                raise ApiError('IDEMPOTENCY_CONFLICT', 'This approval key was used for a different estimate.', 409)
        existing = conn.execute(SELECT + ' WHERE j.estimate_id=? AND j.workspace_id=?', (estimate_id, workspace)).fetchone()
        if existing:
            if idempotency_key is not None:
                conn.execute('INSERT OR IGNORE INTO generation_approval_keys VALUES (?,?,?)', (workspace, idempotency_key, estimate_id))
            return _view(conn, existing)
        check_restore(db)
        cfg = connection(conn, workspace, PROVIDER)
        if (est['expires_at'] <= now or estimate['pricingVersion'] != PRICING_VERSION or not cfg or not cfg['enabled']
                or cfg['version'] != est['connection_version']):
            raise ApiError('GENERATION_ESTIMATE_STALE', 'Pricing, settings, or the approval window changed. Review a new estimate.', 409)
        _assert_caps(conn, workspace, options(cfg), now, approved_credits)
        job_id = new_id()
        conn.execute('''INSERT INTO generation_jobs
                        (id,workspace_id,estimate_id,credential_ref,correlation_id,state,reserved_credits,approved_at,updated_at,next_action_at)
                        VALUES (?,?,?,?,?,'queued',?,?,?,?)''',
                     (job_id, workspace, estimate_id, cfg['secret_ref'], correlation, approved_credits, now, utcnow(), now))
        if idempotency_key is not None:
            conn.execute('INSERT INTO generation_approval_keys VALUES (?,?,?)', (workspace, idempotency_key, estimate_id))
        row = _get(conn, workspace, job_id)
        _event(db, conn, row, 'queued')
        return _view(conn, row)


def import_model(app, workspace, job_id, *, title=None, project_id=None, correlation):
    with app.state.db.read() as conn:
        row = _get(conn, workspace, job_id)
        asset = conn.execute("SELECT asset_id, sha256 FROM generation_artifacts WHERE workspace_id=? AND generation_id=? AND role='model'",
                             (workspace, job_id)).fetchone()
        if row['state'] != 'retained' or not asset:
            raise ApiError('GENERATION_NOT_RETAINED', 'Wait for complete local retention before importing the generated geometry.', 409)
        estimate = json.loads(row['estimate'])
        source = {'provider': PROVIDER, 'generationId': job_id, 'sourceId': row['remote_task_id'], 'model': estimate['model'],
                  'accessRoute': 'cloud_generation', 'acquiredAt': row['updated_at'], 'fileSha256': asset['sha256'],
                  'license': None, 'licenseEvidence': 'Check applicable Meshy account terms before sharing.',
                  'requiresDimensionReview': True}
    return app.state.studio.enqueue_import(workspace, asset['asset_id'], title=title or 'Generated model', units='mm',
                                           source=source, correlation_id=correlation, project_id=project_id)


class GenerationWorker:
    def __init__(self, app):
        self.app = app
        self.db = app.state.db
        self.stop_event = threading.Event()
        self.thread = None

    def start(self):
        if self.thread is not None and self.thread.is_alive():
            return
        self.stop_event.clear()
        self.thread = threading.Thread(target=self._loop, name='studio-generation', daemon=True)
        self.thread.start()

    def stop(self):
        self.stop_event.set()
        if self.thread is not None:
            self.thread.join(timeout=3)

    close = stop  # parent application lifespan closes adapter runtimes

    def _loop(self):
        lock = ProcessLock(self.db.root / 'generation-worker.lock')
        # An old process must finish its authorized in-flight request or exit before recovery.
        while not self.stop_event.is_set() and not lock.acquire():
            self.stop_event.wait(2)
        if self.stop_event.is_set():
            lock.close()
            return
        try:
            with self.db.tx() as conn:
                if restore_hold(self.db):
                    freeze_restored_generations(self.db, conn)
                else:
                    for row in conn.execute("SELECT * FROM generation_jobs WHERE state='submitting'").fetchall():
                        _mark_unknown(self.db, conn, row, 'SUBMISSION_INTERRUPTED')
                    conn.execute("UPDATE generation_jobs SET lease_token=NULL,lease_until=0 WHERE state IN ('running','collecting')")
            for path in (self.db.root / 'jobs').glob('.external-*'):
                if path.is_dir() and not path.is_symlink():
                    shutil.rmtree(path, ignore_errors=True)
            while not self.stop_event.is_set():
                try:
                    active = self.tick()
                except Exception:
                    # Exception details may come from provider/secret-store/HTTP code.
                    logger.warning('Generation worker could not process its next step.')
                    active = False
                if not active:
                    self.stop_event.wait(1)
        finally:
            lock.close()

    def _claim(self):
        with self.db.tx() as conn:
            if restore_hold(self.db):
                freeze_restored_generations(self.db, conn)
                return None
            now = now_s()
            for old in conn.execute("SELECT * FROM generation_jobs WHERE state='submitting' AND lease_until<=?", (now,)).fetchall():
                _mark_unknown(self.db, conn, old, 'SUBMISSION_INTERRUPTED')
            row = conn.execute(SELECT + ''' WHERE j.state IN ('queued','running','collecting') AND j.next_action_at<=?
                          AND j.lease_until<=? ORDER BY j.next_action_at, j.approved_at, j.id LIMIT 1''', (now, now)).fetchone()
            if row is None:
                return None
            cfg = connection(conn, row['workspace_id'], PROVIDER)
            if row['state'] == 'queued':
                estimate = json.loads(row['estimate'])
                if (row['expires_at'] <= now or estimate['pricingVersion'] != PRICING_VERSION
                        or not cfg or cfg['version'] != row['connection_version'] or not cfg['enabled']
                        or row['credential_ref'] != cfg['secret_ref'] or now // 86400 != row['approved_at'] // 86400):
                    _settle_unsent(self.db, conn, row, 'GENERATION_APPROVAL_EXPIRED')
                    return None
                try:
                    _assert_caps(conn, row['workspace_id'], options(cfg), now, row['reserved_credits'], excluding=row['id'])
                except ApiError:
                    _settle_unsent(self.db, conn, row, 'GENERATION_BUDGET_EXCEEDED')
                    return None
            state = 'submitting' if row['state'] == 'queued' else row['state']
            conn.execute('UPDATE generation_jobs SET state=?,lease_token=?,lease_until=?,updated_at=? WHERE id=?',
                         (state, new_id(), now+LEASE, utcnow(), row['id']))
            if state == 'submitting':
                _event(self.db, conn, row, state)
            return _get(conn, row['workspace_id'], row['id'])

    def _update(self, row, **changes):
        with self.db.tx() as conn:
            current = _get(conn, row['workspace_id'], row['id'])
            if current['lease_token'] != row['lease_token'] or not row['lease_token']:
                return False
            changes['updated_at'] = utcnow()
            assignments = ','.join(column + '=?' for column in changes)
            conn.execute(f'UPDATE generation_jobs SET {assignments} WHERE id=?', (*changes.values(), row['id']))
            if 'state' in changes and changes['state'] != current['state']:
                _event(self.db, conn, row, changes['state'], changes.get('error_code'))
            return True

    def _release(self, row, *, delay=0, **changes):
        return self._update(row, lease_token=None, lease_until=0, next_action_at=now_s()+delay, **changes)

    def _active_key(self, row):
        config = configured(self.db, row['workspace_id'], PROVIDER)
        if not config or config['secret_ref'] != row['credential_ref']:
            raise ExternalFailure('PROVIDER_NOT_CONNECTED')
        return credential(self.app.state.secrets, config)

    def _send_allowed(self, row):
        with self.db.read() as conn:
            current = _get(conn, row['workspace_id'], row['id'])
            cfg = connection(conn, row['workspace_id'], PROVIDER)
            return (current['state'] == 'submitting' and current['lease_token'] == row['lease_token']
                    and cfg and cfg['enabled'] and cfg['version'] == row['connection_version']
                    and now_s() < min(current['lease_until'], current['expires_at'])
                    and now_s() // 86400 == row['approved_at'] // 86400
                    and not self.stop_event.is_set() and not restore_hold(self.db))

    def _submit(self, meshy, row, data):
        try:
            key = self._active_key(row)
            image_path = preview_task = None
            if data['kind'] == 'image':
                image_path = self.app.state.assets.path(row['workspace_id'], data['imageAssetId'])
            elif data['kind'] == 'refine':
                with self.db.read() as conn:
                    parent = _get(conn, row['workspace_id'], data['previewGenerationId'])
                    if (parent['credential_ref'] != row['credential_ref'] or not parent['remote_task_id']
                            or now_s() >= (parent['finished_at'] or parent['approved_at']) + REMOTE_RETENTION):
                        raise ExternalFailure('GENERATION_PREVIEW_UNAVAILABLE')
                    preview_task = parent['remote_task_id']
            if key in (data.get('prompt') or ''):
                raise ExternalFailure('GENERATION_INPUT_INVALID')
            payload = meshy.prepare(data, image_path=image_path, preview_task_id=preview_task)
        except (ExternalFailure, ApiError, OSError) as error:
            self._release(row, state='failed', reserved_credits=0, error_code=getattr(error, 'code', 'GENERATION_LOCAL_INPUT_UNAVAILABLE'))
            return
        if not self._send_allowed(row):
            self._release(row, state='failed', reserved_credits=0, error_code='GENERATION_DISPATCH_STOPPED')
            return
        # The committed submitting marker always precedes this single non-retried POST.
        try:
            task_id = meshy.submit(data['kind'], payload, key)
        except ExternalFailure as error:
            if error.status in (400, 401, 402, 403, 429) or error.code in {
                'PROVIDER_BUSY', 'PROVIDER_DNS_FAILED', 'OUTBOUND_ADDRESS_REJECTED', 'OUTBOUND_URL_REJECTED',
            }:
                self._release(row, state='failed', reserved_credits=0, error_code=error.code)
            else:
                self._release(row, state='submission_unknown', error_code='GENERATION_SUBMISSION_UNKNOWN')
            return
        self._release(row, state='running', remote_task_id=task_id, error_code=None, delay=2)

    def _poll(self, meshy, row, data):
        if not row['remote_task_id']:
            self._release(row, state='failed', error_code='GENERATION_TASK_ID_MISSING')
            return
        if now_s() > row['approved_at'] + 2 * REMOTE_RETENTION:
            self._release(row, state='failed', error_code='GENERATION_RETENTION_WINDOW_ELAPSED')
            return
        try:
            if self.stop_event.is_set() or restore_hold(self.db):
                self._release(row, delay=3)
                return
            key = self._active_key(row)
            task = meshy.inspect(data['kind'], row['remote_task_id'], key)
            actual = task.actual if task.actual is not None else row['actual_credits']
            if task.status in ('FAILED', 'CANCELED'):
                self._release(row, state='failed', actual_credits=task.actual,
                              reserved_credits=0 if task.actual is not None else row['reserved_credits'],
                              error_code='GENERATION_PROVIDER_' + task.status)
                return
            if task.status != 'SUCCEEDED':
                if row['state'] == 'collecting':
                    raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
                self._release(row, delay=max(5, task.retry_after or 0), progress=max(row['progress'] or 0, task.progress or 0),
                              actual_credits=actual, error_code=None, failures=0)
                return
            finished = row['finished_at'] or (task.finished_at // 1000 if task.finished_at else min(now_s(), row['approved_at']))
            if not self._update(row, state='collecting', finished_at=finished, progress=100, actual_credits=actual):
                return
            if task.expires_at and task.expires_at // 1000 <= now_s():
                raise ExternalFailure('GENERATION_ARTIFACT_EXPIRED')
            artifacts = meshy.outputs(task, data['texture'])
            with self.db.read() as conn:
                saved = {r['role'] for r in conn.execute('SELECT role FROM generation_artifacts WHERE workspace_id=? AND generation_id=?',
                                                        (row['workspace_id'], row['id']))}
            remaining = [(role, url) for role, url in artifacts if role not in saved]
            if not remaining:
                self._release(row, state='retained', reserved_credits=0 if actual is not None else row['reserved_credits'],
                              error_code=None, failures=0)
                return
            if restore_hold(self.db) or self.stop_event.is_set():
                self._release(row, delay=3)
                return
            role, url = remaining[0]
            if key in url:
                raise ExternalFailure('OUTBOUND_URL_REJECTED')
            self._collect(meshy, row, data, role, url, finished, final=len(remaining) == 1)
            # A bounded unit of work; the next local step re-reads status and never persists signed links.
            if len(remaining) != 1:
                self._release(row, state='collecting', error_code=None, failures=0, delay=1)
        except (ExternalFailure, ApiError, OSError) as error:
            code = getattr(error, 'code', 'GENERATION_LOCAL_STORAGE_UNAVAILABLE')
            if getattr(error, 'status', None) == 404:
                code = 'GENERATION_ARTIFACT_EXPIRED'
            if code in {'GENERATION_ARTIFACT_EXPIRED', 'GENERATION_MODEL_INVALID', 'GENERATION_PREVIEW_INVALID',
                        'OUTBOUND_URL_REJECTED', 'OUTBOUND_ADDRESS_REJECTED', 'OUTBOUND_REDIRECT_REJECTED', 'PROVIDER_RESPONSE_TOO_LARGE'}:
                self._release(row, state='failed', error_code=code)
            else:
                failures = row['failures'] + 1
                delay = max(getattr(error, 'retry_after', None) or 0, min(300, 5 * 2**min(failures, 6)))
                self._release(row, delay=delay, error_code=code, failures=failures)

    def _collect(self, meshy, row, data, role, url, finished, *, final):
        with tempfile.TemporaryDirectory(prefix='.external-', dir=self.db.root / 'jobs') as work:
            path = Path(work) / 'artifact'
            try:
                meshy.download(role, url, path)
            except ExternalFailure as error:
                if error.status in (403, 404, 410):
                    raise ExternalFailure('GENERATION_ARTIFACT_EXPIRED') from None
                raise
            ext, mime, sha = checked_asset(path, role)
            asset = self.app.state.assets.put(row['workspace_id'], path, f'meshy-{role}.{ext}', mime=mime, kind='generated',
                    provenance={'provider': PROVIDER, 'model': data['model'], 'generationId': row['id'], 'role': role,
                                'completedAt': timestamp(finished), 'fileSha256': sha, 'rights': None})
            with self.db.tx() as conn:
                current = _get(conn, row['workspace_id'], row['id'])
                if current['lease_token'] != row['lease_token']:
                    return
                conn.execute('INSERT OR IGNORE INTO generation_artifacts VALUES (?,?,?,?,?)',
                             (row['workspace_id'], row['id'], role, asset['id'], sha))
                if final:
                    # Commit the last artifact reference and terminal state together. No remote link
                    # is needed to reopen a completed retention after a restart.
                    reservation = 0 if current['actual_credits'] is not None else current['reserved_credits']
                    conn.execute("""UPDATE generation_jobs SET state='retained', reserved_credits=?, error_code=NULL,
                                    failures=0, lease_token=NULL, lease_until=0, updated_at=? WHERE id=?""",
                                 (reservation, utcnow(), row['id']))
                    _event(self.db, conn, row, 'retained')

    def tick(self):
        if self.stop_event.is_set():
            return False
        row = self._claim()
        if row is None:
            return False
        data = json.loads(row['request'])
        meshy = Meshy(transport_for(self.app))
        if row['state'] == 'submitting':
            self._submit(meshy, row, data)
        else:
            self._poll(meshy, row, data)
        return True
