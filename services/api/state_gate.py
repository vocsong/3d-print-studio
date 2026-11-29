"""Per-state ownership for the ASGI service and offline maintenance.

This is for a private, stable local state directory. Never remove the lock
files or use a PID, heartbeat, or SQLite lease as a substitute for ownership.
"""

from __future__ import annotations

import os
import stat
import threading
from contextlib import ExitStack, contextmanager
from pathlib import Path

from starlette.responses import JSONResponse

from .core import ApiError, Db, ProcessLock, new_id

STATE_LOCK = 'state-maintenance.lock'
LEGACY_WORKER_LOCKS = ('heavy-worker.lock', 'generation-worker.lock')
# If shutdown times out, the live worker may still own staged bytes. Keep the
# OS handle even when the app and its lifespan locals are garbage-collected.
_undrained_state_locks: list[ProcessLock] = []


def is_linked(info):
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def _unsafe_lock():
    return ApiError('STATE_UNSAFE_LOCK', 'Use a private state directory with ordinary lock files.', 409)


def _plain_lock_file(info):
    return not is_linked(info) and stat.S_ISREG(info.st_mode) and info.st_nlink == 1


def _acquire(root: Path, name: str, busy: ApiError) -> ProcessLock:
    root_info = root.lstat()
    if is_linked(root_info) or not stat.S_ISDIR(root_info.st_mode):
        raise _unsafe_lock()
    path = root / name
    try:
        before = path.lstat()
    except FileNotFoundError:
        before = None
    if before is not None and not _plain_lock_file(before):
        raise _unsafe_lock()
    lock = ProcessLock(path)
    try:
        if not lock.acquire():
            raise busy
        current = path.lstat()
        opened = os.fstat(lock.handle.fileno())
        if (not _plain_lock_file(current) or not _plain_lock_file(opened)
                or current.st_dev != root_info.st_dev or not os.path.samestat(current, opened)
                or before is not None and not os.path.samestat(before, current)
                or not os.path.samestat(root_info, root.lstat())):
            raise _unsafe_lock()
        return lock
    except BaseException:
        lock.close()
        raise


def acquire_service_lock(root: Path) -> ProcessLock:
    return _acquire(root, STATE_LOCK, ApiError('STATE_BUSY', 'This state directory is in use by Studio or offline maintenance.', 409))


@contextmanager
def local_state(path: Path, *, create=False):
    """Guard a short administration/setup operation using the service's canonical state root."""
    root = Path(path).resolve()
    if create:
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
    lock = acquire_service_lock(root)
    try:
        yield root
    finally:
        lock.close()


def initialize_db(path: Path):
    with local_state(path, create=True) as root:
        return Db(root)


@contextmanager
def maintenance_locks(root: Path):
    """Take the service gate first, then the two independent file-producing worker fences."""
    busy = ApiError('CLEANUP_BUSY', 'Stop Studio and its workers before offline maintenance. Scratch preview remains available.', 409)
    with ExitStack() as held:
        for name in (STATE_LOCK, *LEGACY_WORKER_LOCKS):
            lock = _acquire(root, name, busy)
            held.callback(lock.close)
        yield


def retain_until_exit(lock: ProcessLock):
    _undrained_state_locks.append(lock)


def not_ready():
    return ApiError('SERVICE_NOT_READY', 'The local Studio service is starting or stopping.', 503, retryable=True)


class RequestDrain:
    """Count admitted ASGI calls and actual sync file operations through shutdown."""

    def __init__(self):
        self._guard = threading.Lock()
        self._open = False
        self._active = 0
        self._interrupted = False

    def begin_admission(self):
        with self._guard:
            self._open = True

    def stop_admission(self):
        with self._guard:
            self._open = False

    def enter(self):
        with self._guard:
            if not self._open:
                return False
            self._active += 1
            return True

    def leave(self, *, interrupted=False):
        with self._guard:
            self._active -= 1
            # A cancelled ASGI task might have left a sync endpoint in its
            # thread pool. Do not treat cancelled admission as a clean drain.
            self._interrupted |= interrupted

    def drained(self):
        with self._guard:
            return self._active == 0 and not self._interrupted

    @contextmanager
    def storage_request(self):
        if not self.enter():
            raise not_ready()
        try:
            yield
        finally:
            self.leave()


class StateAdmissionMiddleware:
    """Fail closed without ASGI lifespan, before auth or any state access."""

    def __init__(self, app, *, drain: RequestDrain):
        self.app, self.drain = app, drain

    async def __call__(self, scope, receive, send):
        if scope['type'] != 'http':
            return await self.app(scope, receive, send)
        if not self.drain.enter():
            error = not_ready()
            correlation = new_id()
            response = JSONResponse(error.public_envelope(correlation), status_code=error.status,
                                    headers={'Cache-Control': 'no-store', 'X-Request-ID': correlation})
            return await response(scope, receive, send)
        interrupted = False
        try:
            return await self.app(scope, receive, send)
        except BaseException as exc:
            interrupted = not isinstance(exc, Exception)
            raise
        finally:
            self.drain.leave(interrupted=interrupted)
