"""Durable local computations. Database fencing complements an OS worker lock."""

from __future__ import annotations

import json
import logging
import threading
import time
from pathlib import Path

from services.api.core import ApiError, ProcessLock, insufficient_disk, is_disk_full, json_text, new_id, utcnow
from services.api.error_guidance import present_error

log = logging.getLogger('studio.jobs')
LEASE_SECONDS = 15
MAX_ATTEMPTS = 3

# Read-through bindings; the saved receipts and worker reads are unchanged.
_JOB_JOINS = """
FROM jobs AS j
LEFT JOIN edit_previews AS e ON j.kind='edit' AND j.state='completed'
    AND e.id=j.id AND e.workspace_id=j.workspace_id AND e.scene IS NOT NULL AND e.result IS NOT NULL
LEFT JOIN projects AS p ON p.id=e.project_id AND p.workspace_id=j.workspace_id
LEFT JOIN local_slice_retries AS link ON j.kind='slice' AND j.state='failed' AND link.failed_job_id=j.id
LEFT JOIN jobs AS retry ON retry.id=link.retry_job_id AND retry.kind='slice'
    AND retry.workspace_id=j.workspace_id AND retry.payload=j.payload
"""
# A missing or malformed result must not make a native face measurement editable.
# Project only the allowlisted discriminator, never its saved command or parameters.
_PLANAR_MODE = """CASE WHEN json_valid(e.command) THEN CASE
    WHEN json_extract(e.command,'$.operation')='measure' AND json_extract(e.command,'$.source')='user'
      AND json_extract(e.command,'$.parameters.mode') IN ('brepPlanarFaces','brepFaceArea')
    THEN json_extract(e.command,'$.parameters.mode') END END"""
_JOB_VIEW = f"""
SELECT j.*, p.id AS edit_project_id, p.current_revision AS edit_current_revision,
       e.base_revision AS edit_base_revision, e.applied_revision AS edit_applied_revision, retry.id AS slice_retry_id,
       ({_PLANAR_MODE}) AS edit_measurement_mode,
       CASE WHEN ({_PLANAR_MODE}) IS NOT NULL AND e.command=j.payload THEN e.command END AS planar_command,
       CASE WHEN ({_PLANAR_MODE}) IS NOT NULL AND length(e.result)<=65536 THEN e.result END AS planar_result
""" + _JOB_JOINS
# Build only action-link metadata. For edits, never transfer or parse either
# copy of the saved scene to poll History; exact detail is checked on open.
_HISTORY_VIEW = f"""
SELECT j.id, j.kind, j.state, j.created_at, j.updated_at, j.cancel_requested, j.attempts, j.error,
       retry.id AS slice_retry_id,
       CASE
          WHEN j.state <> 'completed' OR j.result IS NULL THEN NULL
          WHEN j.kind='edit' AND p.id IS NOT NULL AND json_valid(e.result) THEN
              json_object('previewId', j.id, 'projectId', p.id, 'baseRevision', e.base_revision,
                          'appliedRevision', e.applied_revision, 'stale', p.current_revision <> e.base_revision,
                          'measurement', ({_PLANAR_MODE}) IS NOT NULL OR json_type(e.result, '$.measurements') IS 'object')
          WHEN j.kind='import' AND json_valid(j.result) THEN
              json_object('projectId', json_extract(j.result, '$.projectId'))
          WHEN j.kind='slice' AND json_valid(j.result) THEN
              json_object('assetId', json_extract(j.result, '$.assetId'),
                          'previewAssetId', json_extract(j.result, '$.previewAssetId'),
                          'filename', json_extract(j.result, '$.filename'))
          WHEN j.kind IN ('export', 'backup', 'support') AND json_valid(j.result) THEN
              json_object('assetId', json_extract(j.result, '$.assetId'), 'filename', json_extract(j.result, '$.filename'))
       END AS result
""" + _JOB_JOINS
_RECENT = ' WHERE j.workspace_id=? ORDER BY j.created_at DESC LIMIT 100'


def job_payload(row, *, read_result=True):
    retry_id = row['slice_retry_id'] if 'slice_retry_id' in row.keys() else None
    error = json.loads(row['error']) if row['error'] else None
    return {
        'id': row['id'], 'kind': row['kind'], 'state': row['state'],
        'createdAt': row['created_at'], 'updatedAt': row['updated_at'],
        'cancelRequested': bool(row['cancel_requested']), 'attempts': row['attempts'],
        'result': json.loads(row['result']) if read_result and row['result'] else None,
        'error': present_error(error, job_kind=row['kind'], slice_retry_id=retry_id) if isinstance(error, dict) else error,
        **({'sliceRetryId': retry_id} if retry_id else {}),
    }


def _job_view(row):
    mode = row['edit_measurement_mode']
    job = job_payload(row, read_result=mode is None)
    if mode is not None:
        from .solid_measurement import EMPTY_EFFECTS, readback_report

        project, base, applied = row['edit_project_id'], row['edit_base_revision'], row['edit_applied_revision']
        if project is not None:
            result = {'previewId': job['id'], 'projectId': project, 'baseRevision': base,
                      'stale': row['edit_current_revision'] != base, 'appliedRevision': applied, 'measurementMode': mode,
                      **{key: [] for key in EMPTY_EFFECTS}}
            if applied is None and not job['cancelRequested']:
                report = readback_report(row['planar_command'], row['planar_result'], row['result'], job['id'], project, base, mode)
                if report is not None:
                    result['measurements'] = report
            job['result'] = result
        return job
    result = job['result']
    if job['kind'] == 'edit' and isinstance(result, dict):
        # Only the join can provide recovery identity or an applied revision.
        result.pop('projectId', None)
        result.pop('appliedRevision', None)
        result.pop('measurementMode', None)
        base = result.get('baseRevision')
        if (row['edit_project_id'] is not None and result.get('previewId') == job['id']
                and type(base) is int and base == row['edit_base_revision'] and isinstance(result.get('scene'), dict)):
            result.update(projectId=row['edit_project_id'], appliedRevision=row['edit_applied_revision'],
                          stale=row['edit_current_revision'] != row['edit_base_revision'])
    return job


def _history_view(row):
    job = job_payload(row)
    result = job['result']
    if result and job['kind'] == 'edit':
        result['stale'] = bool(result['stale'])
        result['measurement'] = bool(result['measurement'])
    elif result:
        # Never return a nested fallback, imported scene or arbitrary result field.
        job['result'] = {key: value for key, value in result.items() if isinstance(value, str)
                         and 0 < len(value) <= (260 if key == 'filename' else 96)} or None
    return job


class Cancelled(Exception):
    pass


class Jobs:
    def __init__(self, db, run, finalize):
        self.db, self.run, self.finalize = db, run, finalize
        self.shutdown, self.wake = threading.Event(), threading.Event()
        self.thread = None
        self.owner = new_id()
        self.lock = ProcessLock(db.root / 'heavy-worker.lock')
        self.last_heartbeat = None

    def enqueue(self, conn, workspace, kind, payload, correlation):
        job_id, now = new_id(), utcnow()
        conn.execute('INSERT INTO jobs (id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?)',
                     (job_id, workspace, kind, 'queued', json_text(payload), correlation, now, now))
        self.db.event(conn, workspace, 'job', job_id, 'job.queued', correlation, {'kind': kind})
        self.wake.set()
        return job_payload(conn.execute('SELECT * FROM jobs WHERE id=?', (job_id,)).fetchone())

    def get(self, workspace, job_id, conn=None):
        if conn is None:
            with self.db.read() as c:
                return self.get(workspace, job_id, c)
        row = conn.execute('SELECT * FROM jobs WHERE workspace_id=? AND id=?', (workspace, job_id)).fetchone()
        if row is None:
            raise ApiError('JOB_NOT_FOUND', 'The job was not found in your workspace.', 404)
        return row

    def describe(self, workspace, job_id, conn=None):
        if conn is None:
            with self.db.read() as read:
                return self.describe(workspace, job_id, read)
        row = conn.execute(_JOB_VIEW + ' WHERE j.workspace_id=? AND j.id=?', (workspace, job_id)).fetchone()
        if row is None:
            raise ApiError('JOB_NOT_FOUND', 'The job was not found in your workspace.', 404)
        return _job_view(row)

    def list(self, workspace):
        with self.db.read() as conn:
            rows = conn.execute(_JOB_VIEW + _RECENT, (workspace,))
            return [_job_view(row) for row in rows]

    def history(self, workspace):
        with self.db.read() as conn:
            return [_history_view(row) for row in conn.execute(_HISTORY_VIEW + _RECENT, (workspace,))]

    def cancel(self, workspace, job_id):
        with self.db.tx() as conn:
            row = self.get(workspace, job_id, conn)
            if row['state'] == 'queued':
                self._mark(conn, row, 'cancelled')
                conn.execute('UPDATE jobs SET cancel_requested=1 WHERE id=?', (job_id,))
            elif row['state'] == 'running' and not row['cancel_requested']:
                conn.execute('UPDATE jobs SET cancel_requested=1,updated_at=? WHERE id=?', (utcnow(), job_id))
                self.db.event(conn, workspace, 'job', job_id, 'job.cancel_requested', row['correlation_id'], {})
            return job_payload(self.get(workspace, job_id, conn))

    def _mark(self, conn, row, state, *, result=None, error=None):
        conn.execute('UPDATE jobs SET state=?,result=?,error=?,updated_at=?,lease_owner=NULL,lease_until=NULL WHERE id=?',
                     (state, json_text(result) if result is not None else None,
                      json_text(error) if error is not None else None, utcnow(), row['id']))
        self.db.event(conn, row['workspace_id'], 'job', row['id'], 'job.' + state, row['correlation_id'],
                      {'kind': row['kind'], **({'code': error['code']} if error else {})})

    def _interrupt(self, conn, row):
        if row['cancel_requested']:
            self._mark(conn, row, 'cancelled')
        elif row['attempts'] >= MAX_ATTEMPTS:
            error = ApiError('WORKER_INTERRUPTED', 'Computation was interrupted repeatedly. Review diagnostics before retrying.')
            self._mark(conn, row, 'failed', error=error.envelope(row['correlation_id']))
        else:
            self._mark(conn, row, 'queued')

    def start(self):
        self.thread = threading.Thread(target=self._loop, name='studio-worker-owner', daemon=True)
        self.thread.start()

    def close(self):
        self.shutdown.set()
        self.wake.set()
        if self.thread:
            self.thread.join(timeout=12)

    def _claim(self):
        with self.db.tx() as conn:
            # This owner is the only process able to run work. A previous crashed
            # owner may have left a lease even though the OS released its lock.
            interrupted = conn.execute("""
                SELECT * FROM jobs WHERE
                    (state='running' AND (lease_owner IS NULL OR lease_owner<>? OR lease_until IS NULL OR lease_until<?))
                    OR (state='queued' AND attempts>=?)
                """, (self.owner, time.time(), MAX_ATTEMPTS)).fetchall()
            for row in interrupted:
                self._interrupt(conn, row)
            row = conn.execute("SELECT * FROM jobs WHERE state='queued' ORDER BY created_at,id LIMIT 1").fetchone()
            if not row:
                return None
            conn.execute("UPDATE jobs SET state='running',lease_owner=?,lease_until=?,attempts=attempts+1,updated_at=? WHERE id=?",
                         (self.owner, time.time() + LEASE_SECONDS, utcnow(), row['id']))
            self.db.event(conn, row['workspace_id'], 'job', row['id'], 'job.running', row['correlation_id'], {'kind': row['kind']})
            return dict(conn.execute('SELECT * FROM jobs WHERE id=?', (row['id'],)).fetchone())

    def _loop(self):
        try:
            while not self.shutdown.is_set():
                self.last_heartbeat = utcnow()
                if self.lock.acquire():
                    try:
                        row = self._claim()
                        if row:
                            self._execute(row)
                            continue
                    except Exception as exc:
                        log.error('worker_loop_failed category=%s', type(exc).__name__)
                self.wake.wait(0.8)
                self.wake.clear()
        finally:
            self.lock.close()

    def _execute(self, row):
        import shutil
        import tempfile

        previous_heartbeat = 0.0

        def checkpoint(force=False):
            nonlocal previous_heartbeat
            if self.shutdown.is_set():
                raise Cancelled()
            with self.db.read() as conn:
                found = conn.execute('SELECT cancel_requested,lease_owner,state FROM jobs WHERE id=?', (row['id'],)).fetchone()
            if not found or found['cancel_requested'] or found['lease_owner'] != self.owner or found['state'] != 'running':
                raise Cancelled()
            now = time.time()
            if force or now - previous_heartbeat > 2:
                with self.db.tx() as conn:
                    conn.execute('UPDATE jobs SET lease_until=? WHERE id=? AND lease_owner=?', (now + LEASE_SECONDS, row['id'], self.owner))
                self.last_heartbeat = utcnow()
                previous_heartbeat = now

        work = None
        try:
            work = Path(tempfile.mkdtemp(prefix=row['id'] + '-', dir=self.db.root / 'jobs'))
            checkpoint(True)
            output = self.run(row, work, checkpoint)
            checkpoint(True)
            with self.db.tx() as conn:
                current = self.get(row['workspace_id'], row['id'], conn)
                if (self.shutdown.is_set() or current['cancel_requested'] or current['lease_owner'] != self.owner
                        or current['state'] != 'running'):
                    raise Cancelled()
                result = self.finalize(conn, row, output)
                self._mark(conn, current, 'completed', result=result)
        except Cancelled:
            with self.db.tx() as conn:
                current = self.get(row['workspace_id'], row['id'], conn)
                if current['lease_owner'] == self.owner and current['state'] == 'running':
                    self._interrupt(conn, current)
        except Exception as exc:
            if is_disk_full(exc):
                exc = insufficient_disk()
            elif not isinstance(exc, ApiError):
                log.error('job_failed id=%s correlation=%s category=%s', row['id'], row['correlation_id'], type(exc).__name__)
                exc = ApiError('WORKER_FAILED', 'The job could not finish. Check format, host resources and diagnostics.', 500)
            with self.db.tx() as conn:
                current = self.get(row['workspace_id'], row['id'], conn)
                if current['lease_owner'] == self.owner:
                    self._mark(conn, current, 'cancelled' if current['cancel_requested'] else 'failed',
                               error=None if current['cancel_requested'] else exc.envelope(row['correlation_id']))
        finally:
            if work is not None:
                shutil.rmtree(work, ignore_errors=True)
