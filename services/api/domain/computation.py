"""Supervise resource-bounded geometry and slicer subprocesses without app secrets."""

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import psutil

from services.api.core import ApiError, REPO, check_disk, insufficient_disk, json_text
from services.workers.runner import DISK_FULL_EXIT

MAX_RESULT = 32 * 1024 * 1024
ENV_NAMES = ('PATH', 'SYSTEMROOT', 'WINDIR', 'SystemDrive', 'COMSPEC', 'PATHEXT',
             'LANG', 'LC_ALL', 'LIBGL_ALWAYS_SOFTWARE', 'DISPLAY', 'XAUTHORITY')


def safe_output(out: Path, relative: str, limit=1024 * 1024 * 1024):
    if not isinstance(relative, str) or not relative or '\\' in relative or ':' in relative:
        raise ApiError('INVALID_OUTPUT', 'The worker returned an invalid output file.', 409)
    rel = Path(relative)
    file = out / rel
    if rel.is_absolute() or '..' in rel.parts or not file.resolve().is_relative_to(out.resolve()):
        raise ApiError('INVALID_OUTPUT', 'The worker returned an invalid output location.', 409)
    if file.is_symlink() or not file.is_file() or not 0 < file.stat().st_size <= limit:
        raise ApiError('INVALID_OUTPUT', 'The worker did not produce a complete, bounded file.', 409)
    return file


def _terminate(process, tracked):
    if os.name != 'nt':
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    try:
        tracked |= set(psutil.Process(process.pid).children(recursive=True))
    except psutil.Error:
        pass
    for child in tracked:
        try:
            child.kill()
        except psutil.Error:
            pass
    if process.poll() is None:
        process.kill()
    process.wait(timeout=5)


def compute(data, work: Path, checkpoint, timeout=200, max_memory=3 * 1024**3):
    check_disk(work)
    config = work / 'environment'
    out = work / 'out'
    config.mkdir(mode=0o700)
    out.mkdir(mode=0o700)
    inp = work / 'request.json'
    inp.write_text(json_text(data), encoding='utf-8')
    env = {key: os.environ[key] for key in ENV_NAMES if key in os.environ}
    env.update({key: str(config) for key in ('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'TMP', 'TEMP', 'TMPDIR')})
    env.update({'PYTHONPATH': str(REPO), 'PYTHONNOUSERSITE': '1', 'PYTHONUTF8': '1', 'OPENBLAS_NUM_THREADS': '2', 'OMP_NUM_THREADS': '2', 'MKL_NUM_THREADS': '2'})
    process = subprocess.Popen([sys.executable, '-m', 'services.workers.runner', str(inp), str(out)],
                               cwd=work, env=env, close_fds=True, start_new_session=os.name != 'nt',
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    tracked = set()
    end = time.monotonic() + timeout
    try:
        monitor = psutil.Process(process.pid)
        while process.poll() is None:
            checkpoint()
            if time.monotonic() > end:
                raise ApiError('WORKER_TIMEOUT', 'Computation exceeded its time limit. Try a smaller model or a simpler operation.', 408)
            try:
                children = monitor.children(recursive=True)
                tracked.update(children)
                total = monitor.memory_info().rss
                for child in children:
                    try:
                        total += child.memory_info().rss
                    except psutil.NoSuchProcess:
                        pass
                if total > max_memory:
                    raise ApiError('WORKER_MEMORY', 'The model exceeded the worker memory limit. Split or simplify it before retrying.', 413)
            except psutil.NoSuchProcess:
                pass
            time.sleep(0.2)
    finally:
        _terminate(process, tracked)
    checkpoint()
    if process.returncode == DISK_FULL_EXIT:
        raise insufficient_disk()
    if process.returncode:
        raise ApiError('WORKER_CRASH', 'The computation process exited before producing a result.', 422)
    result = json.loads(safe_output(out, 'result.json', MAX_RESULT).read_text(encoding='utf-8'))
    if not result['ok']:
        if result['code'] == 'INSUFFICIENT_DISK':
            raise insufficient_disk()
        raise ApiError(result['code'], result['message'], 422)
    return result['result'], out
