"""Process-level §17.3 checks over real immutable staging and offline state fences."""

import asyncio
import json
import multiprocessing
import os
import re
import subprocess
import sys
from contextlib import contextmanager
from hashlib import sha256
from pathlib import Path
from unittest.mock import patch

import pytest

from services.api import core
from services.api.core import REPO, AssetStore, Db, ProcessLock

WAIT = 30
CLI_TIMEOUT = 15
PARTIAL = b'synthetic-interrupted-copy-prefix-marker'
TAIL = b'synthetic-unstaged-copy-suffix-marker'
PAYLOAD = PARTIAL + b' ' + TAIL
FINGERPRINT = sha256(PAYLOAD).hexdigest()
PARTIAL_EXIT, LINKED_EXIT = 41, 42
WORKER_LOCKS = ('heavy-worker.lock', 'generation-worker.lock')
# These payloads hash to the same shard as PAYLOAD, but to different blob names.
SIBLINGS = (
    ('synthetic registered neighbor A.dat', b'synthetic-registered-neighbor-a-156'),
    ('synthetic registered neighbor B.dat', b'synthetic-registered-neighbor-b-157'),
)


@contextmanager
def _child(target, *args):
    ctx = multiprocessing.get_context('spawn')  # Never inherit the lock under test.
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
            assert not process.is_alive(), 'fixture child did not exit after being killed'
        process.close()


def _receive(pipe, timeout=WAIT):
    assert pipe.poll(timeout), 'timed out waiting for the fixture process barrier'
    return pipe.recv()


def _expect_exit(process, code):
    process.join(WAIT)
    assert process.exitcode == code, f'fixture process exit code: {process.exitcode}, expected {code}'


def _finish(process, pipe):
    pipe.send('finish')
    _expect_exit(process, 0)


def _stage_in_service(pipe, root, source, phase):
    from services.api.app import create_app
    from services.api.auth import MemorySecrets
    from services.api.settings import Settings

    real_link = os.link

    def interrupt_copy(source_stream, stage_stream, _length):
        # Use the fd opened by stage() for the incomplete copy, then bypass its finally block.
        prefix = source_stream.read(len(PARTIAL))
        assert prefix == PARTIAL
        stage_stream.write(prefix)
        stage_stream.flush()
        os.fsync(stage_stream.fileno())
        os._exit(PARTIAL_EXIT)

    def intercept_link(temp, target):
        if phase == 'linked':
            real_link(temp, target)
            os._exit(LINKED_EXIT)  # Both real directory entries exist; stage() has not unlinked temp.
        # stage() has already flushed, fsynced and closed the complete temporary copy.
        pipe.send((Path(temp), target))
        assert _receive(pipe, 2 * WAIT) == 'finish'
        real_link(temp, target)

    async def write():
        app = create_app(Settings(root), secret_store=MemorySecrets(), start_workers=False)
        hook = (patch.object(core.shutil, 'copyfileobj', interrupt_copy) if phase == 'partial'
                else patch.object(core.os, 'link', intercept_link))
        # Use the service's actual lifespan lock and writer admission; no server or workers.
        async with app.router.lifespan_context(app):
            with app.state.request_drain.storage_request(), hook:
                staged = app.state.assets.stage(source, source.name, mime='application/octet-stream')
            assert phase == 'paused', 'stage returned without reaching the crash hook'
            assert staged.sha256 == FINGERPRINT and staged.size == len(PAYLOAD)

    asyncio.run(write())


def _hold_legacy_lock(pipe, root, name):
    lock = ProcessLock(root / name)
    assert lock.acquire()
    try:
        pipe.send('locked')
        assert _receive(pipe, 2 * WAIT) == 'finish'
    finally:
        lock.close()


@pytest.fixture
def state(tmp_path):
    db = Db(tmp_path / 'private staging fixture state')
    store = AssetStore(db)
    target = store.blob(FINGERPRINT)
    with db.tx() as conn:
        conn.execute("INSERT INTO workspaces VALUES ('fixture', 'Fixture', 'fixture')")
    for name, payload in SIBLINGS:
        sibling = tmp_path / name
        sibling.write_bytes(payload)
        asset = store.put('fixture', sibling, name, mime='application/octet-stream')
        blob = store.path('fixture', asset['id'])
        assert blob.parent == target.parent and blob != target
    source = tmp_path / 'synthetic original staging payload.dat'
    source.write_bytes(PAYLOAD)
    return db, source, target


def _file(path):
    info = path.stat()
    return info.st_dev, info.st_ino, info.st_nlink, path.read_bytes()


def _asset_files(db):
    return {path: _file(path) for path in (db.root / 'assets').glob('*/*')}


def _publications(db):
    with db.read() as conn:
        return {table: [tuple(row) for row in conn.execute(f'SELECT * FROM {table} ORDER BY id')]
                for table in ('assets', 'jobs', 'print_intents', 'events')}


def _inspect(db, source, target):
    files, publications = _asset_files(db), _publications(db)
    result = subprocess.run(
        [sys.executable, '-B', '-m', 'services.api.cli', 'inspect-staging', '--state', str(db.root)],
        cwd=REPO, env={**os.environ, 'STUDIO_STATE': str(db.root)}, capture_output=True, text=True, timeout=CLI_TIMEOUT,
    )
    assert _asset_files(db) == files
    assert _publications(db) == publications

    # Examine both streams as well as decoded JSON (including escaped Windows paths).
    output = result.stdout + '\n' + result.stderr
    if result.returncode == 0:
        output += '\n' + json.dumps(json.loads(result.stdout), ensure_ascii=False)
    output = re.sub(r'\\+', '/', output).casefold()
    for path in (db.root, db.path, source, target, *files):
        assert path.as_posix().casefold() not in output
        assert path.name.casefold() not in output
    for name, _ in SIBLINGS:
        assert name.casefold() not in output
    for payload in (PARTIAL, TAIL, PAYLOAD, *(info[-1] for info in files.values())):
        assert payload.decode('ascii').casefold() not in output
        assert sha256(payload).hexdigest() not in output
    return result


def _report(result, count=0, logical_bytes=0, *, linked=0):
    assert result.returncode == 0, (result.stdout, result.stderr)
    report = json.loads(result.stdout)
    assert report['complete'] is (linked == 0)
    assert report['deletionAvailable'] is False
    assert report['limitReached'] is False
    assert type(report['entriesScanned']) is int and report['entriesScanned'] >= count + linked
    for obj, key, expected in (
        (report, 'candidateCount', count),
        (report, 'candidateLogicalBytes', logical_bytes),
        (report['skipped'], 'linkedEntries', linked),
        (report['skipped'], 'unsafeShards', 0),
        (report['skipped'], 'unsafeEntries', 0),
        (report['skipped'], 'changedOrUnreadable', 0),
    ):
        assert type(obj[key]) is int and obj[key] == expected, report


def _busy(result):
    assert result.returncode != 0
    assert not result.stdout.strip()
    lines = result.stderr.strip().splitlines()
    assert len(lines) == 1 and lines[0].startswith('CLEANUP_BUSY:'), result.stderr
    assert '/' not in lines[0] and '\\' not in lines[0], result.stderr


def _staging_file(path, target, payload):
    assert path.parent == target.parent
    assert re.fullmatch(r'\.incoming-[a-z0-9_]{8}', path.name)
    assert path.read_bytes() == payload


def _paused_temp(pipe, target):
    temp, dest = _receive(pipe)
    assert dest == target and not target.exists()
    _staging_file(temp, target, PAYLOAD)
    assert temp.stat().st_nlink == 1
    return temp


@pytest.mark.parametrize(('phase', 'exit_code'), [('partial', PARTIAL_EXIT), ('linked', LINKED_EXIT)],
                         ids=['partial-copy-before-link', 'after-link-before-unlink'])
def test_inspect_staging_after_hard_exit(state, phase, exit_code):
    db, source, target = state
    siblings, publications = _asset_files(db), _publications(db)
    initial = _inspect(db, source, target)
    with _child(_stage_in_service, db.root, source, phase) as (process, _):
        _expect_exit(process, exit_code)

    [old_temp] = target.parent.glob('.incoming-*')
    linked = phase == 'linked'
    _staging_file(old_temp, target, PAYLOAD if linked else PARTIAL)
    old = _file(old_temp)
    assert old_temp.stat().st_nlink == (2 if linked else 1)
    expected = siblings | {old_temp: old}
    if linked:
        assert old_temp.samefile(target)  # Prove the alias in the local fixture, never via CLI output.
        assert target.read_bytes() == PAYLOAD
        expected[target] = old
    else:
        assert not target.exists()
    assert _asset_files(db) == expected
    assert _publications(db) == publications
    interrupted = _inspect(db, source, target)

    if not linked:
        # A fresh service process really retries stage() with the same source.
        with _child(_stage_in_service, db.root, source, 'paused') as (process, pipe):
            new_temp = _paused_temp(pipe, target)
            assert new_temp != old_temp
            new = _file(new_temp)
            assert _asset_files(db) == expected | {new_temp: new}
            _finish(process, pipe)
        assert not new_temp.exists()
        assert _asset_files(db) == expected | {target: new}
        assert _publications(db) == publications
        retried = _inspect(db, source, target)

    if linked:
        _report(interrupted, linked=1)
    else:
        _report(interrupted, 1, len(PARTIAL))
        _report(retried, 1, len(PARTIAL))
    _report(initial)


def test_inspect_staging_refuses_active_writer_then_succeeds_after_drain(state):
    db, source, target = state
    siblings, publications = _asset_files(db), _publications(db)
    with _child(_stage_in_service, db.root, source, 'paused') as (process, pipe):
        temp = _paused_temp(pipe, target)
        assert not any((db.root / name).exists() for name in WORKER_LOCKS)
        staged = _file(temp)
        assert _asset_files(db) == siblings | {temp: staged}
        assert _publications(db) == publications
        refused = _inspect(db, source, target)
        assert process.is_alive()  # The CLI completed before the writer was released.
        _finish(process, pipe)

    assert not temp.exists()
    assert _asset_files(db) == siblings | {target: staged}
    assert _publications(db) == publications
    drained = _inspect(db, source, target)
    _busy(refused)
    _report(drained)


@pytest.mark.parametrize('name', WORKER_LOCKS)
def test_inspect_staging_refuses_each_legacy_worker_lock(state, name):
    db, source, target = state
    with _child(_hold_legacy_lock, db.root, name) as (process, pipe):
        assert _receive(pipe) == 'locked'
        refused = _inspect(db, source, target)
        assert process.is_alive()
        _finish(process, pipe)
    released = _inspect(db, source, target)
    _busy(refused)
    _report(released)
