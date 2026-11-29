"""Detailed event retention over disposable SQLite, authenticated ASGI and the state gate."""

import asyncio
import json
import sqlite3
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from threading import Event, Thread, current_thread
from time import monotonic, sleep

import pytest
from fastapi.testclient import TestClient

from services.api import app as api_app, state_gate
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import ApiError, utcnow
from services.api.domain import event_retention
from services.api.routes import ai, printer
from services.api.settings import Settings

ORIGIN = 'http://127.0.0.1:8000'
EVENTS = '/api/v1/events'
EXPIRED = '2000-01-01T00:00:00.000Z'
OTHER = 'other-workspace-fixture'
RESYNC = b'event: resync_required\ndata: {"code":"EVENT_RESYNC_REQUIRED"}\n\n'
WAIT = 5


@pytest.fixture
def make_app(tmp_path, monkeypatch):
    monkeypatch.setattr(api_app, '_slicer_config', lambda _: {})
    monkeypatch.setattr(ai, 'build_external', lambda _: None)
    monkeypatch.setattr(printer, 'build_printer', lambda _: None)

    def make(*, start_workers=False):
        settings = Settings(tmp_path / 'state', origin=ORIGIN, web=tmp_path / 'web', event_retention_days=2)
        return api_app.create_app(settings, secret_store=MemorySecrets(), start_workers=start_workers)

    return make


@pytest.fixture
def owner_app(make_app):
    app = make_app()
    auth = app.state.auth
    owner = auth.bootstrap('retention-fixture', 'synthetic retention fixture password')
    token = auth.issue(owner)
    return app, auth.lookup(token)['workspace_id'], token


def _add_workspace(conn):
    conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (OTHER, 'Unrelated fixture', utcnow()))


def _stamp(conn, event_id, when):
    conn.execute('UPDATE events SET occurred_at=? WHERE id=?', (when, event_id))


def _event(db, conn, workspace, label, *, when=None):
    event_id = db.event(conn, workspace, 'job', label, 'job.queued', 'retention-fixture', {})
    if when is not None:
        _stamp(conn, event_id, when)
    return event_id


def _retained(db):
    with db.read() as conn:
        ids = [row[0] for row in conn.execute('SELECT id FROM events ORDER BY id')]
        watermarks = dict(conn.execute('SELECT workspace_id,deleted_through FROM event_watermarks').fetchall())
    return ids, watermarks


def _frames(body):
    assert body.endswith(b'\n\n'), body
    return [part + b'\n\n' for part in body.split(b'\n\n') if part and part != b': heartbeat']


def _id(frame):
    return int(frame.split(b'\n', 1)[0][4:]) if frame.startswith(b'id: ') else None


async def _get_events(app, token, on_frame, *, cursor=None):
    """Drive ASGI directly so a test can act during an SSE send, before the next poll."""
    headers = [(b'host', b'127.0.0.1:8000'), (b'cookie', f'{COOKIE}={token}'.encode())]
    if cursor is not None:
        headers.append((b'last-event-id', str(cursor).encode()))
    # Use the ASGI receive-based disconnect path for intentionally open streams.
    scope = {
        'type': 'http', 'asgi': {'version': '3.0', 'spec_version': '2.3'}, 'http_version': '1.1',
        'method': 'GET', 'scheme': 'http', 'path': EVENTS, 'query_string': b'', 'headers': headers,
        'server': ('127.0.0.1', 8000), 'client': ('127.0.0.1', 12345),
    }
    disconnected = asyncio.Event()
    received = False
    messages = []
    pending = b''

    async def receive():
        nonlocal received
        if not received:
            received = True
            return {'type': 'http.request', 'body': b'', 'more_body': False}
        await disconnected.wait()
        return {'type': 'http.disconnect'}

    async def send(message):
        nonlocal pending
        messages.append(message)
        if message['type'] == 'http.response.body':
            pending += message['body']
            while b'\n\n' in pending:
                frame, pending = pending.split(b'\n\n', 1)
                if frame and not frame.startswith(b':') and on_frame(frame + b'\n\n'):
                    disconnected.set()

    task = asyncio.create_task(app(scope, receive, send))
    try:
        await asyncio.wait_for(asyncio.shield(task), WAIT)
    finally:
        if not task.done():
            disconnected.set()
            await asyncio.wait_for(task, WAIT)
    assert messages[0]['type'] == 'http.response.start'
    assert messages[-1]['type'] == 'http.response.body' and not messages[-1].get('more_body', False)
    return messages[0]['status'], b''.join(message.get('body', b'') for message in messages)


def test_open_stream_reports_gap_and_ends_before_later_rows(owner_app):
    app, workspace, token = owner_app
    db = app.state.db

    async def run():
        async with app.router.lifespan_context(app):
            with db.tx() as conn:
                first = _event(db, conn, workspace, 'already delivered')
            missed = later = None

            def during_send(frame):
                nonlocal missed, later
                if _id(frame) != first:
                    # Don't disconnect on the control frame: the server must close the stream itself.
                    return frame != RESYNC
                # Only append after the stream has begun sending. The expired row cannot
                # already be buffered in its first replay batch.
                with db.tx() as conn:
                    missed = _event(db, conn, workspace, 'undelivered', when=EXPIRED)
                    later = _event(db, conn, workspace, 'later')
                api_app.prune_events(db, app.state.settings.event_retention_days)
                assert _retained(db) == ([first, later], {workspace: missed})

            status, body = await _get_events(app, token, during_send)
            assert status == 200
            frames = _frames(body)
            assert [_id(frame) for frame in frames] == [first, None]
            assert frames[-1] == RESYNC

            for cursor in (first, missed):
                status, body = await _get_events(app, token, lambda _: True, cursor=cursor)
                assert status == 409
                error = json.loads(body)
                assert error['code'] == 'EVENT_RESYNC_REQUIRED'
                assert error['details'] == {'newCursor': missed}

            status, body = await _get_events(app, token, lambda _: True)
            assert status == 200
            assert [_id(frame) for frame in _frames(body)] == [later]

    asyncio.run(run())


@pytest.mark.parametrize('other_workspace', [False, True], ids=['at-delivered-cursor', 'unrelated-workspace'])
def test_open_stream_continues_when_no_unseen_rows_were_pruned(owner_app, other_workspace):
    app, workspace, token = owner_app
    db = app.state.db

    async def run():
        async with app.router.lifespan_context(app):
            with db.tx() as conn:
                _add_workspace(conn)
                first = _event(db, conn, workspace, 'already delivered')
            later = None

            def during_send(frame):
                nonlocal later
                if _id(frame) != first:
                    return True
                with db.tx() as conn:
                    if other_workspace:
                        deleted = _event(db, conn, OTHER, 'unrelated expired', when=EXPIRED)
                        _event(db, conn, OTHER, 'unrelated retained')
                    else:
                        deleted = first
                        _stamp(conn, first, EXPIRED)
                    later = _event(db, conn, workspace, 'later')
                api_app.prune_events(db, app.state.settings.event_retention_days)
                assert _retained(db)[1] == {OTHER if other_workspace else workspace: deleted}

            status, body = await _get_events(app, token, during_send)
            assert status == 200
            assert [_id(frame) for frame in _frames(body)] == [first, later]

    asyncio.run(run())


def test_open_stream_reads_watermark_and_rows_in_one_snapshot(owner_app, monkeypatch):
    app, workspace, token = owner_app
    db = app.state.db
    read_watermark = api_app._event_watermark
    armed = swept = False
    expired = later = None

    def read_then_prune(conn, workspace_id):
        nonlocal swept
        watermark = read_watermark(conn, workspace_id)
        if armed and not swept:
            # Commit on a different WAL connection after the reader pins its snapshot.
            api_app.prune_events(db, app.state.settings.event_retention_days)
            assert _retained(db)[1] == {workspace: expired}
            swept = True
        return watermark

    monkeypatch.setattr(api_app, '_event_watermark', read_then_prune)

    async def run():
        nonlocal armed, expired, later
        async with app.router.lifespan_context(app):
            with db.tx() as conn:
                first = _event(db, conn, workspace, 'already delivered')

            def during_send(frame):
                nonlocal armed, expired, later
                if _id(frame) != first:
                    return _id(frame) in (later, None)
                with db.tx() as conn:
                    expired = _event(db, conn, workspace, 'in the pinned snapshot', when=EXPIRED)
                    later = _event(db, conn, workspace, 'later')
                armed = True

            status, body = await _get_events(app, token, during_send)
            assert swept and status == 200
            assert [_id(frame) for frame in _frames(body)] == [first, expired, later]

    asyncio.run(run())


def _json(response, status=200):
    assert response.status_code == status, response.text
    return response.json()


def test_bounded_sweeps_mark_only_deleted_rows_and_keep_project_and_job_history(owner_app, monkeypatch):
    app, workspace, token = owner_app
    db = app.state.db
    days = app.state.settings.event_retention_days
    monkeypatch.setattr(event_retention, 'BATCH_SIZE', 2)
    monkeypatch.setattr(event_retention, 'MAX_BATCHES', 1)

    with TestClient(app, base_url=ORIGIN, headers={'Origin': ORIGIN}, cookies={COOKIE: token}) as client:
        created = _json(client.post('/api/v1/projects', json={'title': 'Retention fixture'}), 201)
        project_path = '/api/v1/projects/' + created['id']
        _json(client.post(project_path + '/history/restore', json={'revision': 1, 'expectedRevision': 1}))
        queued = _json(client.post('/api/v1/exports', json={'projectId': created['id']}), 202)
        job_path = '/api/v1/jobs/' + queued['id']
        _json(client.post(job_path + '/cancel'))  # Terminal saved job, no computation needed.
        with db.tx() as conn:
            conn.execute('UPDATE projects SET created_at=?,updated_at=? WHERE id=?', (EXPIRED, EXPIRED, created['id']))
            conn.execute('UPDATE revisions SET created_at=? WHERE project_id=?', (EXPIRED, created['id']))
            conn.execute('UPDATE jobs SET created_at=?,updated_at=? WHERE id=?', (EXPIRED, EXPIRED, queued['id']))
            first, refreshed, third, fourth = [row[0] for row in conn.execute('SELECT id FROM events ORDER BY id')]
            conn.execute('UPDATE events SET occurred_at=?', (EXPIRED,))
            fresh = _event(db, conn, workspace, 'still fresh')
            _add_workspace(conn)
        paths = (project_path, project_path + '/history', job_path, '/api/v1/jobs')
        before = [_json(client.get(path)) for path in paths]
        assert [item['number'] for item in before[1]] == [2, 1]
        assert before[2]['state'] == 'cancelled' and before[3] == [before[2]]

        tx = db.tx

        @contextmanager
        def refresh_before_write():
            # The sweep has selected its candidates but hasn't taken its write transaction.
            with tx() as conn:
                _stamp(conn, refreshed, utcnow())
            with tx() as conn:
                yield conn

        with monkeypatch.context() as race:
            race.setattr(db, 'tx', refresh_before_write)
            api_app.prune_events(db, days)
        assert _retained(db) == ([refreshed, third, fourth, fresh], {workspace: first})

        api_app.prune_events(db, days)
        assert _retained(db) == ([refreshed, fresh], {workspace: fourth})
        with db.tx() as conn:
            _stamp(conn, refreshed, EXPIRED)  # Deleting a lower ID cannot rewind the watermark.
            unrelated = _event(db, conn, OTHER, 'unrelated expired', when=EXPIRED)
        api_app.prune_events(db, days)
        assert _retained(db) == ([fresh], {workspace: fourth, OTHER: unrelated})
        assert [_json(client.get(path)) for path in paths] == before


def test_prune_rolls_back_deletion_if_watermark_cannot_be_written(make_app):
    app = make_app()
    db = app.state.db
    with db.tx() as conn:
        _add_workspace(conn)
        expired = _event(db, conn, OTHER, 'expired', when=EXPIRED)
        conn.execute('''CREATE TRIGGER reject_watermark BEFORE INSERT ON event_watermarks
                        BEGIN SELECT RAISE(ABORT, 'fixture watermark failure'); END''')
    with pytest.raises(sqlite3.IntegrityError, match='fixture watermark failure'):
        api_app.prune_events(db, app.state.settings.event_retention_days)
    assert _retained(db) == ([expired], {})


def test_workers_disabled_still_run_startup_sweep(make_app, monkeypatch):
    def no_runtime(*_):
        pytest.fail('workers disabled but a retention runtime was constructed')

    monkeypatch.setattr(event_retention.EventRetention, '__init__', no_runtime)
    app = make_app()
    db = app.state.db
    with db.tx() as conn:
        _add_workspace(conn)
        expired = _event(db, conn, OTHER, 'expired before startup', when=EXPIRED)
    assert _retained(db) == ([expired], {})
    with TestClient(app) as client:
        assert client.get('/api/v1/health').status_code == 200
        assert _retained(db) == ([], {OTHER: expired})


def test_workers_wait_then_prune_periodically_until_shutdown(make_app, monkeypatch):
    monkeypatch.setattr(event_retention, 'INTERVAL_SECONDS', 0.02)
    about_to_wait, allow_wait = Event(), Event()
    sweeps, runtimes, alive_at_unlock = [], [], []
    start = event_retention.EventRetention.start
    prune, acquire = api_app.prune_events, api_app.acquire_service_lock

    def observe_start(runtime):
        runtimes.append(runtime)
        wait = runtime.shutdown.wait

        def observed_wait(interval):
            if not about_to_wait.is_set():
                about_to_wait.set()
                assert allow_wait.wait(WAIT), 'fixture did not release retention timer'
            return wait(interval)

        monkeypatch.setattr(runtime.shutdown, 'wait', observed_wait)
        start(runtime)

    def observe_prune(db, days):
        sweeps.append(days)
        prune(db, days)

    def observe_acquire(root):
        lock = acquire(root)
        close = lock.close

        def observed_close():
            alive_at_unlock.append([runtime.thread.is_alive() for runtime in runtimes])
            close()

        monkeypatch.setattr(lock, 'close', observed_close)
        return lock

    monkeypatch.setattr(event_retention.EventRetention, 'start', observe_start)
    monkeypatch.setattr(api_app, 'prune_events', observe_prune)
    monkeypatch.setattr(api_app, 'acquire_service_lock', observe_acquire)
    app = make_app(start_workers=True)
    db = app.state.db
    now = datetime.now(timezone.utc)
    recent = (now - timedelta(days=1.5)).isoformat(timespec='milliseconds').replace('+00:00', 'Z')
    old = (now - timedelta(days=3)).isoformat(timespec='milliseconds').replace('+00:00', 'Z')
    with db.tx() as conn:
        _add_workspace(conn)
        kept = _event(db, conn, OTHER, 'within configured retention', when=recent)
        startup = _event(db, conn, OTHER, 'expired before startup', when=old)

    with TestClient(app) as client:
        try:
            assert about_to_wait.wait(WAIT), 'retention thread never entered its timer'
            assert sweeps == [2], 'startup must not be followed by an immediate second sweep'
            assert _retained(db) == ([kept], {OTHER: startup})
            assert client.get('/api/v1/health').status_code == 200
        finally:
            allow_wait.set()
        # Two separate arrivals after startup rule out a one-shot background sweep.
        for label in ('first tick', 'second tick'):
            with db.tx() as conn:
                expired = _event(db, conn, OTHER, label, when=old)
            deadline = monotonic() + WAIT
            expected = ([kept], {OTHER: expired})
            while (observed := _retained(db)) != expected:
                assert monotonic() < deadline, f'no periodic sweep for {label}: {observed}'
                sleep(0.01)

    assert alive_at_unlock == [[False]]
    with state_gate.maintenance_locks(db.root):
        assert _retained(db) == expected


def test_undrained_retention_keeps_state_gate(make_app, monkeypatch):
    monkeypatch.setattr(event_retention, 'INTERVAL_SECONDS', 0.02)
    entered, release = Event(), Event()
    retained, timed_joins = [], []
    monkeypatch.setattr(state_gate, '_undrained_state_locks', retained)
    prune, start, join = api_app.prune_events, event_retention.EventRetention.start, Thread.join
    runtime = None

    def observe_start(retention):
        nonlocal runtime
        runtime = retention
        start(retention)

    def hold_periodic_sweep(db, days):
        if runtime is not None and current_thread() is runtime.thread:
            entered.set()
            assert release.wait(2 * WAIT), 'fixture did not release the in-flight sweep'
        prune(db, days)

    def expire_retention_join(thread, timeout=None):
        if runtime is not None and thread is runtime.thread:
            timed_joins.append(timeout)
            timeout = 0  # Force the timed-out result, without spending three wall-clock seconds.
        return join(thread, timeout)

    monkeypatch.setattr(event_retention.EventRetention, 'start', observe_start)
    monkeypatch.setattr(api_app, 'prune_events', hold_periodic_sweep)
    monkeypatch.setattr(Thread, 'join', expire_retention_join)
    app = make_app(start_workers=True)
    db = app.state.db
    try:
        with TestClient(app) as client:
            assert entered.wait(WAIT), 'periodic sweep never entered'
            assert client.get('/api/v1/health').status_code == 200
        assert timed_joins == [3] and runtime.shutdown.is_set() and runtime.thread.is_alive()
        with pytest.raises(ApiError) as failure, state_gate.maintenance_locks(db.root):
            pytest.fail('maintenance obtained the gate with an in-flight retention sweep')
        assert failure.value.code == 'CLEANUP_BUSY'
    finally:
        if runtime is not None:
            runtime.shutdown.set()  # Also stop the test worker if the assertions above fail.
        release.set()
        worker = runtime.thread if runtime is not None else None
        if worker is not None and worker.ident is not None:
            join(worker, WAIT)
            assert not worker.is_alive()
        # Dispose the test-owned handle only after the writer is done. Production keeps it until exit.
        for lock in retained:
            lock.close()
    with state_gate.maintenance_locks(db.root):
        pass
