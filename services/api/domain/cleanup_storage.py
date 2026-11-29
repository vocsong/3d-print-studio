"""Offline maintenance of disposable job scratch, never of the asset store."""

from __future__ import annotations

import os
import re
import sqlite3
import stat
import sys
import time
from contextlib import ExitStack, closing, contextmanager
from dataclasses import dataclass
from pathlib import Path

import psutil

from services.api.core import REPO, ApiError, file_hash
from services.api.state_gate import is_linked, maintenance_locks

_DB_NAME = 'studio.sqlite3'
_SIDECARS = ('-wal', '-shm', '-journal')
_STATE_MARKERS = {_DB_NAME, *(_DB_NAME + suffix for suffix in _SIDECARS), 'restore-hold'}
_SCRATCH = re.compile(r'(?:([a-f0-9]{32})|upload)-[A-Za-z0-9_-]+')
_ACTIVE = "SELECT id FROM main.jobs WHERE state IN ('queued','running')"
_DAY = 24 * 60 * 60
# A conservative set for the supported POSIX hosts. Don't probe unknown/network mounts.
_LOCAL_FS = frozenset('apfs hfs ext2 ext3 ext4 xfs btrfs zfs f2fs tmpfs ramfs overlay vfat msdos exfat ntfs ntfs3'.split())
_MOUNTINFO = Path('/proc/self/mountinfo')
_MOUNTINFO_LIMIT = 4 * 1024 * 1024
_MOUNT_ESCAPES = {b'040': b' ', b'011': b'\t', b'012': b'\n', b'134': b'\\'}


def _unsafe_root():
    return ApiError('CLEANUP_UNSAFE_ROOT', 'Use an existing, private, plain local state and jobs directory.', 409)


def _invalid_state():
    return ApiError('CLEANUP_INVALID_STATE', 'The existing Studio database cannot be verified with this installation.', 409)


def _directory(info):
    return info.st_ino != 0 and not is_linked(info) and stat.S_ISDIR(info.st_mode)


def _regular(info):
    return info.st_ino != 0 and not is_linked(info) and stat.S_ISREG(info.st_mode) and info.st_nlink == 1


def _fixed_drive(anchor):
    import ctypes

    drive_type = ctypes.WinDLL('kernel32', winmode=0x0800).GetDriveTypeW
    drive_type.argtypes, drive_type.restype = [ctypes.c_wchar_p], ctypes.c_uint
    return drive_type(anchor) == 3  # DRIVE_FIXED


def _windows_private(path):
    return _windows_private_descriptor(path) is not None


def _windows_private_descriptor(path):
    # Return an exact owner/DACL readback only within the existing private
    # policy. Callers must not persist or report the descriptor.
    # Accept the private DACL used by Python 3.13's mkdir(0o700), and similarly
    # restricted owner/system/admin DACLs. Don't try to evaluate arbitrary ACLs.
    import ctypes as ct
    from ctypes import wintypes as win

    advapi = ct.WinDLL('advapi32', winmode=0x0800)
    free = ct.WinDLL('kernel32', winmode=0x0800).LocalFree
    free.argtypes, free.restype = [ct.c_void_p], ct.c_void_p
    get_security = advapi.GetNamedSecurityInfoW
    ptr = ct.POINTER(ct.c_void_p)
    get_security.argtypes = [win.LPCWSTR, win.DWORD, win.DWORD, ptr, ptr, ptr, ptr, ptr]
    get_security.restype = win.DWORD
    as_sddl = advapi.ConvertSecurityDescriptorToStringSecurityDescriptorW
    as_sddl.argtypes = [ct.c_void_p, win.DWORD, win.DWORD, ct.POINTER(win.LPWSTR), ct.POINTER(win.DWORD)]
    as_sddl.restype = win.BOOL
    owner_sid, descriptor, text = ct.c_void_p(), ct.c_void_p(), win.LPWSTR()
    flags = 0x5  # OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
    if get_security(str(path), 1, flags, ct.byref(owner_sid), None, None, None, ct.byref(descriptor)):
        return None
    try:
        if not as_sddl(descriptor, 1, flags, ct.byref(text), None):
            return None
        acl = re.fullmatch(r'O:([^:]+)D:[A-Z]*((?:\([^()]*\))+)', text.value or '')
        if not acl:
            return None
        owner, aces = acl.groups()
        if owner not in {'SY', 'BA'}:
            get_token = advapi.GetTokenInformation
            get_token.argtypes = [win.HANDLE, win.DWORD, ct.c_void_p, win.DWORD, ct.POINTER(win.DWORD)]
            get_token.restype = win.BOOL
            equal_sid = advapi.EqualSid
            equal_sid.argtypes, equal_sid.restype = [ct.c_void_p, ct.c_void_p], win.BOOL
            token, size = win.HANDLE(-4), win.DWORD()  # GetCurrentProcessToken(), TokenUser
            get_token(token, 1, None, 0, ct.byref(size))
            user = ct.create_string_buffer(size.value)
            if (not size.value or not get_token(token, 1, user, size.value, ct.byref(size))
                    or not equal_sid(owner_sid, ct.c_void_p.from_buffer(user))):
                return None
        allowed = {owner, 'SY', 'BA', 'OW'}
        for ace in re.findall(r'\(([^()]*)\)', aces):
            fields = ace.split(';')
            if len(fields) != 6 or not (fields[0] == 'D' or (fields[0] == 'A' and fields[-1] in allowed)):
                return None
        return text.value
    finally:
        if text:
            free(text)
        free(descriptor)


@dataclass(frozen=True)
class _Scope:
    root: Path
    ancestors: tuple[tuple[Path, os.stat_result], ...]
    mounts: frozenset[Path]

    def check(self):
        # Parent-first so a changed ancestor isn't traversed to check a child.
        try:
            for path, before in self.ancestors:
                now = path.lstat()
                if not _directory(now) or not os.path.samestat(before, now):
                    raise _unsafe_root()
        except OSError as exc:
            raise _unsafe_root() from exc

    def on_volume(self, path, info):
        return info.st_dev == self.ancestors[-1][1].st_dev and path not in self.mounts


def _private_directory(path, info):
    return _windows_private(path) if os.name == 'nt' else info.st_uid == os.geteuid() and not info.st_mode & 0o077


def _mount_types():
    if sys.platform != 'linux':
        return {Path(p.mountpoint): p.fstype for p in psutil.disk_partitions(all=True)}
    # psutil can use a stale regular /etc/mtab on Linux. Use the kernel's
    # current namespace, including same-device directory and file bind mounts.
    with _MOUNTINFO.open('rb') as source:
        data = source.read(_MOUNTINFO_LIMIT + 1)
    if len(data) > _MOUNTINFO_LIMIT or not data.endswith(b'\n'):
        raise _unsafe_root()
    result = {}
    for line in data.split(b'\n')[:-1]:
        left, separator, right = line.partition(b' - ')
        fields = left.split(b' ')
        if not separator or len(fields) < 6 or not fields[4].startswith(b'/') or not right:
            raise _unsafe_root()
        point = re.sub(rb'\\(040|011|012|134)', lambda m: _MOUNT_ESCAPES[m[1]], fields[4])
        path, fs = Path(os.fsdecode(point)), os.fsdecode(right.split(b' ', 1)[0])
        if path not in result or result[path] in _LOCAL_FS:
            result[path] = fs  # If records overlap, an unfamiliar type remains a refusal.
    return result


def _scope(path: Path, *, private=True):
    try:
        path = Path(path)
        if '..' in path.parts or (path.anchor and not path.is_absolute()):
            raise _unsafe_root()
        root = path.absolute()  # lexical only; never resolve an unchecked ancestor
        if root == root.parent:
            raise _unsafe_root()
        parents = tuple(reversed(root.parents)) + (root,)
        if os.name == 'nt':
            if (not re.fullmatch(r'[A-Za-z]:', root.drive) or any(os.path.isreserved(p) for p in root.parts[1:])
                    or not _fixed_drive(root.anchor)):
                raise _unsafe_root()
            mounts = {}
        else:
            if root.anchor != '/':
                raise _unsafe_root()
            mounts = _mount_types()
            if any(p in mounts and mounts[p] not in _LOCAL_FS for p in parents) or Path('/') not in mounts:
                raise _unsafe_root()
        ancestors = []
        for parent in parents:
            info = parent.lstat()
            if not _directory(info):
                raise _unsafe_root()
            ancestors.append((parent, info))
        # Catch path spellings such as DOS short aliases that lstat sees as directories.
        scope = _Scope(root, tuple(ancestors), frozenset(mounts))
        scope.check()
        if root.resolve(strict=True) != root:
            raise _unsafe_root()
        if private and not _private_directory(root, info):
            raise _unsafe_root()
        return scope
    except (OSError, ValueError) as exc:
        raise _unsafe_root() from exc


def _database_info(scope):
    try:
        database = None
        for suffix in ('', *_SIDECARS):
            path = scope.root / (_DB_NAME + suffix)
            try:
                info = path.lstat()
            except FileNotFoundError:
                if suffix:
                    continue
                raise
            if not _regular(info) or not scope.on_volume(path, info):
                raise _invalid_state()
            if not suffix:
                database = info
        return database
    except OSError as exc:
        raise _invalid_state() from exc


@dataclass(frozen=True)
class ExistingState:
    """Validated state location, not a Db that can create or migrate state."""

    root: Path
    path: Path
    _scope: _Scope
    _database: os.stat_result
    _backup_compatible: bool = False

    @contextmanager
    def read(self):
        """Open a consistent, named-row read-only snapshot without maintenance locks."""
        with _read(self, snapshot=True) as conn:
            conn.row_factory = sqlite3.Row
            yield conn


def _existing_state(path, *, private=True, backup_compatible=False):
    scope = _scope(path, private=private)
    return ExistingState(scope.root, scope.root / _DB_NAME, scope, _database_info(scope), backup_compatible)


@contextmanager
def _read(state, *, integrity=False, snapshot=False):
    with ExitStack() as opened:
        state._scope.check()
        if not os.path.samestat(state._database, _database_info(state._scope)):
            raise _invalid_state()
        try:
            # Don't use immutable=1: it can ignore committed but uncheckpointed WAL rows.
            # SQLite may still create/use its WAL coordination sidecars in mode=ro.
            conn = opened.enter_context(closing(sqlite3.connect(state.path.as_uri() + '?mode=ro', uri=True,
                                                                isolation_level=None)))
            conn.execute('PRAGMA trusted_schema=OFF')
            conn.execute('PRAGMA query_only=ON')
            conn.execute('PRAGMA temp_store=MEMORY')
            conn.execute('BEGIN')
            tables = {row[1] for row in conn.execute('PRAGMA main.table_list') if row[0] == 'main' and row[2] == 'table'}
            if not {'schema_migrations', 'jobs'} <= tables:
                raise _invalid_state()
            known = [(p.name, file_hash(p)) for p in sorted((REPO / 'migrations').glob('[0-9]*.sql'))]
            applied = conn.execute('SELECT name,sha256 FROM main.schema_migrations ORDER BY name').fetchall()
            expected = known[:len(applied)] if state._backup_compatible else known
            if not applied or applied != expected:
                raise _invalid_state()
            if integrity and conn.execute('PRAGMA main.integrity_check(1)').fetchone() != ('ok',):
                raise _invalid_state()
            if not snapshot:
                conn.execute('ROLLBACK')  # later job checks must see fresh committed state
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise _invalid_state() from exc
        yield conn


def read_existing_state(path: Path) -> ExistingState:
    """Validate an existing state without migrations, a maintenance lock, or an integrity scan."""
    state = _existing_state(path)
    with _read(state):
        return state


def read_backup_state(path: Path) -> ExistingState:
    """Allow backing up a verified older migration prefix without changing it."""
    state = _existing_state(path, backup_compatible=True)
    with _read(state):
        return state


class _TreeChanged(Exception):
    pass


def _fingerprint(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_size, info.st_mtime_ns, info.st_ctime_ns,
            getattr(info, 'st_file_attributes', 0))


def _jobs_dir(scope):
    scope.check()
    jobs = scope.root / 'jobs'
    try:
        info = jobs.lstat()
    except FileNotFoundError:
        return None
    if not _directory(info) or not scope.on_volume(jobs, info):
        raise _unsafe_root()
    return info


def _check_jobs(scope, expected):
    current = _jobs_dir(scope)
    if current is None or not os.path.samestat(expected, current):
        raise _unsafe_root()


def _check_member(scope, member, expected, *, unchanged):
    current = member.lstat()
    plain = _directory if stat.S_ISDIR(expected.st_mode) else _regular
    if (not plain(current) or not scope.on_volume(member, current) or not os.path.samestat(expected, current)
            or (unchanged and _fingerprint(current) != _fingerprint(expected))):
        raise _TreeChanged()


def _check_parents(scope, member, tree, touched=()):
    for parent in reversed(member.parents):
        if parent in tree:
            _check_member(scope, parent, tree[parent], unchanged=parent not in touched)


def _inspect(scope, jobs, candidate, cutoff):
    _check_jobs(scope, jobs)
    pending, tree = [candidate], {}
    try:
        while pending:
            member = pending.pop()
            if (member.name.casefold() in _STATE_MARKERS or member in scope.mounts
                    or (os.name == 'nt' and os.path.isreserved(member.name))):
                return None
            _check_parents(scope, member, tree)
            info = member.lstat()
            if info.st_mtime > cutoff or not scope.on_volume(member, info):
                return None
            if _directory(info):
                _check_member(scope, member, info, unchanged=True)
                pending.extend(sorted(member.iterdir(), reverse=True))
            elif member == candidate or not _regular(info):
                return None
            tree[member] = info
    except (FileNotFoundError, _TreeChanged):
        return None
    return tree


@dataclass
class _Progress:
    trees: int = 0
    files: int = 0
    directories: int = 0
    bytes: int = 0

    def incomplete(self):
        return ApiError('CLEANUP_INCOMPLETE', 'Scratch cleanup stopped before finishing. Preview again before retrying.',
                        409, details={'removedTrees': self.trees, 'removedFiles': self.files,
                                      'removedDirectories': self.directories, 'removedBytes': self.bytes})


def _remove(scope, jobs, tree, progress):
    # Reverse the inspection order: children first, rmdir only when empty.
    # This is a revalidation in a private directory, not an atomic path-locking primitive.
    touched = set()
    for member in reversed(tree):
        _check_jobs(scope, jobs)
        _check_parents(scope, member, tree, touched)
        info = tree[member]
        _check_member(scope, member, info, unchanged=member not in touched)
        if stat.S_ISDIR(info.st_mode):
            member.rmdir()
            progress.directories += 1
        else:
            member.unlink()
            progress.files += 1
            progress.bytes += info.st_size
        touched.add(member.parent)
    progress.trees += 1


def _plan(scope, conn, remove=False):
    cutoff = time.time() - _DAY
    entries, progress = [], _Progress()
    try:
        jobs = _jobs_dir(scope)
        items = sorted((scope.root / 'jobs').iterdir()) if jobs is not None else []
        active = {row[0] for row in conn.execute(_ACTIVE)}
        for item in items:
            match = _SCRATCH.fullmatch(item.name)
            if not match or (job_id := match[1]) in active:
                continue
            tree = _inspect(scope, jobs, item, cutoff)
            if tree is None:
                continue
            if remove:
                checked = _inspect(scope, jobs, item, cutoff)
                if (checked is None or tree.keys() != checked.keys()
                        or any(_fingerprint(info) != _fingerprint(checked[p]) for p, info in tree.items())):
                    continue
                if job_id and conn.execute(_ACTIVE + ' AND id=?', (job_id,)).fetchone():
                    continue
                _remove(scope, jobs, checked, progress)
            entries.append({'name': item.name, 'bytes': sum(info.st_size for info in tree.values() if stat.S_ISREG(info.st_mode))})
    except ApiError as exc:
        if progress.files or progress.directories:
            raise progress.incomplete() from exc
        raise
    except (OSError, sqlite3.Error, _TreeChanged) as exc:
        if remove:
            raise progress.incomplete() from exc
        if isinstance(exc, sqlite3.Error):
            raise _invalid_state() from exc
        raise
    return {'scratch': entries, 'bytes': sum(row['bytes'] for row in entries), 'removed': bool(remove), 'originals': 'retained'}


@contextmanager
def _offline_state(state):
    with maintenance_locks(state.root):
        state._scope.check()
        current = _existing_state(state.root)
        if not os.path.samestat(state._database, current._database):
            raise _invalid_state()
        yield current


def cleanup_state(path: Path, remove=False):
    """Preview an existing state, or clean stale scratch offline under all maintenance locks."""
    state = _existing_state(path)
    with _read(state) as conn:
        if not remove:
            return _plan(state._scope, conn)
    with _offline_state(state) as current, _read(current, integrity=True) as conn:
        return _plan(current._scope, conn, remove=True)


def cleanup_plan(db, remove=False):
    if remove:
        return cleanup_state(db.root, remove=True)
    # Preview the service's initialized state without taking maintenance locks.
    state = _existing_state(db.root, private=False)
    with _read(state) as conn:
        return _plan(state._scope, conn)
