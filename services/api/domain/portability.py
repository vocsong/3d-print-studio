"""Project portability and consistent, explicitly staged local backups."""

from __future__ import annotations

import hashlib
import json
import re
import shutil
import sqlite3
import tempfile
import zipfile
from contextlib import closing
from pathlib import Path

from services.api.core import (
    BATCH, Db, REPO, ApiError, AssetStore, check_disk, file_hash, insufficient_disk, is_disk_full, json_text, utcnow,
)
from .computation import compute, safe_output
from .source_attribution import export_provenance, source_view
from .studio import ROLE_MIME, verified_asset

FILE_SHA = re.compile(r'[a-f0-9]{64}\Z')
EXPORT_VERSION = 1
BACKUP_VERSION = 1
MAX_BACKUP_ENTRIES = 100_000
MAX_BACKUP_MANIFEST = 32 * 1024**2
MAX_BACKUP_EXPANDED = 24 * 1024**3


def references(value):
    if isinstance(value, dict):
        for key, item in value.items():
            if not isinstance(item, str) and not key.endswith('AssetIds'):
                yield from references(item)
            elif key.endswith('AssetId') and isinstance(item, str):
                yield item
            elif key.endswith('AssetIds') and isinstance(item, list):
                yield from (v for v in item if isinstance(v, str))
    elif isinstance(value, list):
        for item in value:
            yield from references(item)


def _write_json(archive, name, data):
    archive.writestr(name, json_text(data).encode('utf-8'))


def zip_file(archive, path, member, checkpoint):
    with path.open('rb') as source, archive.open(member, 'w', force_zip64=True) as writer:
        while chunk := source.read(BATCH):
            checkpoint()
            writer.write(chunk)


def save_result(studio, workspace, path, name, kind, lineage):
    row = studio.assets.put(workspace, path, name, ROLE_MIME.get(path.suffix.lower(), 'application/zip'), kind, lineage)
    return {'assetId': row['id'], 'filename': row['filename'], 'sha256': row['sha256'], 'bytes': row['size']}


def run_portability(studio, workspace, kind, payload, work, checkpoint, lineage):
    check_disk(work)
    if kind == 'backup':
        result = work / 'vocs-backup.zip'
        backup_snapshot(studio.db, result, work, checkpoint)
        return save_result(studio, workspace, result, result.name, 'backup', lineage)
    if kind == 'support':
        result = work / 'vocs-support.zip'
        with zipfile.ZipFile(result, 'w', zipfile.ZIP_DEFLATED) as archive:
            _write_json(archive, 'diagnostics.json', payload)
            _write_json(archive, 'manifest.json', {'schemaVersion': 1, 'included': ['diagnostics.json'], 'privacy': 'No credentials, images, originals, telemetry identifiers, URL or raw logs.'})
        return save_result(studio, workspace, result, result.name, 'support', lineage)
    fmt, pid, rev = payload['format'], payload['projectId'], payload['revision']
    scene = studio._snapshot(workspace, pid, rev)
    if fmt == '3mf':
        info, out = compute({'kind': '3mf', 'scene': scene, 'plate': payload['plate'], 'assets': studio._paths(workspace, scene)}, work, checkpoint)
        return save_result(studio, workspace, safe_output(out, info['artifact']), f'project-r{rev}.3mf', 'export', lineage)
    if fmt in ('stl', 'step', 'glb'):
        item = next((obj for obj in scene['objects'] if obj['objectId'] == payload['objectId']), None)
        if not item:
            raise ApiError('SELECT_EXPORT_OBJECT', 'Choose one object to export.', 422)
        if fmt == 'step':
            info, out = compute({'kind': 'step', 'scene': scene, 'objectId': item['objectId'], 'assets': studio._paths(workspace, scene)}, work, checkpoint)
            return save_result(studio, workspace, safe_output(out, info['artifact']), f'object-r{rev}.step', 'export', lineage)
        options = {'stl': ('meshAssetId',), 'glb': ('previewAssetId',)}
        key = next((item[name] for name in options[fmt] if item.get(name)), None)
        if key:
            meta, path = verified_asset(studio, workspace, key)
            if Path(meta['filename']).suffix.lower() == '.' + fmt:
                return save_result(studio, workspace, path, f'object-r{rev}.{fmt}', 'export', lineage)
        raise ApiError('EXPORT_FORMAT_UNAVAILABLE', 'This object has no saved geometry of the requested type. Export as project or 3MF.', 422)
    with studio.db.read() as conn:
        project = studio.get(workspace, pid, conn)
        user_meta = {k: project[k] for k in ('id', 'title', 'collection', 'tags', 'createdAt')}
        user_meta['source'] = source_view(project['source'])
        history = [{'number': r['number'], 'parent': r['parent'], 'createdAt': r['created_at'],
                    'scene': json.loads(r['scene']), 'operation': json.loads(r['operation'])}
                   for r in conn.execute('SELECT * FROM revisions WHERE project_id=? AND number<=? ORDER BY number', (pid, rev))]
    result = work / f'project-r{rev}.vocs.zip'
    manifest = {'format': 'vocs-project', 'schemaVersion': EXPORT_VERSION, 'project': user_meta, 'currentRevision': rev, 'revisions': history, 'assets': []}
    with zipfile.ZipFile(result, 'w', zipfile.ZIP_DEFLATED) as archive:
        emitted = set()
        for key in sorted(set(references(history))):
            asset, path = verified_asset(studio, workspace, key)
            stored = 'assets/' + asset['sha256']
            if stored not in emitted:
                zip_file(archive, path, stored, checkpoint)
                emitted.add(stored)
            manifest['assets'].append({'id': key, 'path': stored, 'filename': asset['filename'], 'mime': asset['mime'],
                                       'kind': asset['kind'], 'sha256': asset['sha256'], 'size': asset['size'],
                                       'provenance': export_provenance(asset)})
        _write_json(archive, 'manifest.json', manifest)
    return save_result(studio, workspace, result, result.name, 'export', lineage)


def _check_backup_limits(entries, manifest_size, expanded_size):
    if entries > MAX_BACKUP_ENTRIES:
        limit = 'ZIP entries'
    elif manifest_size > MAX_BACKUP_MANIFEST:
        limit = 'manifest bytes'
    elif expanded_size > MAX_BACKUP_EXPANDED:
        limit = 'expanded bytes'
    else:
        return
    raise ApiError('BACKUP_TOO_LARGE', f'Backup exceeds the restore limit for {limit}. '
                   'Keep the original state and use individual project exports for portability.', 413)


def _backup_asset_error():
    return ApiError('ASSET_INTEGRITY', 'A referenced asset is missing or corrupt. Backup was not promoted.', 409)


def _write_backup_member(archive, path, member, record, checkpoint):
    def changed():
        if member != 'studio.sqlite3':
            return _backup_asset_error()
        return ApiError('BACKUP_INTEGRITY', 'The database copy changed during backup. Backup was not promoted.', 409)

    # Verify the very chunks handed to ZIP, not an earlier read of the path.
    sha, remaining = hashlib.sha256(), record['size']
    try:
        source = path.open('rb')
    except (FileNotFoundError, IsADirectoryError):
        raise changed() from None
    with source, archive.open(member, 'w', force_zip64=True) as writer:
        while chunk := source.read(BATCH):
            checkpoint()
            remaining -= len(chunk)
            if remaining < 0:
                raise changed()  # Never write beyond the member's checked expanded size.
            writer.write(chunk)
            sha.update(chunk)
        if remaining or sha.hexdigest() != record['sha256']:
            raise changed()


def backup_snapshot(db, target: Path, work: Path, checkpoint=lambda: None):
    """SQLite backup API snapshots committed transactions; original blobs are immutable."""
    snapshot = work / 'backup.sqlite3'
    if snapshot.exists() or target.exists():
        raise ApiError('BACKUP_EXISTS', 'Choose a new backup destination.', 409)
    store = AssetStore(db)
    with closing(sqlite3.connect(snapshot)) as dst:
        with db.read() as src:
            src.backup(dst, pages=256, progress=lambda *_: checkpoint())
        dst.execute('PRAGMA journal_mode=DELETE')
        dst.execute('PRAGMA foreign_keys=ON')
        dst.execute('PRAGMA trusted_schema=OFF')
        dst.execute('PRAGMA secure_delete=ON')
        dst.execute('DELETE FROM sessions')
        dst.execute('DELETE FROM signin_limits')
        # Remove obsolete archive references without losing durable job history.
        dst.execute("UPDATE jobs SET result=NULL WHERE kind IN ('backup','support')")
        dst.execute("DELETE FROM assets WHERE kind IN ('support','backup')")
        dst.commit()
        dst.execute('VACUUM')
        payload_size = snapshot.stat().st_size
        _check_backup_limits(2, 0, payload_size)  # Reserve entries for SQLite and the manifest.
        if dst.execute('PRAGMA integrity_check(1)').fetchone()[0] != 'ok':
            raise ApiError('BACKUP_INTEGRITY', 'The database did not pass integrity checking.', 409)
        members = {'studio.sqlite3': {'sha256': file_hash(snapshot), 'size': payload_size}}
        manifest = {'format': 'vocs-backup', 'schemaVersion': BACKUP_VERSION, 'createdAt': utcnow(), 'members': members}
        manifest_size = len(json_text(manifest).encode('utf-8'))
        _check_backup_limits(2, manifest_size, payload_size + manifest_size)
        # The hash index lets SQLite stream one record per blob without loading all asset rows.
        for sha, smallest, largest in dst.execute('SELECT sha256, MIN(size), MAX(size) FROM assets GROUP BY sha256'):
            entries = len(members) + 2  # Existing members, this blob, and the manifest.
            if entries % 256 == 0:
                checkpoint()
            path = store.blob(sha)
            if not path.is_file() or path.is_symlink() or (size := path.stat().st_size) != smallest or size != largest:
                raise _backup_asset_error()
            entry = 'assets/' + sha
            record = {'sha256': sha, 'size': size}
            # Compact JSON: remove the pair's outer braces and add one comma to the members map.
            manifest_size += len(json_text({entry: record}).encode('utf-8')) - 1
            payload_size += size
            _check_backup_limits(entries, manifest_size, payload_size + manifest_size)
            members[entry] = record
    data = json_text(manifest).encode('utf-8')
    expanded_size = payload_size + len(data)
    _check_backup_limits(len(members) + 1, len(data), expanded_size)
    check_disk(target.parent, expanded_size)
    with zipfile.ZipFile(target, 'x', zipfile.ZIP_DEFLATED) as archive:
        for entry, record in members.items():
            path = snapshot if entry == 'studio.sqlite3' else store.blob(record['sha256'])
            _write_backup_member(archive, path, entry, record, checkpoint)
        archive.writestr('manifest.json', data)


def restore_backup(source: Path, destination: Path):
    """Restore an archive you trust into a NEW directory; never replace live files."""
    destination = destination.absolute()
    if destination.exists() or destination.is_symlink() or not destination.parent.is_dir():
        raise ApiError('RESTORE_DESTINATION', 'Restore to a new directory under an existing, private parent.', 409)
    try:
        # Scratch cleanup must not mask a restore error or fail after the state is published.
        with tempfile.TemporaryDirectory(prefix='.vocs-restore-', dir=destination.parent, ignore_cleanup_errors=True) as temp:
            stage = Path(temp) / 'state'
            stage.mkdir(mode=0o700)
            with zipfile.ZipFile(source, 'r') as archive:
                ordered = archive.infolist()
                if len(ordered) > MAX_BACKUP_ENTRIES:
                    raise ValueError('invalid backup archive')
                members = {i.filename: i for i in ordered}
                allowed = re.compile(r'(manifest\.json|studio\.sqlite3|assets/[a-f0-9]{64})\Z')
                expanded_size = sum(i.file_size for i in ordered)
                if (len(members) != len(ordered) or any(not allowed.fullmatch(k) for k in members)
                        or 'manifest.json' not in members or 'studio.sqlite3' not in members
                        or members['manifest.json'].file_size > MAX_BACKUP_MANIFEST
                        or expanded_size > MAX_BACKUP_EXPANDED):
                    raise ValueError('invalid backup archive')
                check_disk(stage, expanded_size)
                manifest = json.loads(archive.read('manifest.json'))
                if manifest['format'] != 'vocs-backup' or manifest['schemaVersion'] != BACKUP_VERSION or set(manifest['members']) != set(members) - {'manifest.json'}:
                    raise ValueError('invalid backup manifest')
                for member, record in manifest['members'].items():
                    sha = record['sha256']
                    if not FILE_SHA.fullmatch(sha) or record['size'] != members[member].file_size:
                        raise ValueError('invalid backup fingerprint')
                    if member == 'studio.sqlite3':
                        out = stage / member
                    elif member == 'assets/' + sha:
                        out = stage / 'assets' / sha[:2] / sha[2:]
                    else:
                        raise ValueError('invalid backup member path')
                    out.parent.mkdir(exist_ok=True, parents=True, mode=0o700)
                    with archive.open(member) as incoming, out.open('xb') as dst:
                        shutil.copyfileobj(incoming, dst, BATCH)
                    if file_hash(out) != sha:
                        raise ValueError('backup bytes do not match the manifest')
            with closing(sqlite3.connect((stage / 'studio.sqlite3').as_uri() + '?mode=ro&immutable=1', uri=True)) as check:
                check.execute('PRAGMA trusted_schema=OFF')
                known = {p.name: file_hash(p) for p in (REPO / 'migrations').glob('[0-9]*.sql')}
                applied = dict(check.execute('SELECT name,sha256 FROM schema_migrations'))
                actual_blobs = {a[0] for a in check.execute('SELECT DISTINCT sha256 FROM assets')}
                if not applied or any(known.get(k) != v for k, v in applied.items()) or check.execute('PRAGMA quick_check(1)').fetchone()[0] != 'ok' or actual_blobs != {m[7:] for m in manifest['members'] if m.startswith('assets/')}:
                    raise ValueError('backup is incompatible with this installation')
            (stage / 'restore-hold').write_text('Restore requires a fresh reconciliation. No old physical or paid commands may be dispatched.\n', encoding='utf-8')
            db = Db(stage)
            from services.api.adapters.ai.generation import freeze_restored_generations

            with db.tx() as conn:
                conn.execute('DELETE FROM sessions')
                conn.execute('DELETE FROM signin_limits')
                conn.execute("UPDATE jobs SET state='cancelled',cancel_requested=1,lease_owner=NULL,lease_until=NULL,updated_at=? WHERE state IN ('queued','running')", (utcnow(),))
                freeze_restored_generations(db, conn)
            # Reopening shuts SQLite connections before renaming on Windows.
            if destination.exists() or destination.is_symlink():
                raise ValueError('destination was created concurrently')
            stage.rename(destination)
    except (OSError, sqlite3.Error, KeyError, zipfile.BadZipFile, RuntimeError, TypeError, ValueError) as exc:
        if is_disk_full(exc):
            raise insufficient_disk() from exc
        raise ApiError('INVALID_BACKUP', 'This backup could not be verified or restored. The existing state was not changed.', 422) from exc
    return destination


def cleanup_plan(db, remove=False):
    """Keep the authenticated scratch preview entry point stable."""
    from .cleanup_storage import cleanup_plan as plan

    return plan(db, remove=remove)
