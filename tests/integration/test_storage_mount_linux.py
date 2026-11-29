"""Opt-in cleanup rehearsal with a real bind mount in a disposable Linux namespace."""

import os
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from services.api.core import REPO, Db
from services.api.domain.cleanup_storage import cleanup_state

OLD = 1_700_000_000
MOUNT_NS = Path('/proc/self/ns/mnt')


def _exercise(scratch, parent_namespace):
    # Called only by the opt-in test via unshare. Refuse to mount in its parent namespace.
    assert str(MOUNT_NS.readlink()) != parent_namespace
    state = Db(scratch / 'state').root
    jobs = state / 'jobs'
    external = scratch / 'external'
    mounted_tree, valid = jobs / 'upload-mounted', jobs / 'upload-valid'
    bind = mounted_tree / 'bind'
    for folder, filename in ((external, 'retained'), (bind, 'covered'), (valid, 'scratch')):
        folder.mkdir(mode=0o700, parents=True)
        payload = folder / filename
        payload.write_bytes(b'data')
        for path in (payload, folder):
            os.utime(path, (OLD, OLD))
    os.utime(mounted_tree, (OLD, OLD))

    subprocess.run(['mount', '--bind', str(external), str(bind)], check=True, timeout=10)
    try:
        assert bind.samefile(external) and bind.stat().st_dev == jobs.stat().st_dev
        expected = [{'name': valid.name, 'bytes': 4}]
        iterdir = Path.iterdir

        def guarded_iterdir(path):
            assert not path.is_relative_to(bind), 'cleanup entered a real mounted descendant'
            return iterdir(path)

        with patch.object(Path, 'iterdir', guarded_iterdir):
            assert cleanup_state(state)['scratch'] == expected
            assert valid.is_dir()
            assert cleanup_state(state, remove=True)['scratch'] == expected
        assert not valid.exists()
        assert (bind / 'retained').read_bytes() == (external / 'retained').read_bytes() == b'data'
    finally:
        subprocess.run(['umount', str(bind)], check=True, timeout=10)

    # The same tree is eligible without the mount; stale times or its name didn't protect it.
    assert (bind / 'covered').read_bytes() == b'data'
    assert cleanup_state(state)['scratch'] == [{'name': mounted_tree.name, 'bytes': 4}]


@pytest.mark.skipif(sys.platform != 'linux' or os.getenv('STUDIO_TEST_LINUX_BIND_MOUNT') != '1',
                    reason='opt in on Linux with unprivileged user/mount namespaces')
def test_cleanup_skips_real_same_device_bind_mount(tmp_path):
    child = "import runpy, sys; from pathlib import Path; runpy.run_path(sys.argv[1])['_exercise'](Path(sys.argv[2]), sys.argv[3])"
    result = subprocess.run(
        ['unshare', '--user', '--map-root-user', '--mount', '--propagation', 'private', '--',
         sys.executable, '-B', '-c', child, str(Path(__file__).resolve()), str(tmp_path), str(MOUNT_NS.readlink())],
        cwd=REPO, capture_output=True, text=True, timeout=40,
    )
    assert result.returncode == 0, result.stderr
