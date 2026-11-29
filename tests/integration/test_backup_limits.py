"""Local ZIP and SQLite boundary checks over disposable state only."""

import errno
import io
import os
import sqlite3
import zipfile
from contextlib import closing
from pathlib import Path

import pytest

from services.api.adapters.ai import generation
from services.api.cli import main
from services.api.core import ApiError, AssetStore, Db, insufficient_disk
from services.api.domain import portability
from services.api.domain.jobs import job_payload
from services.api.domain.studio import Studio


@pytest.fixture
def synthetic_state(tmp_path):
    db = Db(tmp_path / 'source-state')
    with db.tx() as conn:
        conn.execute("INSERT INTO workspaces VALUES ('fixture','Fixture','2026-01-01')")
        # The live file must be larger than the compacted copy that goes in the ZIP.
        conn.execute('CREATE TABLE scratch (payload BLOB)')
        conn.execute('INSERT INTO scratch VALUES (zeroblob(262144))')
        conn.execute('DROP TABLE scratch')
    store = AssetStore(db)
    seed = tmp_path / 'fixture.bin'
    blobs = {}
    for payload in (b'first synthetic blob' * 100, b'second synthetic blob' * 100):
        seed.write_bytes(payload)
        row = store.put('fixture', seed, seed.name)
        blobs[row['sha256']] = payload
    store.put('fixture', seed, 'second-reference.bin')  # Same bytes, distinct asset ID.
    seed.write_bytes(b'old support archive is not part of a backup')
    store.put('fixture', seed, 'previous-support.zip', kind='support')
    return db, blobs


def _snapshot(db, work):
    work.mkdir()
    target = work / 'snapshot.zip'
    portability.backup_snapshot(db, target, work)
    return target


def _assert_restored(destination, blobs):
    assert (destination / 'restore-hold').is_file()
    assert {p.parent.name + p.name: p.read_bytes() for p in (destination / 'assets').glob('*/*')} == blobs
    with closing(sqlite3.connect(destination / 'studio.sqlite3')) as conn:
        assert conn.execute('SELECT count(*), count(DISTINCT sha256) FROM assets').fetchone() == (3, 2)


@pytest.mark.parametrize(('cap', 'limit'), [
    ('MAX_BACKUP_ENTRIES', 'ZIP entries'),
    ('MAX_BACKUP_MANIFEST', 'manifest bytes'),
    ('MAX_BACKUP_EXPANDED', 'expanded bytes'),
], ids=['entries', 'manifest', 'expanded'])
def test_backup_and_restore_agree_on_limits(tmp_path, synthetic_state, monkeypatch, cap, limit):
    db, blobs = synthetic_state
    if cap == 'MAX_BACKUP_MANIFEST':
        # Production values are ASCII. Exercise bytes vs code points through the timestamp seam.
        monkeypatch.setattr(portability, 'utcnow', lambda: 'synthetic timestamp \u00e9')
    reference = _snapshot(db, tmp_path / 'reference')
    with zipfile.ZipFile(reference) as archive:
        members = archive.infolist()
        assert {i.filename for i in members} == {'studio.sqlite3', 'manifest.json', *(f'assets/{sha}' for sha in blobs)}
        copy_bytes = archive.getinfo('studio.sqlite3').file_size
        manifest_bytes = len(archive.read('manifest.json'))
        assert copy_bytes < db.path.stat().st_size
        exact = {
            'MAX_BACKUP_ENTRIES': len(members),
            'MAX_BACKUP_MANIFEST': manifest_bytes,
            'MAX_BACKUP_EXPANDED': copy_bytes + manifest_bytes + sum(map(len, blobs.values())),
        }[cap]

    # The old reader used literals for two caps; injecting the constants also allows a red run there.
    monkeypatch.setattr(portability, cap, exact - 1, raising=False)
    rejected_work = tmp_path / 'over-limit'
    with pytest.raises(ApiError) as writer:
        _snapshot(db, rejected_work)
    assert writer.value.code == 'BACKUP_TOO_LARGE' and writer.value.status == 413
    assert limit in writer.value.message
    assert not (rejected_work / 'snapshot.zip').exists()

    destination = tmp_path / 'restored'
    with pytest.raises(ApiError) as reader:
        portability.restore_backup(reference, destination)
    assert reader.value.code == 'INVALID_BACKUP'
    assert not destination.exists()

    monkeypatch.setattr(portability, cap, exact)
    accepted = _snapshot(db, tmp_path / 'at-limit')
    assert portability.restore_backup(accepted, destination) == destination
    _assert_restored(destination, blobs)


@pytest.mark.parametrize('route', ['cli', 'job'])
def test_oversize_backup_is_not_published(tmp_path, synthetic_state, monkeypatch, capsys, route):
    db, _ = synthetic_state
    monkeypatch.setattr(portability, 'MAX_BACKUP_ENTRIES', 3, raising=False)
    if route == 'cli':
        output = tmp_path / 'output.zip'
        umask = os.umask(0o077)
        try:
            status = main(['backup', '--state', str(db.root), str(output)])
        finally:
            os.umask(umask)
        assert status == 1
        assert capsys.readouterr().err.startswith('BACKUP_TOO_LARGE:')
        assert not output.exists()
        assert not list(tmp_path.glob('.vocs-backup-*'))
    else:
        jobs = Studio(db, AssetStore(db), slicers=None).jobs
        with db.tx() as conn:
            queued = jobs.enqueue(conn, 'fixture', 'backup', {}, 'synthetic-correlation')
        jobs._execute(jobs._claim())
        failed = job_payload(jobs.get('fixture', queued['id']))
        assert failed['state'] == 'failed' and failed['result'] is None
        assert failed['error']['code'] == 'BACKUP_TOO_LARGE'
        with db.read() as conn:
            assert conn.execute("SELECT count(*) FROM assets WHERE kind='backup'").fetchone()[0] == 0
        assert not list((db.root / 'jobs').iterdir())


@pytest.mark.parametrize('route', ['cli', 'job'])
@pytest.mark.parametrize('member', ['asset', 'database'])
def test_same_size_copy_drift_is_not_published(tmp_path, synthetic_state, monkeypatch, capsys, route, member):
    db, blobs = synthetic_state
    store = AssetStore(db)
    blob = store.blob(next(iter(blobs)))
    hash_file, open_file = portability.file_hash, Path.open
    hashing = False
    drifted = []

    def inspect_hash(path):
        nonlocal hashing
        hashing = True
        try:
            return hash_file(path)
        finally:
            hashing = False

    def open_for_copy(path, mode='r', *args, **kwargs):
        bound = path == blob if member == 'asset' else path.name == 'backup.sqlite3'
        if mode != 'rb' or hashing or not bound:
            return open_file(path, mode, *args, **kwargs)
        with open_file(path, mode, *args, **kwargs) as source:
            data = source.read()
        changed = data[:-1] + bytes([data[-1] ^ 1])
        assert changed != data and len(changed) == len(data)
        drifted.append(path)
        return io.BytesIO(changed)

    monkeypatch.setattr(portability, 'file_hash', inspect_hash)
    monkeypatch.setattr(Path, 'open', open_for_copy)
    code = 'ASSET_INTEGRITY' if member == 'asset' else 'BACKUP_INTEGRITY'
    if route == 'cli':
        output = tmp_path / 'output.zip'
        umask = os.umask(0o077)
        try:
            status = main(['backup', '--state', str(db.root), str(output)])
        finally:
            os.umask(umask)
        assert len(drifted) == 1
        if output.exists():
            # The old writer can emit a valid ZIP with payload that restore won't accept.
            with pytest.raises(ApiError) as refused:
                portability.restore_backup(output, tmp_path / 'failed-restore')
            assert refused.value.code == 'INVALID_BACKUP'
        assert status == 1 and capsys.readouterr().err.startswith(code + ':')
        assert not output.exists()
        assert not list(tmp_path.glob('.vocs-backup-*'))
    else:
        jobs = Studio(db, store, slicers=None).jobs
        with db.tx() as conn:
            queued = jobs.enqueue(conn, 'fixture', 'backup', {}, 'synthetic-correlation')
        jobs._execute(jobs._claim())
        saved = job_payload(jobs.get('fixture', queued['id']))
        assert len(drifted) == 1
        assert saved['state'] == 'failed' and saved['result'] is None
        assert saved['error']['code'] == code
        with db.read() as conn:
            assert conn.execute("SELECT count(*) FROM assets WHERE kind='backup'").fetchone()[0] == 0
        assert not list((db.root / 'jobs').iterdir())
    with open_file(blob, 'rb') as source:
        assert source.read() == blobs[next(iter(blobs))]  # Fault substitution didn't touch the registered file.


def test_backup_member_growth_is_refused_before_exceeding_bound(tmp_path, monkeypatch):
    source = tmp_path / 'source.bin'
    source.write_bytes(b'abcd')
    bound = {'size': source.stat().st_size, 'sha256': portability.file_hash(source)}
    with source.open('ab') as file:
        file.write(b'too long')  # Simulate growth after the size was checked.
    monkeypatch.setattr(portability, 'BATCH', 4)
    with zipfile.ZipFile(tmp_path / 'scratch.zip', 'x') as archive:
        with pytest.raises(ApiError) as refused:
            portability._write_backup_member(archive, source, 'assets/' + bound['sha256'], bound, lambda: None)
        assert refused.value.code == 'ASSET_INTEGRITY'
        assert archive.infolist()[0].file_size == bound['size']
        assert 'manifest.json' not in archive.namelist()


@pytest.mark.parametrize('phase', ['extract', 'sqlite-save', 'publish'])
def test_restore_disk_full_is_retryable_after_preflight(tmp_path, synthetic_state, monkeypatch, phase):
    db, blobs = synthetic_state
    source = _snapshot(db, tmp_path / 'archive')
    original = source.read_bytes()
    destination = tmp_path / 'restored'
    preflights = []
    check_disk = portability.check_disk

    def preflight(stage, expanded):
        check_disk(stage, expanded)
        preflights.append(stage)

    def disk_full():
        return OSError(errno.ENOSPC, 'synthetic storage fault')

    def extract(incoming, output, length):
        assert len(preflights) == 1
        assert output.write(incoming.read(8)) == 8
        raise disk_full()

    def save(staged_db, conn):
        assert preflights == [staged_db.root]
        assert (staged_db.root / 'restore-hold').is_file()
        # Real SQLite reports SQLITE_FULL at a logical page ceiling without filling a device.
        pages = conn.execute('PRAGMA page_count').fetchone()[0]
        conn.execute(f'PRAGMA max_page_count={pages}')
        conn.execute('CREATE TABLE fill_fixture (payload BLOB)')
        conn.execute('INSERT INTO fill_fixture VALUES (zeroblob(1048576))')
        pytest.fail('SQLite did not reach the page ceiling')

    def publish(stage, target):
        assert preflights == [stage] and target == destination
        _assert_restored(stage, blobs)
        raise disk_full()

    with monkeypatch.context() as fault:
        fault.setattr(portability, 'check_disk', preflight)
        if phase == 'extract':
            fault.setattr(portability.shutil, 'copyfileobj', extract)
        elif phase == 'sqlite-save':
            fault.setattr(generation, 'freeze_restored_generations', save)
        else:
            fault.setattr(Path, 'rename', publish)
        with pytest.raises(ApiError) as caught:
            portability.restore_backup(source, destination)

    assert caught.value.code == 'INSUFFICIENT_DISK'
    assert caught.value.status == 507 and caught.value.retryable
    if phase == 'sqlite-save':
        assert caught.value.__cause__.sqlite_errorcode == sqlite3.SQLITE_FULL
    assert not destination.exists()
    assert not list(tmp_path.glob('.vocs-restore-*'))
    assert source.read_bytes() == original
    assert portability.restore_backup(source, destination) == destination
    _assert_restored(destination, blobs)


def test_restore_preserves_preflight_api_error(tmp_path, synthetic_state, monkeypatch):
    db, _ = synthetic_state
    source = _snapshot(db, tmp_path / 'archive')
    expected = insufficient_disk()

    def preflight(*_):
        raise expected

    monkeypatch.setattr(portability, 'check_disk', preflight)
    destination = tmp_path / 'restored'
    with pytest.raises(ApiError) as caught:
        portability.restore_backup(source, destination)
    assert caught.value is expected
    assert not destination.exists()
