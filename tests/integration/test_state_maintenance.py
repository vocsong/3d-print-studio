"""O02 state fences over disposable SQLite state and real OS locks; no sockets."""

import asyncio
import json
import multiprocessing
import os
import subprocess
import sys
from contextlib import closing, contextmanager
from threading import Event, Thread, current_thread
from unittest.mock import patch

import pytest
from fastapi.testclient import TestClient
from httpx import ASGITransport, AsyncClient

from services.api import app as api_app
from services.api.adapters.ai.generation import GenerationWorker
from services.api.auth import MemorySecrets
from services.api.core import REPO, ApiError, Db, ProcessLock
from services.api.domain.jobs import Jobs
from services.api.settings import Settings
from services.api.state_gate import maintenance_locks

WAIT = 30
OLD = 1_700_000_000
ORIGIN = 'http://127.0.0.1:8000'
HEALTH = '/api/v1/health'
PAYLOAD = b'fixture upload bytes (never computed)'
WORKER_LOCKS = ('heavy-worker.lock', 'generation-worker.lock')


def _app(root, *, start_workers=False):
    return api_app.create_app(Settings(root, origin=ORIGIN), secret_store=MemorySecrets(), start_workers=start_workers)


def _receive(pipe):
    assert pipe.poll(WAIT), 'timed out waiting for the other process to reach the barrier'
    return pipe.recv()


@contextmanager
def _child(target, *args):
    # Spawn even on POSIX so a fork cannot inherit the lock under test.
    ctx = multiprocessing.get_context('spawn')
    parent, child = ctx.Pipe()
    process = ctx.Process(target=target, args=(child, *args))
    try:
        process.start()
        child.close()
        yield process, parent
    finally:
        child.close()
        parent.close()
        if process.pid is not None:
            if process.is_alive():
                process.kill()
            process.join(WAIT)
        process.close()


def _finish(process, pipe, command='stop'):
    pipe.send(command)
    process.join(WAIT)
    assert process.exitcode == 0, f'fixture process exit code: {process.exitcode}'


def _cli(root, *, apply=False):
    cmd = [sys.executable, '-B', '-m', 'services.api.cli', 'cleanup', '--state', str(root)]
    return subprocess.run(cmd + (['--apply'] if apply else []), cwd=REPO, capture_output=True, text=True,
                          env={**os.environ, 'STUDIO_STATE': str(root)}, timeout=15)


def _cleanup_busy(result):
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert result.stderr.startswith('CLEANUP_BUSY:'), result.stderr
    assert not result.stdout


def _plan(result, payload, *, removed, byte_count=len(PAYLOAD)):
    assert result.returncode == 0, (result.stdout, result.stderr)
    assert json.loads(result.stdout) == {
        'scratch': [{'name': payload.parent.name, 'bytes': byte_count}],
        'bytes': byte_count, 'removed': removed, 'originals': 'retained',
    }


def _not_ready(response):
    assert response.status_code == 503, response.text
    assert response.json()['code'] == 'SERVICE_NOT_READY'


def _age_payload(path):
    for item in (path, path.parent):
        os.utime(item, (OLD, OLD))


def _old_scratch(state):
    payload = state / 'jobs' / 'upload-stale' / 'payload'
    payload.parent.mkdir()
    payload.write_bytes(PAYLOAD)
    _age_payload(payload)
    return payload


@pytest.fixture
def scratch(tmp_path):
    state = Db(tmp_path / 'state').root
    return state, _old_scratch(state)


def _serve_idle(pipe, root):
    with TestClient(_app(root)) as client:
        assert client.get(HEALTH).status_code == 200
        pipe.send('serving')
        assert _receive(pipe) == 'shutdown'
    pipe.send('stopped')
    assert _receive(pipe) == 'stop'


def _hold_maintenance(pipe, root):
    with maintenance_locks(root):
        pipe.send('locked')
        assert _receive(pipe) == 'stop'


def _hold_worker(pipe, path):
    lock = ProcessLock(path)
    assert lock.acquire()
    try:
        pipe.send('locked')
        assert _receive(pipe) == 'stop'
    finally:
        lock.close()


def test_cleanup_apply_refuses_idle_service_even_with_workers_disabled(scratch):
    state, payload = scratch
    with _child(_serve_idle, state) as (process, pipe):
        assert _receive(pipe) == 'serving'
        _plan(_cli(state), payload, removed=False)
        _cleanup_busy(_cli(state, apply=True))
        # No worker can explain the refusal; the busy state gate is checked first.
        assert not any((state / name).exists() for name in WORKER_LOCKS)
        assert payload.read_bytes() == PAYLOAD
        pipe.send('shutdown')
        assert _receive(pipe) == 'stopped'
        # Clean shutdown releases the gate even though the child process is still alive.
        _plan(_cli(state, apply=True), payload, removed=True)
        assert not payload.parent.exists()
        _finish(process, pipe)


def test_maintenance_refuses_factory_and_prepared_startup_before_migration_or_prune(tmp_path):
    app = _app(tmp_path / 'state')
    db = app.state.db
    with db.tx() as conn:
        conn.execute("INSERT INTO workspaces VALUES ('fixture','Fixture','2000-01-01')")
        event = db.event(conn, 'fixture', 'job', 'fixture', 'job.queued', 'fixture', {})
        conn.execute("UPDATE events SET occurred_at='2000-01-01T00:00:00Z' WHERE id=?", (event,))

    with closing(TestClient(app)) as dormant:  # Explicitly omit ASGI lifespan.
        _not_ready(dormant.get(HEALTH))
    with _child(_hold_maintenance, db.root) as (process, pipe):
        assert _receive(pipe) == 'locked'
        with (
            patch.object(Db, 'migrate', side_effect=AssertionError('migration ran while maintenance held the state')),
            patch.object(api_app, 'prune_events', side_effect=AssertionError('startup pruned while maintenance held the state')),
        ):
            with pytest.raises(ApiError) as factory:
                _app(db.root)
            assert factory.value.code == 'STATE_BUSY'
            with pytest.raises(ApiError) as startup, TestClient(app):
                pytest.fail('the prepared app entered its lifespan during maintenance')
            assert startup.value.code == 'STATE_BUSY'
        with (
            patch.object(app.state.auth, 'lookup', side_effect=AssertionError('HTTP reached auth without admission')),
            closing(TestClient(app)) as dormant,
        ):
            _not_ready(dormant.get('/api/v1/auth/session'))
            _not_ready(dormant.post('/api/v1/imports'))
        with db.read() as conn:
            assert conn.execute('SELECT id FROM events WHERE id=?', (event,)).fetchone() is not None
        _finish(process, pipe)
    with TestClient(app) as ready:
        assert ready.get(HEALTH).status_code == 200
        with db.read() as conn:
            assert conn.execute('SELECT id FROM events WHERE id=?', (event,)).fetchone() is None
    with closing(TestClient(app)) as dormant:
        _not_ready(dormant.get(HEALTH))


@pytest.mark.parametrize('name', WORKER_LOCKS)
def test_cleanup_apply_refuses_each_legacy_worker_lock(scratch, name):
    state, payload = scratch
    with _child(_hold_worker, state / name) as (process, pipe):
        assert _receive(pipe) == 'locked'
        _cleanup_busy(_cli(state, apply=True))
        if name == 'heavy-worker.lock':
            assert not (state / 'generation-worker.lock').exists()
        # Also exercise unwinding a partial acquisition without a process exit to release it.
        with pytest.raises(ApiError) as error, maintenance_locks(state):
            pytest.fail('maintenance ignored the worker fence')
        assert error.value.code == 'CLEANUP_BUSY'
        _app(state)
        assert payload.read_bytes() == PAYLOAD
        _finish(process, pipe)
    _plan(_cli(state, apply=True), payload, removed=True)
    assert not payload.parent.exists()


@pytest.mark.parametrize(('make_root', 'code'), [
    (False, 'CLEANUP_UNSAFE_ROOT'), (True, 'CLEANUP_INVALID_STATE'),
], ids=['missing-root', 'empty-root'])
def test_cleanup_apply_does_not_initialize_state(tmp_path, make_root, code):
    root = (tmp_path / 'not-a-state').resolve()
    if make_root:
        root.mkdir(mode=0o700)
    result = _cli(root, apply=True)
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert result.stderr.startswith(code + ':'), result.stderr
    assert root.exists() is make_root
    if make_root:
        assert list(root.iterdir()) == []


def test_cleanup_apply_does_not_migrate_an_older_database(tmp_path):
    migrations = tmp_path / 'older-installation' / 'migrations'
    migrations.mkdir(parents=True)
    core_sql = '001_core.sql'
    (migrations / core_sql).write_bytes((REPO / 'migrations' / core_sql).read_bytes())
    with patch('services.api.core.REPO', migrations.parent):
        db = Db(tmp_path / 'state')
    payload = _old_scratch(db.root)
    before = db.path.read_bytes()

    result = _cli(db.root, apply=True)
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert result.stderr.startswith('CLEANUP_INVALID_STATE:'), result.stderr
    assert db.path.read_bytes() == before
    assert payload.read_bytes() == PAYLOAD


def _serve_blocked_upload(pipe, root, archive):
    async def drive_upload():
        app = _app(root)
        path = '/api/v1/print-archive' if archive else '/api/v1/imports'
        name, payload = ('fixture.gcode', b'; ' + PAYLOAD) if archive else ('fixture.stl', PAYLOAD)
        method = 'stage' if archive else 'put'
        publish = getattr(app.state.assets, method)
        loop = asyncio.get_running_loop()
        staged, resume = loop.create_future(), Event()

        def pause_storage(*args, **kwargs):
            # The real sync route has copied the HTTP bytes into its scratch directory.
            loop.call_soon_threadsafe(staged.set_result, args[0 if archive else 1])
            assert resume.wait(2 * WAIT), 'upload never released'
            return publish(*args, **kwargs)

        async with AsyncClient(transport=ASGITransport(app=app), base_url=ORIGIN) as client:
            with patch.object(app.state.assets, method, pause_storage):
                async with asyncio.TaskGroup() as tasks:
                    try:
                        async with app.router.lifespan_context(app):
                            headers = {'Origin': ORIGIN}
                            setup = await client.post('/api/v1/auth/setup', headers=headers, json={
                                'username': 'fixture', 'password': 'synthetic fixture password',
                            })
                            assert setup.status_code == 201, setup.text
                            upload = tasks.create_task(client.post(path, headers=headers, files={
                                'file': (name, payload, 'application/octet-stream'),
                            }))
                            pipe.send(('staged', await asyncio.wait_for(staged, timeout=WAIT)))
                            assert await asyncio.to_thread(_receive, pipe) == 'shutdown'
                        # Model a server that delivers lifespan shutdown before the sync request has drained.
                        _not_ready(await client.get(HEALTH))
                        pipe.send('stopped')
                        assert await asyncio.to_thread(_receive, pipe) == 'resume'
                    finally:
                        resume.set()
                response = upload.result()
                if archive:
                    assert response.status_code == 201, response.text
                    assert response.json()['kind'] == 'external_print_archive'
                else:
                    assert response.status_code == 202, response.text
                    assert response.json()['state'] == 'queued'

    asyncio.run(drive_upload())


@pytest.mark.parametrize('archive', [False, True], ids=['model', 'print-archive'])
def test_cleanup_apply_refuses_blocked_sync_upload_through_lifespan_shutdown(tmp_path, archive):
    root = (tmp_path / 'state').resolve()
    expected = b'; ' + PAYLOAD if archive else PAYLOAD
    with _child(_serve_blocked_upload, root, archive) as (process, pipe):
        phase, path = _receive(pipe)
        assert phase == 'staged'
        assert path.parent.parent == root / 'jobs' and path.parent.name.startswith('upload-')
        assert path.read_bytes() == expected
        _age_payload(path)
        # The real scratch is a cleanup candidate if the fence is bypassed.
        _plan(_cli(root), path, removed=False, byte_count=len(expected))
        _cleanup_busy(_cli(root, apply=True))
        pipe.send('shutdown')
        assert _receive(pipe) == 'stopped'
        _cleanup_busy(_cli(root, apply=True))
        assert path.read_bytes() == expected
        _finish(process, pipe, 'resume')
    assert not path.parent.exists()  # The resumed upload cleaned up its own staging.


def _serve_with_timed_out_join(pipe, root, worker):
    started, release = Event(), Event()
    blocked = None
    join = Thread.join
    timed_joins = []

    def block(_worker):
        nonlocal blocked
        blocked = current_thread()
        started.set()
        release.wait(2 * WAIT)  # No legacy worker lock, so only the state gate can keep maintenance out.

    def join_now(thread, timeout=None):
        if thread is blocked:
            assert timeout is not None and timeout > 0
            timed_joins.append(timeout)
            timeout = 0
        return join(thread, timeout)

    with patch.object(worker, '_loop', block), patch.object(Thread, 'join', join_now):
        app = _app(root, start_workers=True)
        with TestClient(app) as client:
            assert started.wait(WAIT), 'fixture worker did not start'
            assert client.get(HEALTH).status_code == 200
            pipe.send('serving')
            assert _receive(pipe) == 'shutdown'
        assert timed_joins and blocked.is_alive()
        with closing(TestClient(app)) as dormant:
            _not_ready(dormant.get(HEALTH))
        pipe.send('undrained')
        assert _receive(pipe) == 'exit'
        assert blocked.is_alive()
        os._exit(0)  # Bypass all Python teardown: the kernel must release the held lock.


@pytest.mark.parametrize('worker', [Jobs, GenerationWorker], ids=['heavy-worker', 'generation-worker'])
def test_timed_out_shutdown_keeps_state_locked_until_os_exit_without_unlink(scratch, worker):
    state, payload = scratch
    lock = state / 'state-maintenance.lock'
    with _child(_serve_with_timed_out_join, state, worker) as (process, pipe):
        assert _receive(pipe) == 'serving'
        original_lock = lock.stat()
        pipe.send('shutdown')
        assert _receive(pipe) == 'undrained'
        assert os.path.samestat(original_lock, lock.stat())
        with pytest.raises(ApiError) as error:
            _app(state)
        assert error.value.code == 'STATE_BUSY'
        _cleanup_busy(_cli(state, apply=True))
        assert payload.read_bytes() == PAYLOAD
        _finish(process, pipe, 'exit')
    assert os.path.samestat(original_lock, lock.stat())
    _plan(_cli(state, apply=True), payload, removed=True)
    assert not payload.parent.exists()
    assert os.path.samestat(original_lock, lock.stat())
    with TestClient(_app(state)) as client:
        assert client.get(HEALTH).status_code == 200
