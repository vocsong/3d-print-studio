"""SQLite, immutable storage, safe errors and process locks shared by application adapters."""

from __future__ import annotations

import errno
import hashlib
import json
import mimetypes
import os
import re
import shutil
import sqlite3
import tempfile
import uuid
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

from .error_guidance import present_error

REPO = Path(__file__).resolve().parents[2]
MAX_UPLOAD = 250 * 1024 * 1024
ASSET_ALLOWANCE = 1024 * 1024 * 1024
ASSET_STAGING_PREFIX = '.incoming-'
BATCH = 1024 * 1024


class ApiError(Exception):
    def __init__(self, code, message, status=400, details=None, retryable=False):
        super().__init__(message)
        self.code, self.message, self.status = code, message, status
        self.status_code = status
        self.details, self.retryable = details, retryable

    def envelope(self, correlation_id):
        return {
            'code': self.code, 'message': self.message, 'retryable': self.retryable,
            'details': self.details, 'correlationId': correlation_id,
        }

    def public_envelope(self, correlation_id):
        return present_error(self.envelope(correlation_id))


def utcnow() -> str:
    return datetime.now(timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def new_id() -> str:
    return uuid.uuid4().hex


def json_text(value) -> str:
    return json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False, allow_nan=False)


def digest(value) -> str:
    return hashlib.sha256(json_text(value).encode()).hexdigest()


def file_hash(path: Path) -> str:
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def is_disk_full(exc: BaseException) -> bool:
    if isinstance(exc, OSError):
        return exc.errno in (errno.ENOSPC, getattr(errno, 'EDQUOT', -1)) or getattr(exc, 'winerror', None) in (39, 112)
    return isinstance(exc, sqlite3.Error) and getattr(exc, 'sqlite_errorcode', None) == sqlite3.SQLITE_FULL


def insufficient_disk():
    return ApiError('INSUFFICIENT_DISK', 'Free disk space and retry.', 507, retryable=True)


def check_disk(root: Path, extra=0):
    if shutil.disk_usage(root).free < extra + 64 * 1024 * 1024:
        raise insufficient_disk()


class Db:
    def __init__(self, root: Path):
        self.root = Path(root).resolve()
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.path = self.root / 'studio.sqlite3'
        for name in ('assets', 'previews', 'jobs', 'profiles', 'backups', 'logs'):
            (self.root / name).mkdir(exist_ok=True, mode=0o700)
        self.migrate()

    def _connect(self):
        conn = sqlite3.connect(self.path, timeout=10, isolation_level=None)
        conn.row_factory = sqlite3.Row
        conn.execute('PRAGMA foreign_keys=ON')
        conn.execute('PRAGMA trusted_schema=OFF')
        conn.execute('PRAGMA synchronous=FULL')
        return conn

    @contextmanager
    def read(self):
        conn = self._connect()
        try:
            conn.execute('BEGIN')
            yield conn
        finally:
            conn.close()

    @contextmanager
    def tx(self):
        conn = self._connect()
        try:
            conn.execute('BEGIN IMMEDIATE')
            yield conn
            conn.commit()
        except BaseException:
            conn.rollback()
            raise
        finally:
            conn.close()

    def migrate(self):
        conn = self._connect()
        try:
            conn.execute('PRAGMA journal_mode=WAL')
        finally:
            conn.close()
        with self.tx() as conn:
            conn.execute('CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY, sha256 TEXT NOT NULL, applied_at TEXT NOT NULL)')
            applied = {row['name']: row['sha256'] for row in conn.execute('SELECT * FROM schema_migrations')}
            migrations = sorted((REPO / 'migrations').glob('[0-9]*.sql'))
            if set(applied) - {path.name for path in migrations}:
                raise RuntimeError('Database schema is newer than this installation; restore a compatible backup.')
            for file in migrations:
                sha = file_hash(file)
                if file.name in applied:
                    if applied[file.name] != sha:
                        raise RuntimeError(f'Applied migration changed: {file.name}')
                    continue
                lines = ''
                for line in file.read_text(encoding='utf-8').splitlines(keepends=True):
                    lines += line
                    if sqlite3.complete_statement(lines):
                        conn.execute(lines)
                        lines = ''
                if any(line.strip() and not line.lstrip().startswith('--') for line in lines.splitlines()):
                    raise RuntimeError(f'Incomplete SQL migration {file.name}')
                conn.execute('INSERT INTO schema_migrations VALUES (?, ?, ?)', (file.name, sha, utcnow()))

    def event(self, conn, workspace_id, entity_type, entity_id, type, correlation_id, payload):
        return conn.execute(
            'INSERT INTO events (workspace_id,entity_type,entity_id,type,correlation_id,payload,occurred_at) VALUES (?,?,?,?,?,?,?)',
            (workspace_id, entity_type, entity_id, type, correlation_id, json_text(payload), utcnow()),
        ).lastrowid


@dataclass(frozen=True)
class StagedAsset:
    sha256: str
    size: int
    filename: str
    mime: str
    kind: str
    provenance: str


class AssetStore:
    def __init__(self, db: Db):
        self.db = db
        self.root = db.root / 'assets'

    def blob(self, sha):
        if not re.fullmatch(r'[a-f0-9]{64}', sha):
            raise ApiError('ASSET_INTEGRITY', 'Invalid stored artifact fingerprint.', 409)
        return self.root / sha[:2] / sha[2:]

    def get(self, workspace_id, asset_id, conn=None):
        if conn is None:
            with self.db.read() as c:
                return self.get(workspace_id, asset_id, c)
        row = conn.execute('SELECT * FROM assets WHERE id=? AND workspace_id=?', (asset_id, workspace_id)).fetchone()
        if row is None:
            raise ApiError('ASSET_NOT_FOUND', 'This asset was not found in your library.', 404)
        return dict(row)

    def path(self, workspace_id, asset_id):
        asset = self.get(workspace_id, asset_id)
        result = self.blob(asset['sha256'])
        if not result.is_file() or result.is_symlink():
            raise ApiError('ASSET_UNAVAILABLE', 'The stored file is missing. Check storage or restore a backup.', 409)
        return result

    def stage(self, path, filename, mime=None, kind='original', provenance=None) -> StagedAsset:
        """Check and persist immutable bytes; no workspace-visible record yet."""
        path = Path(path)
        if not path.is_file() or path.is_symlink():
            raise ApiError('MISSING_ARTIFACT', 'No complete file was produced.', 409)
        # Do not derive a storage path or content type from user-supplied MIME or directories.
        filename = filename.replace('\\', '/').rsplit('/', 1)[-1]
        filename = ''.join(char for char in filename if ord(char) >= 32 and ord(char) != 127)[:160] or 'asset'
        size = path.stat().st_size
        if not 0 < size <= ASSET_ALLOWANCE:
            raise ApiError('ASSET_SIZE', 'The file is empty or exceeds the storage limit.', 413)
        mime = mime or mimetypes.guess_type(filename)[0] or 'application/octet-stream'
        fingerprint = file_hash(path)
        destination = self.blob(fingerprint)
        destination.parent.mkdir(exist_ok=True, mode=0o700)
        if not destination.exists():
            check_disk(self.root, size)
            fd, temp = tempfile.mkstemp(prefix=ASSET_STAGING_PREFIX, dir=destination.parent)
            try:
                with os.fdopen(fd, 'wb') as stream, path.open('rb') as source:
                    shutil.copyfileobj(source, stream, BATCH)
                    stream.flush()
                    os.fsync(stream.fileno())
                if file_hash(Path(temp)) != fingerprint:
                    raise ApiError('ASSET_CHANGED', 'The source changed while being copied. Import it again.', 409)
                try:
                    os.link(temp, destination)
                except FileExistsError:
                    pass  # Concurrent identical writers converge on the same immutable blob.
            finally:
                Path(temp).unlink(missing_ok=True)
        if destination.is_symlink() or destination.stat().st_size != size or file_hash(destination) != fingerprint:
            raise ApiError('ASSET_INTEGRITY', 'A stored file no longer matches its fingerprint. Restore a backup.', 409)
        return StagedAsset(fingerprint, size, filename, mime, kind, json_text(provenance or {}))

    def register(self, conn, workspace_id, asset: StagedAsset):
        """Publish metadata in the caller's transaction, without hashing or copying files under the write lock."""
        asset_id = new_id()
        conn.execute('INSERT INTO assets VALUES (?,?,?,?,?,?,?,?,?)',
                     (asset_id, workspace_id, asset.sha256, asset.size, asset.filename, asset.mime, asset.kind,
                      asset.provenance, utcnow()))
        return self.get(workspace_id, asset_id, conn)

    def put(self, workspace_id, path, filename, mime=None, kind='original', provenance=None):
        staged = self.stage(path, filename, mime, kind, provenance)
        with self.db.tx() as conn:
            return self.register(conn, workspace_id, staged)


class ProcessLock:
    """Exclusive process-lifetime lock; never unlink an OS lock's inode."""

    def __init__(self, path: Path):
        self.path = path
        self.handle = None

    def acquire(self):
        if self.handle is not None:
            return True
        handle = self.path.open('a+b')
        try:
            if os.name == 'nt':
                import msvcrt

                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            handle.close()
            return False
        self.handle = handle
        return True

    def close(self):
        if self.handle is not None:
            self.handle.close()
            self.handle = None
