"""Content-free logging at the production serve boundary, separate from replay."""

import json
import logging
import os
import re
import stat
import subprocess
import sys
import threading
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from logging.handlers import RotatingFileHandler

from .core import ApiError
from .state_gate import is_linked
from .version import VERSION

MAX_BYTES = 1 << 20
BACKUP_COUNT = 2
_EXPIRY_STAGE = '.runtime-expiry-v1'
_ID = re.compile(r'[0-9a-f]{32}')
# Dotted server IDs were impossible in the old caller-controlled header format.
_CORRELATION = re.compile(r'r\.[0-9a-f]{32}')
_LIFECYCLE = frozenset({'service_starting', 'service_admitting', 'service_stopped', 'startup_failed',
                        'shutdown_unverified', 'runtime_log_unsafe', 'runtime_log_unavailable', 'runtime_log_expiry_incomplete'})
_COMPONENTS = {
    'studio.api': 'api', 'studio.jobs': 'jobs', 'studio.events': 'event_retention', 'studio.runtime': 'service',
    'services.api.domain.printer': 'printer', 'services.api.adapters.ai.generation': 'generation',
}


class RuntimeFormatter(logging.Formatter):
    """Build a fresh record. Never format free text, even from the framework."""

    def format(self, record):
        level = ('critical' if record.levelno >= logging.CRITICAL else 'error' if record.levelno >= logging.ERROR
                 else 'warning' if record.levelno >= logging.WARNING else 'info')
        component = _COMPONENTS.get(record.name, 'server' if record.name.startswith('uvicorn') else 'dependency')
        out = {'schemaVersion': 1, 'occurredAt': datetime.fromtimestamp(record.created, timezone.utc).isoformat(timespec='milliseconds'),
               'level': level, 'component': component,
               'code': 'component_fault' if record.name in _COMPONENTS else 'framework_fault'}
        message = record.msg if type(record.msg) is str else None
        if record.name == 'studio.runtime' and message in _LIFECYCLE:
            out.update(code=message, version=VERSION)
        elif record.name == 'uvicorn.error' and message == 'Application startup failed. Exiting.':
            out.update(code='server_startup_failed', version=VERSION)
        elif record.name == 'studio.api' and message == 'request_failed correlation=%s category=%s':
            out['code'] = 'request_failed'
            self._ids(out, record.args, ('correlationId',), 2)
        elif record.name == 'studio.jobs' and message == 'job_failed id=%s correlation=%s category=%s':
            out['code'] = 'job_failed'
            self._ids(out, record.args, ('entityId', 'correlationId'), 3)
        return json.dumps(out, ensure_ascii=True, separators=(',', ':'))

    @staticmethod
    def _ids(out, args, fields, length):
        if type(args) is tuple and len(args) == length:
            for field, value in zip(fields, args):
                pattern = _CORRELATION if field == 'correlationId' else _ID
                if type(value) is str and pattern.fullmatch(value):
                    out[field] = value


class _ProjectedConsole(logging.StreamHandler):
    def handleError(self, record):
        # logging's default fallback prints the raw arguments and traceback.
        pass


def console_config():
    """Install before building the app; prevent Uvicorn from replacing it."""
    return {'version': 1, 'disable_existing_loggers': True,
            'formatters': {'projection': {'()': RuntimeFormatter}},
            'handlers': {'projection': {'()': _ProjectedConsole, 'formatter': 'projection', 'stream': 'ext://sys.stderr'},
                         'discard': {'class': 'logging.NullHandler'}},
            'loggers': {'studio': {'handlers': [], 'level': 'WARNING', 'propagate': True},
                        'studio.runtime': {'handlers': [], 'level': 'INFO', 'propagate': True},
                        'services.api': {'handlers': [], 'level': 'WARNING', 'propagate': True},
                        'uvicorn': {'handlers': [], 'level': 'WARNING', 'propagate': True},
                        'uvicorn.error': {'handlers': [], 'level': 'WARNING', 'propagate': True},
                        'uvicorn.access': {'handlers': ['discard'], 'propagate': False}},
            'root': {'level': 'WARNING', 'handlers': ['projection']}}


def _unsafe():
    return ApiError('RUNTIME_LOG_UNSAFE', 'Use an owner-only log directory and ordinary, unlinked runtime log files.', 409)


def _plain(info, kind):
    return (kind(info.st_mode) and not is_linked(info)
            and (os.name == 'nt' or info.st_uid == os.geteuid() and not info.st_mode & 0o077))


def _plain_file(info, device):
    return _plain(info, stat.S_ISREG) and info.st_nlink == 1 and info.st_dev == device


def _utc_now():
    return datetime.now(timezone.utc)


def _retained_records(raw, cutoff):
    # Never promote arbitrary JSON or legacy text into a rewritten log file.
    # A slot with unrecognized, oversized, or partial rows stays unchanged.
    keep = bytearray()
    core = {'schemaVersion', 'occurredAt', 'level', 'component', 'code'}
    for line in raw.splitlines(keepends=True):
        if not line.endswith(b'\n') or not 0 < len(line) <= 512:
            raise ValueError('Unrecognized runtime log record')
        row = json.loads(line)
        if (type(row) is not dict or not core <= row.keys() or type(row['schemaVersion']) is not int
                or row['schemaVersion'] != 1 or any(type(row[name]) is not str for name in core - {'schemaVersion'})
                or row['level'] not in ('info', 'warning', 'error', 'critical')):
            raise ValueError('Unrecognized runtime log record')
        code, component = row['code'], row['component']
        extra = row.keys() - core
        if (component == 'service' and code in _LIFECYCLE) or (component == 'server' and code == 'server_startup_failed'):
            version = row.get('version')
            valid = extra == {'version'} and type(version) is str and re.fullmatch(r'[0-9]{1,6}(\.[0-9]{1,6}){2}', version)
        elif (component, code) in (('api', 'request_failed'), ('jobs', 'job_failed')):
            fields = {'correlationId': _CORRELATION}
            if code == 'job_failed':
                fields['entityId'] = _ID
            valid = extra <= fields.keys() and all(type(row[key]) is str and fields[key].fullmatch(row[key]) for key in extra)
        else:
            valid = not extra and (code == 'component_fault' and component in _COMPONENTS.values()
                                   or code == 'framework_fault' and component in ('server', 'dependency'))
        if not valid or json.dumps(row, ensure_ascii=True, separators=(',', ':')).encode('ascii') + b'\n' != line:
            raise ValueError('Unrecognized runtime log record')
        when = datetime.fromisoformat(row['occurredAt'])
        if when.utcoffset() != timedelta(0) or when.isoformat(timespec='milliseconds') != row['occurredAt']:
            raise ValueError('Unrecognized runtime log timestamp')
        if when >= cutoff:
            keep.extend(line)
    return keep


def _plain_macos_acl(*paths):
    # Darwin ls -e marks extended ACLs and prints extra entry lines. Require
    # exactly plain entries. Escaped names can't inject extra output rows.
    try:
        result = subprocess.run(['/bin/ls', '-ldenb', *(os.fspath(path) for path in paths)],
                                env={'LC_ALL': 'C'}, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, timeout=2, check=True)
    except (OSError, subprocess.SubprocessError):
        return False
    rows = result.stdout.splitlines()
    return not result.stderr and len(rows) == len(paths) and all(re.match(rb'[d-][rwx-]{9} +[0-9]+ ', row) for row in rows)


def _expiry_private(*paths):
    # Compaction replaces an inode, unlike normal appends. Do not strip
    # unreviewed access controls or copy records via a less private file.
    if sys.platform == 'darwin':
        return _plain_macos_acl(*paths)
    if os.name == 'nt':
        from .domain.cleanup_storage import _fixed_drive, _windows_private

        return _fixed_drive(paths[0].anchor) and all(_windows_private(path) for path in paths)
    if sys.platform == 'linux':
        return all(not os.listxattr(path, follow_symlinks=False) for path in paths)
    return False


def _matching_replacement_acl(source, staged):
    if os.name != 'nt':
        return True  # Expiry already excludes extended ACLs on the POSIX paths.
    from .domain.cleanup_storage import _windows_private_descriptor

    original = _windows_private_descriptor(source)
    return original is not None and original == _windows_private_descriptor(staged)


def _same_file(before, after, device):
    # Windows can report different ctime values for the same handle and path
    # after a write/close. Recheck identity, type/link count, size and mtime.
    return (_plain_file(after, device) and os.path.samestat(before, after)
            and (before.st_size, before.st_mtime_ns) == (after.st_size, after.st_mtime_ns)
            and (os.name == 'nt' or before.st_ctime_ns == after.st_ctime_ns))


class _RuntimeLog(RotatingFileHandler):
    def __init__(self, root):
        self.directory = root / 'logs'
        self.path = self.directory / 'runtime.jsonl'
        self.staging = self.directory / _EXPIRY_STAGE
        self.dir_info = self.directory.lstat()
        if not _plain(self.dir_info, stat.S_ISDIR) or self.dir_info.st_dev != root.stat().st_dev:
            raise _unsafe()
        self._storage = threading.Lock()
        super().__init__(self.path, maxBytes=MAX_BYTES, backupCount=BACKUP_COUNT, encoding='utf-8', delay=True)
        # Keep the startup check, but don't pin an open append handle across a
        # sweep (Windows won't replace a file held open by that handle).
        self._open().close()

    def _check_directory(self):
        current = self.directory.lstat()
        if not _plain(current, stat.S_ISDIR) or not os.path.samestat(current, self.dir_info):
            raise _unsafe()

    def _series(self):
        yield self.path
        for slot in range(1, BACKUP_COUNT + 1):
            yield self.path.with_name(f'{self.path.name}.{slot}')

    def _check_series(self):
        self._check_directory()
        for item in self._series():
            try:
                info = item.lstat()
            except FileNotFoundError:
                continue
            if not _plain_file(info, self.dir_info.st_dev):
                raise _unsafe()

    def _open(self):
        self._check_series()
        if self._closed:
            raise _unsafe()
        flags = os.O_CREAT | os.O_WRONLY | os.O_APPEND | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_NONBLOCK', 0)
        fd = os.open(self.path, flags, 0o600)
        try:
            self._check_directory()
            current = self.path.lstat()
            opened = os.fstat(fd)
            if (self._closed or not _plain_file(current, self.dir_info.st_dev) or not _plain_file(opened, self.dir_info.st_dev)
                    or not os.path.samestat(opened, current)):
                raise _unsafe()
            return os.fdopen(fd, 'a', encoding='utf-8', newline='\n')
        except BaseException:
            os.close(fd)
            raise

    def doRollover(self):
        self._check_series()
        if self._closed:
            raise _unsafe()
        super().doRollover()

    def _clear_staging(self, expected=None):
        # One reserved, bounded crash leftover. Never glob or recurse.
        self._check_directory()
        try:
            identity = self.staging.lstat()
        except FileNotFoundError:
            return
        device = self.dir_info.st_dev
        if (not _plain(identity, stat.S_ISDIR) or identity.st_dev != device
                or expected is not None and not os.path.samestat(expected, identity)
                or not _expiry_private(self.directory, self.staging)):
            raise _unsafe()
        with os.scandir(self.staging) as entries:
            if any(entry.name != 'records' for entry in entries):
                raise _unsafe()
        staged = self.staging / 'records'
        try:
            before = staged.lstat()
        except FileNotFoundError:
            before = None
        if before is not None:
            if (not _plain_file(before, device) or before.st_size > self.maxBytes
                    or not _expiry_private(staged)):
                raise _unsafe()
            self._check_directory()
            if not os.path.samestat(identity, self.staging.lstat()) or not _same_file(before, staged.lstat(), device):
                raise _unsafe()
            staged.unlink()
        self._check_directory()
        if not os.path.samestat(identity, self.staging.lstat()):
            raise _unsafe()
        self.staging.rmdir()

    def _expire_slot(self, item, cutoff):
        self._check_directory()
        try:
            before = item.lstat()
        except FileNotFoundError:
            return
        device = self.dir_info.st_dev
        if not _plain_file(before, device) or before.st_size > self.maxBytes:
            raise _unsafe()
        flags = os.O_RDONLY | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_NONBLOCK', 0)
        with os.fdopen(os.open(item, flags), 'rb') as stream:
            self._check_directory()
            if not _same_file(before, os.fstat(stream.fileno()), device) or not _same_file(before, item.lstat(), device):
                raise _unsafe()
            raw = stream.read(self.maxBytes + 1)
            if len(raw) != before.st_size or not _same_file(before, os.fstat(stream.fileno()), device):
                raise _unsafe()
        kept = _retained_records(raw, cutoff)
        if len(kept) == len(raw):
            return
        if self._closed:
            return
        # Same-volume, owner-private staging. Python 3.13 creates the temp
        # directory with mode 0700 (a private DACL on Windows).
        self._check_directory()
        if not _same_file(before, item.lstat(), device) or not _expiry_private(self.directory, item):
            raise _unsafe()
        self.staging.mkdir(mode=0o700)
        identity = self.staging.lstat()
        if not _plain(identity, stat.S_ISDIR) or identity.st_dev != device or not _expiry_private(self.staging):
            raise _unsafe()
        staged = self.staging / 'records'
        try:
            mode = before.st_mode & 0o600 if os.name != 'nt' else 0o600
            with os.fdopen(os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, 'O_BINARY', 0), mode), 'wb') as stream:
                if (not _plain_file(os.fstat(stream.fileno()), device) or not _expiry_private(staged)
                        or not _matching_replacement_acl(item, staged)):
                    raise _unsafe()
                stream.write(kept)
                stream.flush()
                os.fsync(stream.fileno())
                written = os.fstat(stream.fileno())
            self._check_directory()
            closed = staged.lstat()  # Windows may finalize timestamps on close.
            if (not _plain_file(closed, device) or closed.st_size != len(kept) or not os.path.samestat(written, closed)
                    or not _expiry_private(self.directory, item, self.staging, staged) or not _matching_replacement_acl(item, staged)
                    or not os.path.samestat(self.staging.lstat(), identity) or not _same_file(closed, staged.lstat(), device)
                    or not _same_file(before, item.lstat(), device)):
                raise _unsafe()
            if not self._closed:
                os.replace(staged, item)
        finally:
            self._clear_staging(expected=identity)

    def expire(self, days):
        # Expiry does not take logging.Handler's mutex. A stalled filesystem
        # sweep can't block appends or detachment; managed file writes can be
        # dropped during this brief window, while console projection stays on.
        if self._closed or not self._storage.acquire(blocking=False):
            return
        try:
            incomplete = False
            cutoff = _utc_now() - timedelta(days=days)
            try:
                self._clear_staging()
                series = self._series()
            except (ApiError, OSError):
                incomplete, series = True, ()
            for item in series:
                if self._closed:
                    break
                try:
                    self._expire_slot(item, cutoff)
                except (ApiError, OSError, ValueError):
                    incomplete = True
            if incomplete and not self._closed:
                # The same handler skips this warning while holding storage;
                # only the fixed, content-free console record is emitted.
                logging.getLogger('studio.runtime').warning('runtime_log_expiry_incomplete')
        finally:
            self._storage.release()

    def handle(self, record):
        # Use the storage gate in emit, not Handler's mutex: logging.shutdown
        # takes that mutex even for detached handlers still held by a writer.
        filtered = self.filter(record)
        if filtered:
            self.emit(filtered if isinstance(filtered, logging.LogRecord) else record)
        return filtered

    def flush(self):
        """The active writer owns flush-on-close; never access its stream here."""

    def close(self):
        # Don't let logging.shutdown flush or close an in-flight writer's file.
        logging.Handler.close(self)

    def emit(self, record):
        if self._closed or not self._storage.acquire(blocking=False):
            return
        try:
            super().emit(record)
        finally:
            stream, self.stream = self.stream, None
            try:
                if stream is not None:
                    stream.close()
            except OSError:
                self.handleError(record)
            finally:
                self._storage.release()

    def abandon(self):
        # Detach on an unverified drain before emitting a final console warning.
        logging.getLogger().removeHandler(self)
        self.close()

    def handleError(self, record):
        # A full disk or failed rotation must never emit raw data or stop work.
        pass


@contextmanager
def managed_log(root, *, retention_days=30):
    """Attach and expire under the state gate. No legacy files are opened."""
    handler = _RuntimeLog(root)
    handler.setFormatter(RuntimeFormatter())
    logger = logging.getLogger()
    logger.addHandler(handler)
    try:
        handler.expire(retention_days)
        yield handler
    finally:
        logger.removeHandler(handler)
        if not handler._closed:  # A failed drain already detached without waiting.
            handler.close()
