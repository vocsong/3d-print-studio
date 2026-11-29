"""Opt-in staging rehearsal with real bind mounts in a disposable Linux namespace."""

import os
import stat
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

import psutil
import pytest

from services.api.core import REPO, Db
from services.api.domain.interrupted_staging import inspect_staging

MOUNT_NS = Path('/proc/self/ns/mnt')


@contextmanager
def _bind(source, target, device):
    subprocess.run(['mount', '--no-mtab', '--bind', str(source), str(target)], check=True, timeout=10)
    try:
        assert target.samefile(source) and target.stat().st_dev == device
        yield
    finally:
        subprocess.run(['umount', '--no-mtab', str(target)], check=True, timeout=10)


def _file(path):
    info = path.lstat()
    return info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_size, info.st_mtime_ns, path.read_bytes()


def _exercise(scratch, parent_namespace):
    # Called only by the opt-in test via unshare. Refuse to mount in its parent namespace.
    assert str(MOUNT_NS.readlink()) != parent_namespace
    state = Db(scratch / 'staging state').root  # Linux mountinfo encodes the space as \040.
    assets = state / 'assets'
    mounted_shard, plain_shard = assets / '01', assets / '02'
    outside_shard, outside_file = scratch / 'outside-shard', scratch / 'outside-file'
    for path in (mounted_shard, plain_shard, outside_shard):
        path.mkdir(mode=0o700)
    covered = mounted_shard / '.incoming-cover001'
    mounted_file = plain_shard / '.incoming-bind0001'
    sibling = plain_shard / '.incoming-good0001'
    payloads = {covered: b'covered shard candidate', mounted_file: b'covered file candidate', sibling: b'ordinary',
                outside_shard / '.incoming-cover002': b'external shard candidate', outside_file: b'external file'}
    for path, data in payloads.items():
        path.write_bytes(data)
    before = {path: _file(path) for path in payloads}
    stale_mounts = psutil.disk_partitions(all=True)  # Before either bind, as with a stale mtab.

    def avoid_mounts(fn):
        def guarded(path, *args, **kwargs):
            assert not any(Path(path).is_relative_to(bind) for bind in (mounted_shard, mounted_file)), (
                'staging stat-ed, scanned, or opened a bind mount'
            )
            return fn(path, *args, **kwargs)
        return guarded

    device = assets.stat().st_dev
    with _bind(outside_shard, mounted_shard, device), _bind(outside_file, mounted_file, device):
        info = mounted_file.lstat()
        assert stat.S_ISREG(info.st_mode) and info.st_nlink == 1
        with (patch.object(psutil, 'disk_partitions', return_value=stale_mounts),
              patch.object(Path, 'lstat', avoid_mounts(Path.lstat)),
              patch.object(os, 'lstat', avoid_mounts(os.lstat)),
              patch.object(os, 'scandir', avoid_mounts(os.scandir)),
              patch.object(Path, 'open', avoid_mounts(Path.open)),
              patch.object(os, 'open', avoid_mounts(os.open))):
            mounted = inspect_staging(state)
        assert mounted == {
            'candidateCount': 1, 'candidateLogicalBytes': len(payloads[sibling]), 'entriesScanned': 4,
            'entryLimit': 25_000, 'limitReached': False, 'complete': False, 'deletionAvailable': False,
            'skipped': {'unsafeShards': 1, 'unsafeEntries': 1, 'linkedEntries': 0, 'changedOrUnreadable': 0},
        }

    # Both covered paths are ordinary candidates again and no fixture inode or bytes changed.
    assert inspect_staging(state) == {
        **mounted, 'candidateCount': 3, 'candidateLogicalBytes': sum(len(payloads[p]) for p in (covered, mounted_file, sibling)),
        'entriesScanned': 5, 'complete': True, 'skipped': dict.fromkeys(mounted['skipped'], 0),
    }
    assert {path: _file(path) for path in payloads} == before


@pytest.mark.skipif(sys.platform != 'linux' or os.getenv('STUDIO_TEST_LINUX_BIND_MOUNT') != '1',
                    reason='opt in on Linux with unprivileged user/mount namespaces')
def test_staging_skips_real_same_device_directory_and_file_bind_mounts(tmp_path):
    child = "import runpy, sys; from pathlib import Path; runpy.run_path(sys.argv[1])['_exercise'](Path(sys.argv[2]), sys.argv[3])"
    result = subprocess.run(
        ['unshare', '--user', '--map-root-user', '--mount', '--propagation', 'private', '--',
         sys.executable, '-E', '-B', '-c', child, str(Path(__file__).resolve()), str(tmp_path), str(MOUNT_NS.readlink())],
        cwd=REPO, capture_output=True, text=True, timeout=40,
    )
    assert result.returncode == 0, result.stderr
