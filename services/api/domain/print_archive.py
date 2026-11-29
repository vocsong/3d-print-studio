"""Owner-retained print files: opaque, download-only bytes, never slice artifacts."""

import sqlite3
import tempfile
from pathlib import Path

from services.api.contracts import PRINT_ARCHIVE_BYTES, PRINT_ARCHIVE_PAGE_SIZE, PrintArchiveFormat
from services.api.core import BATCH, ApiError, check_disk, insufficient_disk, is_disk_full

ARCHIVE_KIND = 'external_print_archive'
ARCHIVE_MIME = 'application/octet-stream'


def named_print_format(filename: str) -> PrintArchiveFormat | None:
    lower = filename.lower()
    if lower.endswith('.gcode.3mf'):
        return 'gcode.3mf'
    if lower.endswith('.gcode'):
        return 'gcode'
    return None


def require_editable_file(filename, kind=None):
    if kind == ARCHIVE_KIND or named_print_format(filename):
        raise ApiError('PRINT_ARCHIVE_REQUIRED', 'Keep sliced print files in History → Print file archive. Import an editable model to prepare a print.', 415)


def _filename(raw):
    base = (raw or '').replace('\\', '/').rsplit('/', 1)[-1]
    extension = named_print_format(base)
    if extension is None:
        raise ApiError('UNSUPPORTED_ARCHIVE_FORMAT', 'Choose a .gcode or .gcode.3mf print file to archive.', 415)
    suffix = '.' + extension
    # Remove path/control characters and keep the format suffix even for long names.
    stem = ''.join(c if c.isprintable() and c not in '<>:"|?*' else '_' for c in base[:-len(suffix)])
    stem = stem.strip(' .')[:160 - len(suffix)].rstrip(' .')
    return (stem or 'archived-print') + suffix


def _entry(row):
    return {'assetId': row['id'], 'filename': row['filename'], 'sha256': row['sha256'], 'bytes': row['size'],
            'kind': ARCHIVE_KIND, 'format': named_print_format(row['filename']), 'createdAt': row['created_at']}


def retain(db, assets, workspace, file, correlation):
    """Stage bytes before a short fenced registry transaction; don't inspect contents."""
    name = _filename(file.filename)
    limit_error = ApiError('PRINT_ARCHIVE_LIMIT', 'Choose a print file no larger than 64 MiB.', 413,
                           {'maxBytes': PRINT_ARCHIVE_BYTES})
    if file.size is not None and file.size > PRINT_ARCHIVE_BYTES:
        raise limit_error
    try:
        check_disk(db.root, file.size or 0)
        with tempfile.TemporaryDirectory(prefix='upload-', dir=db.root / 'jobs') as work:
            path, size = Path(work) / 'print-file', 0
            with path.open('wb') as out:
                while chunk := file.file.read(BATCH):
                    size += len(chunk)
                    if size > PRINT_ARCHIVE_BYTES:
                        raise limit_error
                    out.write(chunk)
            if not size:
                raise ApiError('EMPTY_PRINT_ARCHIVE', 'Choose a nonempty print file to archive.', 422)
            staged = assets.stage(path, name, ARCHIVE_MIME, ARCHIVE_KIND)
        with db.tx() as conn:
            row = assets.register(conn, workspace, staged)
            db.event(conn, workspace, 'print_archive', row['id'], 'print_archive.retained', correlation, {})
            return _entry(row)
    except (OSError, sqlite3.Error) as exc:
        if is_disk_full(exc):
            raise insufficient_disk() from None
        raise


def archived_page(db, workspace, before):
    """Metadata only. A cursor belongs to the same workspace and restricted kind."""
    with db.read() as conn:
        params = (workspace, ARCHIVE_KIND)
        fence = ''
        if before is not None:
            key = conn.execute('SELECT created_at,id FROM assets WHERE workspace_id=? AND kind=? AND id=?', (*params, before)).fetchone()
            if key is None:
                raise ApiError('PRINT_ARCHIVE_NOT_FOUND', 'That archive page was not found. Open the newest files.', 404)
            fence = ' AND (created_at,id)<(?,?)'
            params += tuple(key)
        rows = conn.execute('SELECT id,filename,sha256,size,created_at FROM assets WHERE workspace_id=? AND kind=?'
                            + fence + ' ORDER BY created_at DESC,id DESC LIMIT ?', (*params, PRINT_ARCHIVE_PAGE_SIZE + 1)).fetchall()
    items = [_entry(row) for row in rows[:PRINT_ARCHIVE_PAGE_SIZE]]
    return {'items': items, 'nextBefore': items[-1]['assetId'] if len(rows) > PRINT_ARCHIVE_PAGE_SIZE else None}
