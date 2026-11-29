"""Local aggregate staging review never enters aliases or opens candidate bytes."""

import json
import os
import sqlite3
import subprocess
from pathlib import Path

import pytest

from services.api.cli import main
from services.api.core import ApiError, Db
from services.api.domain import interrupted_staging as staging
from services.api.state_gate import LEGACY_WORKER_LOCKS, STATE_LOCK


@pytest.fixture
def db(tmp_path):
    return Db(tmp_path / 'disposable-state')


def _shard(db, name='01'):
    path = db.root / 'assets' / name
    path.mkdir(mode=0o700)
    return path


def _directory_alias(path, target):
    if os.name == 'nt':
        result = subprocess.run(['cmd.exe', '/d', '/c', 'mklink', '/J', str(path), str(target)],
                                capture_output=True, text=True, timeout=10)
        assert result.returncode == 0, result.stderr
        assert path.is_junction()
    else:
        path.symlink_to(target, target_is_directory=True)


def test_counts_exact_staging_names_in_immediate_shards_by_metadata_only(db, capsys, monkeypatch):
    shard = _shard(db)
    candidates = {shard / '.incoming-0rr_nl8r': b'private synthetic partial', shard / '.incoming-empty_01': b''}
    ignored = {
        shard / ('f' * 62): b'rowless hash-shaped',
        shard / '.incoming-example.txt': b'suffix outside writer dialect',
        shard / '.incoming-abcdefgH': b'case lookalike',
        shard / '.incoming-abcdefghi': b'longer suffix',
        shard / '.incoming-abcde_g': b'shorter suffix',
        shard / 'subdirectory' / '.incoming-00000000': b'not an immediate child',
        db.root / 'assets' / '02notashard' / '.incoming-00000000': b'not a shard',
        db.root / 'assets' / '.incoming-top_0001': b'not inside a shard',
        db.root / 'jobs' / '.incoming-00000000': b'outside the asset store',
    }
    paths = candidates | ignored
    for path, data in paths.items():
        path.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
        path.write_bytes(data)
    size_and_mtime = {path: (path.stat().st_size, path.stat().st_mtime_ns) for path in paths}
    database = db.path.read_bytes()
    with monkeypatch.context() as patch:
        def guard(fn):
            def no_open(path, *args, **kwargs):
                assert not Path(path).is_relative_to(db.root / 'assets'), 'opened a stored asset'
                return fn(path, *args, **kwargs)
            return no_open

        patch.setattr(Path, 'open', guard(Path.open))
        patch.setattr(os, 'open', guard(os.open))
        assert main(['inspect-staging', '--state', str(db.root)]) == 0
    result = capsys.readouterr()
    assert not result.err
    assert json.loads(result.out) == {
        'candidateCount': 2, 'candidateLogicalBytes': len(candidates[shard / '.incoming-0rr_nl8r']),
        'entriesScanned': 11, 'entryLimit': 25_000, 'limitReached': False, 'complete': True,
        'deletionAvailable': False,
        'skipped': {'unsafeShards': 0, 'unsafeEntries': 0, 'linkedEntries': 0, 'changedOrUnreadable': 0},
    }
    assert all((path.stat().st_size, path.stat().st_mtime_ns) == before for path, before in size_and_mtime.items())
    assert all(path.read_bytes() == data for path, data in paths.items())
    assert db.path.read_bytes() == database


def test_case_variant_shard_must_resolve_to_the_same_canonical_directory(db):
    shard = _shard(db, 'AB')
    candidate = shard / '.incoming-case_001'
    candidate.write_bytes(b'case witness')
    lower = shard.with_name('ab')
    if lower.exists():
        assert lower.samefile(shard)
        count = 1
    else:
        other = _shard(db, 'ab')
        assert not other.samefile(shard)
        count = 0
    report = staging.inspect_staging(db.root)
    assert report['candidateCount'] == count and report['complete']
    assert report['candidateLogicalBytes'] == count * len(b'case witness')
    assert candidate.read_bytes() == b'case witness'


@pytest.mark.parametrize('placement', ['state', 'assets', 'shard', 'entry'])
def test_inspection_refuses_or_skips_real_directory_aliases(db, tmp_path, monkeypatch, placement):
    target = tmp_path / 'synthetic-other-directory'
    target.mkdir(mode=0o700)
    marker = target / '.incoming-trap_001'
    marker.write_bytes(b'outside-state fixture')
    root, assets = db.root, db.root / 'assets'
    if placement == 'state':
        link, source = tmp_path / 'state-alias', root
        root = link
    elif placement == 'assets':
        assets.rmdir()
        link, source = assets, target
    elif placement == 'shard':
        link, source = assets / '00', target
    else:
        link, source = _shard(db) / '.incoming-trap_002', target
    _directory_alias(link, source)
    real_scan, real_lstat = os.scandir, Path.lstat

    def scanned(path):
        assert not Path(path).is_relative_to(link), 'enumerated a junction or symlink'
        return real_scan(path)

    def looked_up(path):
        assert link not in path.parents, 'looked up a descendant of a junction or symlink'
        return real_lstat(path)

    with monkeypatch.context() as patch:
        patch.setattr(os, 'scandir', scanned)
        patch.setattr(Path, 'lstat', looked_up)
        if placement in ('state', 'assets'):
            with pytest.raises(ApiError) as error:
                staging.inspect_staging(root)
            assert error.value.code == 'CLEANUP_UNSAFE_ROOT'
        else:
            report = staging.inspect_staging(root)
            assert report['candidateCount'] == report['candidateLogicalBytes'] == 0
            assert not report['complete'] and not report['limitReached']
            assert report['skipped']['unsafeShards' if placement == 'shard' else 'unsafeEntries'] == 1
    assert link.exists() and marker.read_bytes() == b'outside-state fixture'


@pytest.mark.skipif(not hasattr(os, 'mkfifo'), reason='requires a POSIX FIFO')
def test_inspection_never_opens_special_file(db):
    candidate = _shard(db) / '.incoming-fifo_001'
    os.mkfifo(candidate, 0o600)
    report = staging.inspect_staging(db.root)
    assert report['candidateCount'] == report['candidateLogicalBytes'] == 0
    assert report['skipped']['unsafeEntries'] == 1 and not report['complete']
    assert candidate.is_fifo()


@pytest.mark.parametrize('mutation', ['unreadable', 'rewritten-file', 'rewritten-shard'])
def test_incomplete_inspection_never_counts_changed_or_unreadable_material(db, monkeypatch, mutation):
    shard = _shard(db)
    candidate = shard / '.incoming-raced001'
    candidate.write_bytes(b'old')
    real_lstat = Path.lstat
    seen = False

    def changing(path):
        nonlocal seen
        if path != candidate or seen:
            return real_lstat(path)
        seen = True
        if mutation == 'unreadable':
            raise PermissionError('sensitive fixture detail')
        before = real_lstat(path)
        if mutation == 'rewritten-file':
            path.write_bytes(b'new and different size')
        else:
            path.rename(shard / '.now-hidden')
        return before

    monkeypatch.setattr(Path, 'lstat', changing)
    report = staging.inspect_staging(db.root)
    assert seen
    assert report['candidateCount'] == report['candidateLogicalBytes'] == 0
    assert report['skipped']['changedOrUnreadable'] == 1
    assert not report['complete'] and not report['limitReached']


def test_count_budget_includes_unrelated_entries_and_never_grants_deletion(db, monkeypatch, capsys):
    shard = _shard(db)
    for n in range(6):
        (shard / f'irrelevant-{n}').touch()
    (shard / '.incoming-good0001').write_bytes(b'one candidate')
    real_scan = os.scandir
    visited = 0

    class Counted:
        def __init__(self, path):
            self.inner = real_scan(path)

        def __enter__(self):
            return self

        def __exit__(self, *args):
            self.inner.close()

        def __next__(self):
            nonlocal visited
            item = next(self.inner)
            visited += 1
            assert visited <= staging.MAX_SCAN_ENTRIES
            return item

    monkeypatch.setattr(staging, 'MAX_SCAN_ENTRIES', 4)
    with monkeypatch.context() as patch:
        patch.setattr(os, 'scandir', Counted)
        report = staging.inspect_staging(db.root)
    assert visited == report['entriesScanned'] == report['entryLimit'] == 4
    assert report['limitReached'] and not report['complete'] and not report['deletionAvailable']
    assert sum(report['skipped'].values()) == 0
    assert len(list(shard.iterdir())) == 7
    with pytest.raises(SystemExit) as invalid:
        main(['inspect-staging', '--state', str(db.root), '--apply'])
    assert invalid.value.code == 2 and not capsys.readouterr().out


@pytest.mark.parametrize('failure', ['missing', 'empty', 'schema', 'unsafe-lock', 'asset-list'])
def test_refusal_does_not_initialize_or_leak_local_paths(db, tmp_path, monkeypatch, capsys, failure):
    state = db.root
    expected = 'CLEANUP_INVALID_STATE'
    if failure in ('missing', 'empty'):
        state = tmp_path / 'private-missing-fixture'
        if failure == 'empty':
            state.mkdir(mode=0o700)
        else:
            expected = 'CLEANUP_UNSAFE_ROOT'
    elif failure == 'schema':
        with db.tx() as conn:
            conn.execute('DELETE FROM schema_migrations')
        database = db.path.read_bytes()
    elif failure == 'unsafe-lock':
        (state / STATE_LOCK).mkdir()
        expected = 'STATE_UNSAFE_LOCK'
    else:
        real_scan = os.scandir

        def denied(path):
            if Path(path) == db.root / 'assets':
                raise OSError('private failure marker', str(path))
            return real_scan(path)

        monkeypatch.setattr(os, 'scandir', denied)
        expected = 'STAGING_INSPECTION_UNAVAILABLE'
    assert main(['inspect-staging', '--state', str(state)]) == 1
    result = capsys.readouterr()
    assert not result.out and result.err.startswith(expected + ': ')
    assert 'private failure marker' not in result.err and str(state) not in result.err
    if failure == 'missing':
        assert not state.exists()
    elif failure == 'empty':
        assert list(state.iterdir()) == []
    elif failure == 'schema':
        assert db.path.read_bytes() == database
        with db.read() as conn:
            assert conn.execute('SELECT COUNT(*) FROM schema_migrations').fetchone()[0] == 0
    elif failure == 'unsafe-lock':
        assert not any((state / lock).exists() for lock in LEGACY_WORKER_LOCKS)


def test_state_from_env_does_not_parse_other_service_configuration(db, monkeypatch, capsys):
    monkeypatch.setenv('STUDIO_STATE', str(db.root))
    monkeypatch.setenv('STUDIO_ORIGIN', 'http://fixture:private-origin-canary＠localhost')
    assert main(['inspect-staging']) == 0
    result = capsys.readouterr()
    assert result.err == '' and json.loads(result.out)['complete']
    assert 'private-origin-canary' not in result.out and str(db.root) not in result.out


def test_inspection_reads_a_committed_wal_without_state_reinitialization(db, monkeypatch):
    # Keep a reader open to prevent checkpointing the initial schema marker change.
    with db.read() as reader:
        reader.execute('SELECT COUNT(*) FROM schema_migrations').fetchone()
        with db.tx() as writer:
            writer.execute('DELETE FROM schema_migrations')
        wal = db.path.with_name(db.path.name + '-wal')
        assert wal.stat().st_size > 0
        before = wal.read_bytes()
        connect = sqlite3.connect

        def read_only(path, *args, **kwargs):
            assert str(path).endswith('?mode=ro') and kwargs.get('uri') is True
            return connect(path, *args, **kwargs)

        monkeypatch.setattr(sqlite3, 'connect', read_only)
        # The real validator sees the committed change, not the main-file snapshot.
        with pytest.raises(ApiError) as error:
            staging.inspect_staging(db.root)
        assert error.value.code == 'CLEANUP_INVALID_STATE' and wal.read_bytes() == before
