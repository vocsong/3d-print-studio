"""Exercise scratch cleanup on disposable state without starting a service."""

import os
import sqlite3
import subprocess
import time
from contextlib import closing, contextmanager
from dataclasses import replace
from pathlib import Path
from tempfile import gettempdir
from uuid import uuid4

import pytest

from services.api.core import ApiError, AssetStore, Db, ProcessLock
from services.api.domain import cleanup_storage
from services.api.domain.cleanup_storage import cleanup_state, read_existing_state
from services.api.domain.portability import cleanup_plan
from services.api.state_gate import LEGACY_WORKER_LOCKS, STATE_LOCK

LOCKS = (STATE_LOCK, *LEGACY_WORKER_LOCKS)

OLD = 1_700_000_000
DAY = 24 * 60 * 60


@pytest.fixture
def db(tmp_path):
    db = Db(tmp_path / 'state')
    with db.tx() as conn:
        conn.execute("INSERT INTO workspaces VALUES ('local','Fixture','fixture')")
    return db


def _age(*paths):
    for path in paths:
        os.utime(path, (OLD, OLD))


def _scratch(parent, name):
    work = parent / name
    nested = work / 'nested'
    nested.mkdir(parents=True)
    payload = nested / 'payload'
    payload.write_bytes(b'old')
    _age(payload, nested, work)
    return work


def _insert_job(conn, job_id, state):
    conn.execute('INSERT INTO jobs (id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at) '
                 "VALUES (?,'local','import',?,'{}','fixture','fixture','fixture')", (job_id, state))


def _job(db, job_id, state):
    with db.tx() as conn:
        _insert_job(conn, job_id, state)


def _directory_link(link, target):
    if os.name == 'nt':
        made = subprocess.run(['cmd.exe', '/d', '/c', 'mklink', '/J', str(link), str(target)],
                              capture_output=True, text=True, timeout=10)
        assert made.returncode == 0, made.stderr or made.stdout
        assert link.is_junction() and not link.is_symlink()
    else:
        link.symlink_to(target, target_is_directory=True)


def test_cleanup_only_removes_stale_approved_scratch(db, monkeypatch):
    monkeypatch.setattr(time, 'time', lambda: OLD + DAY)
    jobs = db.root / 'jobs'
    completed = 'a' * 32
    _job(db, completed, 'completed')
    job = _scratch(jobs, completed + '-old')
    upload = _scratch(jobs, 'upload-old')
    fresh = [_scratch(jobs, 'upload-' + name) for name in ('recent', 'fresh-dir', 'fresh-file')]
    for path in (fresh[0], fresh[1] / 'nested', fresh[2] / 'nested' / 'payload'):
        os.utime(path, (OLD + 1, OLD + 1))
    nested = _scratch(jobs / '.external-old', 'upload-not-immediate')
    _age(nested.parent)
    top_file = jobs / 'upload-file'
    top_file.write_bytes(b'old')
    _age(top_file)
    snapshot = _scratch(db.root / 'backups', 'upload-snapshot')

    preview = {'scratch': [{'name': path.name, 'bytes': 3} for path in (job, upload)],
               'bytes': 6, 'removed': False, 'originals': 'retained'}
    assert cleanup_plan(db) == cleanup_state(db.root) == preview
    assert job.is_dir() and upload.is_dir()
    assert not any((db.root / name).exists() for name in LOCKS)
    assert cleanup_plan(db, remove=True) == {**preview, 'removed': True}
    assert not job.exists() and not upload.exists()
    assert all(path.exists() for path in (*fresh, nested, top_file, snapshot))
    with db.read() as conn:
        assert conn.execute('SELECT state FROM jobs WHERE id=?', (completed,)).fetchone()[0] == 'completed'


def test_cleanup_keeps_queued_and_running_jobs(db):
    kept = []
    for digit, state in (('a', 'queued'), ('b', 'running')):
        job_id = digit * 32
        _job(db, job_id, state)
        kept.append(_scratch(db.root / 'jobs', job_id + '-old'))
    for remove in (False, True):
        assert cleanup_plan(db, remove=remove)['scratch'] == []
    assert all((path / 'nested' / 'payload').read_bytes() == b'old' for path in kept)


def test_cleanup_preserves_hardlinked_asset(db, tmp_path):
    store = AssetStore(db)
    source = tmp_path / 'original.stl'
    source.write_bytes(b'original')
    asset = store.put('local', source, source.name)
    original = store.blob(asset['sha256'])
    scratch = _scratch(db.root / 'jobs', 'upload-hardlink')
    alias = scratch / 'alias'
    os.link(original, alias)
    _age(alias, scratch)
    assert alias.lstat().st_nlink == 2

    for remove in (False, True):
        assert cleanup_plan(db, remove=remove)['scratch'] == []
    assert alias.samefile(original) and original.read_bytes() == b'original'
    assert store.get('local', asset['id']) == asset


@pytest.mark.skipif(not hasattr(os, 'mkfifo'), reason='requires a POSIX FIFO')
def test_cleanup_skips_special_files(db):
    scratch = _scratch(db.root / 'jobs', 'upload-fifo')
    fifo = scratch / 'fifo'
    os.mkfifo(fifo)
    _age(fifo, scratch)
    for remove in (False, True):
        assert cleanup_plan(db, remove=remove)['scratch'] == []
    assert fifo.is_fifo()


@pytest.mark.parametrize('placement', ['root', 'candidate', 'descendant'])
def test_cleanup_never_traverses_directory_links(db, tmp_path, monkeypatch, placement):
    jobs = db.root / 'jobs'
    outside = _scratch(tmp_path / 'outside', 'upload-outside')
    if placement == 'root':
        jobs.rmdir()
        link = jobs
    elif placement == 'candidate':
        link = jobs / 'upload-link'
    else:
        link = _scratch(jobs, 'upload-parent') / 'link'
    _directory_link(link, outside.parent)

    # Age the link for selection without touching it or its target (Windows utime follows junctions).
    now = link.lstat().st_mtime + 2 * DAY
    monkeypatch.setattr(time, 'time', lambda: now)
    iterdir = Path.iterdir

    def no_link_traversal(path):
        assert path != link
        return iterdir(path)

    monkeypatch.setattr(Path, 'iterdir', no_link_traversal)
    for remove in (False, True):
        if placement == 'root':
            with pytest.raises(ApiError) as error:
                cleanup_plan(db, remove=remove)
            assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
        else:
            assert cleanup_plan(db, remove=remove)['scratch'] == []
    assert link.exists() and (outside / 'nested' / 'payload').read_bytes() == b'old'


@pytest.mark.parametrize('change', ['fresh-file', 'active-job'])
def test_apply_rechecks_selected_scratch(db, monkeypatch, change):
    job_id = 'd' * 32
    scratch = _scratch(db.root / 'jobs', job_id + '-old')
    payload = scratch / 'nested' / 'payload'
    lstat = Path.lstat
    changed = False

    def change_after_stat(path):
        nonlocal changed
        info = lstat(path)
        if path == payload and not changed:
            changed = True
            if change == 'fresh-file':
                os.utime(payload, None)
            else:
                _job(db, job_id, 'queued')
        return info

    monkeypatch.setattr(Path, 'lstat', change_after_stat)
    assert cleanup_plan(db, remove=True)['scratch'] == []
    assert changed and payload.read_bytes() == b'old'


def test_preview_skips_vanishing_candidate(db, monkeypatch):
    jobs = db.root / 'jobs'
    valid = _scratch(jobs, 'upload-valid')
    missing = _scratch(jobs, 'upload-vanishing') / 'nested' / 'payload'
    lstat = Path.lstat

    def vanish(path):
        if path == missing:
            raise FileNotFoundError(path)
        return lstat(path)

    monkeypatch.setattr(Path, 'lstat', vanish)
    assert cleanup_plan(db)['scratch'] == [{'name': valid.name, 'bytes': 3}]
    assert valid.is_dir() and not (db.root / 'heavy-worker.lock').exists()


@pytest.mark.parametrize('name', LOCKS)
def test_cleanup_requires_all_maintenance_locks_only_for_apply(db, name):
    scratch = _scratch(db.root / 'jobs', 'upload-old')
    entries = [{'name': scratch.name, 'bytes': 3}]
    lock = ProcessLock(db.root / name)
    assert lock.acquire()
    try:
        for plan, state in ((cleanup_state, db.root), (cleanup_plan, db)):
            assert plan(state)['scratch'] == entries
            with pytest.raises(ApiError) as error:
                plan(state, remove=True)
            assert error.value.code == 'CLEANUP_BUSY'
            assert scratch.is_dir()
    finally:
        lock.close()
    assert cleanup_state(db.root, remove=True)['scratch'] == entries
    assert not scratch.exists()


@pytest.mark.parametrize('alias_ancestor', [False, True], ids=['state-root', 'ancestor'])
def test_state_reader_refuses_junction_or_symlink_before_following_it(db, tmp_path, monkeypatch, alias_ancestor):
    scratch = _scratch(db.root / 'jobs', 'upload-old')
    alias = tmp_path.resolve() / 'alias-parent' / 'alias'
    alias.parent.mkdir()
    _directory_link(alias, db.root.parent if alias_ancestor else db.root)
    target = alias / db.root.name if alias_ancestor else alias
    lstat, resolve = Path.lstat, Path.resolve

    def checked_stat(path):
        assert alias not in path.parents, 'lstat followed the unchecked ancestor'
        return lstat(path)

    def checked_resolve(path, *args, **kwargs):
        assert not path.is_relative_to(alias), 'resolved a junction/symlink before refusing it'
        return resolve(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(Path, 'lstat', checked_stat)
        patch.setattr(Path, 'resolve', checked_resolve)
        for remove in (False, True):
            with pytest.raises(ApiError) as error:
                cleanup_state(target, remove=remove)
            assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
    assert scratch.is_dir() and not any((db.root / name).exists() for name in LOCKS)


@pytest.mark.skipif(os.name != 'nt', reason='Windows drive validation')
def test_state_reader_rejects_nonfixed_and_non_dos_paths_before_filesystem_access(tmp_path, monkeypatch):
    def unexpected_stat(*args, **kwargs):
        pytest.fail('an unapproved root reached the filesystem')

    monkeypatch.setattr(Path, 'lstat', unexpected_stat)
    tested = []

    def not_fixed(anchor):
        tested.append(anchor)
        return False

    monkeypatch.setattr(cleanup_storage, '_fixed_drive', not_fixed)
    # These strings must be refused lexically, without any contact with the share/device.
    for path in (Path(r'\\nowhere.invalid\share\state'), Path(r'\\?\C:\state'), Path(r'C:state'),
                 tmp_path / 'state:stream', tmp_path / 'state.'):
        with pytest.raises(ApiError) as error:
            cleanup_state(path)
        assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
    assert not tested
    with pytest.raises(ApiError) as error:
        cleanup_state(tmp_path / 'state')
    assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
    assert tested == [tmp_path.anchor]


@pytest.mark.skipif(os.name != 'nt', reason='Windows private ACL validation')
def test_state_reader_rejects_a_temp_root_with_broad_inherited_acl(db):
    assert cleanup_storage._windows_private(db.root)  # Db uses a private mkdir(0o700).
    root = Path(gettempdir()).resolve() / ('o02-inherited-' + uuid4().hex)
    root.mkdir()  # Use the unmodified ACL inherited from the system temp location.
    try:
        if cleanup_storage._windows_private(root):
            pytest.skip('the Windows temp directory already inherits a private ACL')
        with pytest.raises(ApiError) as error:
            read_existing_state(root)
        assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
        assert list(root.iterdir()) == []
    finally:
        root.rmdir()


def test_state_reader_never_creates_missing_or_invalid_state(tmp_path):
    root = tmp_path.resolve() / 'state'
    for remove in (False, True):
        with pytest.raises(ApiError) as error:
            cleanup_state(root, remove=remove)
        assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
        assert not root.exists()
    root.mkdir(mode=0o700)
    for contents in (None, b'not a SQLite database'):
        db_path = root / 'studio.sqlite3'
        if contents is not None:
            db_path.write_bytes(contents)
        for remove in (False, True):
            with pytest.raises(ApiError) as error:
                cleanup_state(root, remove=remove)
            assert error.value.code == 'CLEANUP_INVALID_STATE'
        if contents is None:
            assert list(root.iterdir()) == []
        else:
            assert list(root.iterdir()) == [db_path] and db_path.read_bytes() == contents


@pytest.mark.parametrize('suffix', ['', '-wal', '-shm', '-journal'], ids=['main', 'wal', 'shm', 'journal'])
@pytest.mark.parametrize('kind', ['hardlink', 'directory-link'])
def test_state_reader_checks_main_and_sqlite_sidecars_before_open(db, tmp_path, monkeypatch, suffix, kind):
    path = db.path.with_name(db.path.name + suffix)
    path.unlink(missing_ok=True)
    if kind == 'hardlink':
        other = tmp_path / 'other'
        other.write_bytes(b'unchanged')
        os.link(other, path)
    else:
        other = tmp_path / 'other-dir'
        other.mkdir()
        _directory_link(path, other)

    def forbidden_connect(*args, **kwargs):
        pytest.fail('SQLite opened an unapproved database or sidecar')

    monkeypatch.setattr(sqlite3, 'connect', forbidden_connect)
    for remove in (False, True):
        with pytest.raises(ApiError) as error:
            cleanup_state(db.root, remove=remove)
        assert error.value.code == 'CLEANUP_INVALID_STATE'
    if kind == 'hardlink':
        assert path.samefile(other) and other.read_bytes() == b'unchanged'
    else:
        assert path.samefile(other) and list(other.iterdir()) == []
    assert not any((db.root / name).exists() for name in LOCKS)


@pytest.mark.parametrize('change', [
    'DELETE FROM schema_migrations WHERE name=(SELECT MAX(name) FROM schema_migrations)',
    "INSERT INTO schema_migrations VALUES ('999_future.sql','fake','fixture')",
    "UPDATE schema_migrations SET sha256='fake' WHERE name=(SELECT MAX(name) FROM schema_migrations)",
], ids=['older', 'newer', 'wrong-hash'])
def test_state_reader_requires_exact_current_migrations_without_migrating(db, change):
    scratch = _scratch(db.root / 'jobs', 'upload-old')
    with closing(sqlite3.connect(db.path)) as conn:
        conn.execute('PRAGMA journal_mode=DELETE')
        conn.execute(change)
        conn.commit()
    before = db.path.read_bytes()
    for remove in (False, True):
        with pytest.raises(ApiError) as error:
            cleanup_state(db.root, remove=remove)
        assert error.value.code == 'CLEANUP_INVALID_STATE'
    assert db.path.read_bytes() == before and scratch.is_dir()
    assert not any((db.root / name).exists() for name in LOCKS)


def test_state_reader_and_apply_see_uncheckpointed_jobs_without_migrating(db, monkeypatch):
    jobs = db.root / 'jobs'
    job_id = 'c' * 32
    active = _scratch(jobs, job_id + '-old')
    scratch = _scratch(jobs, 'upload-old')
    with closing(sqlite3.connect(db.path)) as writer:
        writer.execute('PRAGMA wal_autocheckpoint=0')
        _insert_job(writer, job_id, 'queued')
        writer.commit()
        wal = db.path.with_name(db.path.name + '-wal')
        before = db.path.read_bytes(), wal.read_bytes()
        assert before[1]

        def unexpected_db(*args, **kwargs):
            pytest.fail('read-only cleanup must not initialize or migrate Db')

        monkeypatch.setattr(Db, '__init__', unexpected_db)
        monkeypatch.setattr(Db, 'migrate', unexpected_db)
        state = read_existing_state(db.root)
        assert (state.root, state.path) == (db.root, db.path)
        with state.read() as conn:
            assert conn.execute('SELECT id FROM jobs').fetchone()['id'] == job_id
            with pytest.raises(sqlite3.OperationalError, match='readonly'):
                conn.execute('DELETE FROM jobs')
        entries = [{'name': scratch.name, 'bytes': 3}]
        assert cleanup_state(db.root)['scratch'] == entries
        assert not any((db.root / name).exists() for name in LOCKS)
        assert cleanup_state(db.root, remove=True)['scratch'] == entries
        assert active.is_dir() and not scratch.exists()
        assert (db.path.read_bytes(), wal.read_bytes()) == before


def test_apply_checks_db_integrity_but_existing_state_reader_does_not(db):
    scratch = _scratch(db.root / 'jobs', 'upload-old')
    with closing(sqlite3.connect(db.path)) as conn:
        conn.execute('PRAGMA journal_mode=DELETE')
        conn.execute('CREATE TABLE integrity_fixture (id INTEGER)')
        conn.execute('INSERT INTO integrity_fixture VALUES (1)')
        conn.commit()
        page = conn.execute("SELECT rootpage FROM sqlite_schema WHERE name='integrity_fixture'").fetchone()[0]
        size = conn.execute('PRAGMA page_size').fetchone()[0]
    # Corrupt only a fixture table, leaving migration metadata and jobs readable.
    with db.path.open('r+b') as database:
        database.seek((page - 1) * size)
        database.write(b'\x00')
    assert read_existing_state(db.root).path == db.path
    assert cleanup_plan(db)['scratch'] == [{'name': scratch.name, 'bytes': 3}]
    for plan, state in ((cleanup_state, db.root), (cleanup_plan, db)):
        with pytest.raises(ApiError) as error:
            plan(state, remove=True)
        assert error.value.code == 'CLEANUP_INVALID_STATE'
        assert (scratch / 'nested' / 'payload').read_bytes() == b'old'


def test_apply_rechecks_state_migrations_after_acquiring_the_gate(db, monkeypatch):
    scratch = _scratch(db.root / 'jobs', 'upload-old')
    maintenance_locks = cleanup_storage.maintenance_locks

    @contextmanager
    def change_under_gate(root):
        with maintenance_locks(root):
            with db.tx() as conn:
                conn.execute('DELETE FROM schema_migrations')
            yield

    monkeypatch.setattr(cleanup_storage, 'maintenance_locks', change_under_gate)
    with pytest.raises(ApiError) as error:
        cleanup_state(db.root, remove=True)
    assert error.value.code == 'CLEANUP_INVALID_STATE' and scratch.is_dir()


def test_cleanup_skips_whole_tree_containing_nested_state_or_mount(db, monkeypatch):
    jobs = db.root / 'jobs'
    nested_state = _scratch(jobs, 'upload-nested-state')
    inner = Db(nested_state / 'nested' / 'state')
    _age(*nested_state.rglob('*'), nested_state)
    mounted_tree = _scratch(jobs, 'upload-mount')
    mount = mounted_tree / 'nested'
    valid = _scratch(jobs, 'upload-valid')
    scope, iterdir = cleanup_storage._scope, Path.iterdir

    def scope_with_same_volume_mount(*args, **kwargs):
        info = scope(*args, **kwargs)
        return replace(info, mounts=info.mounts | {mount})

    def checked_iterdir(path):
        assert path != mount, 'a mounted descendant was traversed'
        return iterdir(path)

    monkeypatch.setattr(cleanup_storage, '_scope', scope_with_same_volume_mount)
    monkeypatch.setattr(Path, 'iterdir', checked_iterdir)
    for remove in (False, True):
        assert cleanup_state(db.root, remove=remove)['scratch'] == [{'name': valid.name, 'bytes': 3}]
    assert inner.path.is_file() and (nested_state / 'nested' / 'payload').is_file()
    assert (mount / 'payload').is_file() and not valid.exists()


@pytest.mark.parametrize('change', ['stale-replacement', 'added-old-file'])
def test_apply_skips_changed_tree_before_removing_any_descendant(db, tmp_path, monkeypatch, change):
    scratch = _scratch(db.root / 'jobs', 'upload-mixed')
    payload = scratch / 'nested' / 'payload'
    other = scratch / 'other'
    other.write_bytes(b'keep')
    _age(other, scratch)
    valid = _scratch(db.root / 'jobs', 'upload-valid')
    inspect = cleanup_storage._inspect
    changed = False

    def inspect_then_change(scope, jobs, candidate, cutoff):
        nonlocal changed
        tree = inspect(scope, jobs, candidate, cutoff)
        if candidate == scratch and not changed:
            assert payload in tree and other in tree
            changed = True
            replacement = tmp_path / 'replacement'
            replacement.write_bytes(b'new')
            modified = payload if change == 'stale-replacement' else payload.with_name('added')
            replacement.replace(modified)
            _age(modified, payload.parent, scratch)
        return tree

    monkeypatch.setattr(cleanup_storage, '_inspect', inspect_then_change)
    assert cleanup_state(db.root, remove=True)['scratch'] == [{'name': valid.name, 'bytes': 3}]
    assert changed and other.read_bytes() == b'keep'
    assert payload.read_bytes() == (b'new' if change == 'stale-replacement' else b'old')
    assert not valid.exists()


def test_apply_revalidates_ancestors_without_traversing_a_new_junction(db, tmp_path, monkeypatch):
    scratch = _scratch(db.root / 'jobs', 'upload-changed')
    replaced = scratch / 'nested'
    outside = _scratch(tmp_path, 'outside')
    remove = cleanup_storage._remove
    lstat = Path.lstat
    changed = False

    def replace_then_remove(*args):
        nonlocal changed
        replaced.rename(tmp_path / 'original-nested')
        _directory_link(replaced, outside / 'nested')
        changed = True
        return remove(*args)

    def checked_stat(path):
        assert not changed or replaced not in path.parents, 'followed a junction inserted after inspection'
        return lstat(path)

    monkeypatch.setattr(cleanup_storage, '_remove', replace_then_remove)
    monkeypatch.setattr(Path, 'lstat', checked_stat)
    with pytest.raises(ApiError) as error:
        cleanup_state(db.root, remove=True)
    assert error.value.code == 'CLEANUP_INCOMPLETE'
    assert error.value.details == {'removedTrees': 0, 'removedFiles': 0, 'removedDirectories': 0, 'removedBytes': 0}
    assert changed and (outside / 'nested' / 'payload').read_bytes() == b'old'
    assert (tmp_path / 'original-nested' / 'payload').read_bytes() == b'old'


def test_apply_reports_partial_io_progress_and_stops(db, monkeypatch):
    jobs = db.root / 'jobs'
    complete = _scratch(jobs, 'upload-a-complete')
    blocked = _scratch(jobs, 'upload-b-blocked')
    later = _scratch(jobs, 'upload-c-later')
    extra = blocked / 'nested' / 'extra'
    extra.write_bytes(b'abc')
    _age(extra, extra.parent)
    unlink = Path.unlink
    deleted_in_blocked = []

    def fail_on_second_file(path, *args, **kwargs):
        if path.is_relative_to(blocked):
            if deleted_in_blocked:
                raise PermissionError(path)
            deleted_in_blocked.append(path)
        return unlink(path, *args, **kwargs)

    monkeypatch.setattr(Path, 'unlink', fail_on_second_file)
    with pytest.raises(ApiError) as error:
        cleanup_state(db.root, remove=True)
    assert error.value.code == 'CLEANUP_INCOMPLETE'
    assert error.value.details == {'removedTrees': 1, 'removedFiles': 2, 'removedDirectories': 2, 'removedBytes': 6}
    assert str(db.root) not in error.value.message
    assert not complete.exists() and blocked.is_dir() and later.is_dir()
    assert len(deleted_in_blocked) == 1 and not deleted_in_blocked[0].exists()
    assert len(list((blocked / 'nested').iterdir())) == 1
    for name in LOCKS:
        probe = ProcessLock(db.root / name)
        assert probe.acquire()
        probe.close()
