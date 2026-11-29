"""Authoritative projects, preview/apply revisions, imports, exports and local computations."""

from __future__ import annotations

import json
import re
from base64 import b64decode, urlsafe_b64encode
from pathlib import Path

from services.api.contracts import LIBRARY_CURSOR_LENGTH, LIBRARY_PAGE_SIZE, ORIGINALS_PAGE_SIZE, Scene
from services.api.core import ApiError, digest, file_hash, json_text, new_id, utcnow

from .computation import compute, safe_output
from .jobs import Jobs
from .print_archive import require_editable_file
from .source_attribution import object_json, original_attribution, source_view

LIBRARY_SCAN_LIMIT = 400
FORMATS = {'.stl', '.step', '.stp', '.3mf', '.glb', '.gltf'}
ROLE_MIME = {'.glb': 'model/gltf-binary', '.stl': 'model/stl', '.3mf': 'model/3mf', '.json': 'application/json', '.step': 'model/step'}


def import_limits():
    from services.workers.geometry._core import MAX_INPUT
    from services.workers.geometry._step import STEP_LIMIT

    return {ext: STEP_LIMIT if ext in ('.step', '.stp') else MAX_INPUT for ext in FORMATS}


def empty_scene():
    return {'schemaVersion': 1, 'objects': [], 'plates': [{'id': '1', 'objectIds': []}],
            'filaments': [{'id': 'filament-1', 'material': 'PLA', 'color': '#d8ddd9'}]}


def _title(value):
    return (value or '').strip()[:120].rstrip()


def _project(row):
    # Older optional-title imports could persist only spaces. Keep the stored
    # row intact without letting it invalidate a whole list or detail response.
    return {'id': row['id'], 'title': _title(row['title']) or 'Untitled project', 'currentRevision': row['current_revision'],
            'metaVersion': row['meta_version'], 'collection': row['collection'], 'tags': json.loads(row['tags']),
            'source': source_view(object_json(row['source']), include_remote_task=True) if row['source'] else None,
            'createdAt': row['created_at'], 'updatedAt': row['updated_at']}


def _matches_project(item, folded, collection, tag):
    if (collection and collection != item['collection']) or (tag and tag not in item['tags']):
        return False
    if not folded:
        return True
    fields = [item['title'], item['collection'] or '', *item['tags']]
    if item['source']:
        fields.extend(str(item['source'].get(k) or '') for k in ('canonicalUrl', 'creator', 'provider'))
    return folded in ' '.join(fields).casefold()


def _library_cursor(scope, timestamp, ident):
    return urlsafe_b64encode(json_text([1, scope, timestamp, ident]).encode()).decode('ascii').rstrip('=')


def _library_boundary(scope, cursor):
    # This is a read position, not an authorization grant or a cross-page DB snapshot.
    try:
        if not 1 <= len(cursor) <= LIBRARY_CURSOR_LENGTH or not re.fullmatch(r'[A-Za-z0-9_-]+', cursor):
            raise ValueError('Invalid encoding')
        values = json.loads(b64decode(cursor + '=' * (-len(cursor) % 4), altchars=b'-_', validate=True))
        if type(values) is not list or len(values) != 4:
            raise ValueError('Invalid cursor shape')
        version, bound, timestamp, ident = values
        if (type(version) is not int or version != 1 or bound != scope
                or not isinstance(timestamp, str) or not 1 <= len(timestamp) <= 64
                or not timestamp.isascii() or not timestamp.isprintable()
                or not isinstance(ident, str) or not re.fullmatch(r'[A-Za-z0-9_.:-]{1,96}', ident)
                or cursor != _library_cursor(scope, timestamp, ident)):
            raise ValueError('Invalid cursor binding')
        return timestamp, ident
    except (ValueError, RecursionError):
        raise ApiError('LIBRARY_CURSOR_INVALID', 'This Library continuation no longer matches the search. Return to the newest results.', 422) from None


def _missing(name):
    return ApiError(f'{name.upper()}_NOT_FOUND', f'This {name} was not found in your workspace.', 404)


def _expect(row, rev):
    current = row['current_revision']
    if rev != current:
        raise ApiError('STALE_PROJECT_REVISION', 'The project changed in another view. Reload before applying this change.', 409,
                       details={'expectedRevision': rev, 'currentRevision': current})


def dimension_fingerprint(scene):
    return digest(sorted((o['objectId'], o['geometryRevision'], o['dimensions']) for o in scene['objects']))


def dimensions_pending(scene):
    return bool(scene.get('generatedReviewRequired') and scene.get('dimensionReview') != dimension_fingerprint(scene))


def object_changes(before, after):
    lhs, rhs = ({o['objectId']: o for o in s['objects']} for s in (before, after))
    changes = []
    for key in sorted(lhs.keys() | rhs.keys()):
        if lhs.get(key) == rhs.get(key):
            continue
        if key not in rhs:
            changes.append({'objectId': key, 'change': 'deleted'})
            continue
        item = rhs[key]
        changes.append({'objectId': key, 'change': 'updated' if key in lhs else 'created',
                        'geometryRevision': item['geometryRevision'], 'transform': item['matrix'],
                        'parentObjectId': item.get('parentObjectId'), 'dimensions': item['dimensions'],
                        'previousDimensions': lhs[key]['dimensions'] if key in lhs else None})
    return changes


class Studio:
    def __init__(self, db, assets, slicers):
        self.db, self.assets, self.slicers = db, assets, slicers
        self.jobs = Jobs(db, self.run, self.finalize)

    def row(self, conn, workspace, project):
        row = conn.execute('SELECT * FROM projects WHERE id=? AND workspace_id=?', (project, workspace)).fetchone()
        if row is None:
            raise _missing('project')
        return row

    @staticmethod
    def revision(conn, project_row, rev=None):
        row = conn.execute('SELECT * FROM revisions WHERE project_id=? AND number=?',
                           (project_row['id'], rev if rev is not None else project_row['current_revision'])).fetchone()
        if row is None:
            raise _missing('revision')
        return row

    def get(self, workspace, project, conn=None):
        if conn is None:
            with self.db.read() as c:
                return self.get(workspace, project, c)
        row = self.row(conn, workspace, project)
        scene = json.loads(self.revision(conn, row)['scene'])
        return {**_project(row), 'scene': scene, 'dimensionReviewPending': dimensions_pending(scene)}

    def originals(self, workspace, project, revision=None, offset=0):
        with self.db.read() as conn:
            snapshot = self.revision(conn, self.row(conn, workspace, project), revision)
            refs = json.loads(snapshot['scene']).get('originalAssetIds')
            ids = list(dict.fromkeys(key for key in refs if isinstance(key, str) and key)) if isinstance(refs, list) else []
            page = ids[offset:offset + ORIGINALS_PAGE_SIZE]
            assets = {}
            if page:
                slots = ','.join('?' for _ in page)
                assets = {row['id']: row for row in conn.execute(
                    f'SELECT id,filename,sha256,size,kind,created_at,provenance FROM assets WHERE workspace_id=? AND id IN ({slots})',
                    (workspace, *page),
                )}
        # Offsets count distinct revision references; never replace a missing or foreign row with another asset.
        items = [{'assetId': row['id'], 'filename': row['filename'], 'sha256': row['sha256'], 'bytes': row['size'],
                  'kind': row['kind'], 'source': original_attribution(row)}
                 for key in page if (row := assets.get(key)) is not None]
        return {'projectId': project, 'revision': snapshot['number'], 'total': len(ids), 'offset': offset, 'items': items}

    def list(self, workspace, term=None, collection=None, tag=None):
        with self.db.read() as conn:
            records = [_project(row) for row in conn.execute('SELECT * FROM projects WHERE workspace_id=? ORDER BY updated_at DESC LIMIT 1000', (workspace,))]
        folded = (term or '').casefold()
        return [item for item in records if _matches_project(item, folded, collection, tag)]

    def library_page(self, workspace, term=None, collection=None, tag=None, cursor=None):
        folded = (term or '').casefold()
        scope = digest([workspace, folded, collection or '', tag or ''])
        boundary = _library_boundary(scope, cursor) if cursor is not None else ()
        seek = ' AND (updated_at, id) < (?, ?)' if boundary else ''
        scan = LIBRARY_SCAN_LIMIT if folded or collection or tag else LIBRARY_PAGE_SIZE
        with self.db.read() as conn:
            rows = conn.execute(f'''SELECT * FROM projects INDEXED BY projects_library_order
                WHERE workspace_id=?{seek} ORDER BY updated_at DESC, id DESC LIMIT ?''',
                (workspace, *boundary, scan + 1)).fetchall()
        items, examined = [], 0
        for examined, row in enumerate(rows[:scan], 1):
            project = _project(row)
            if _matches_project(project, folded, collection, tag):
                items.append(project)
                if len(items) == LIBRARY_PAGE_SIZE:
                    break
        # Use the last examined row, not the last match or the lookahead. A full
        # scan budget can leave an empty batch with a genuine continuation.
        next_cursor = None
        if examined < len(rows):
            last = rows[examined - 1]
            next_cursor = _library_cursor(scope, last['updated_at'], last['id'])
        return {'items': items, 'nextCursor': next_cursor}

    def create(self, conn, workspace, title, collection, tags, scene, operation, source, correlation):
        project, now = new_id(), utcnow()
        conn.execute('INSERT INTO projects VALUES (?,?,?,?,?,?,?,?,?,?)',
                     (project, workspace, _title(title) or 'Untitled project', 1, collection, json_text(sorted(set(tags))),
                      json_text(source) if source else None, 1, now, now))
        conn.execute('INSERT INTO revisions VALUES (?,?,?,?,?,?)', (project, 1, None, json_text(scene), json_text(operation), now))
        self.db.event(conn, workspace, 'project', project, 'project.created', correlation, {'revision': 1})
        return self.get(workspace, project, conn)

    def new(self, workspace, fields, correlation):
        with self.db.tx() as conn:
            return self.create(conn, workspace, fields.title, fields.collection, fields.tags, empty_scene(),
                               {'operation': 'create', 'source': 'user'}, None, correlation)

    def metadata(self, workspace, project, fields, correlation):
        with self.db.tx() as conn:
            row = self.row(conn, workspace, project)
            if row['meta_version'] != fields.expectedMetaVersion:
                raise ApiError('STALE_PROJECT_METADATA', 'Project details changed in another tab. Reload and retry.', 409)
            conn.execute('UPDATE projects SET title=?,collection=?,tags=?,meta_version=meta_version+1,updated_at=? WHERE id=?',
                         (fields.title, fields.collection, json_text(sorted(set(fields.tags))), utcnow(), project))
            self.db.event(conn, workspace, 'project', project, 'project.metadata_changed', correlation, {})
            return self.get(workspace, project, conn)

    def history(self, workspace, project):
        with self.db.read() as conn:
            self.row(conn, workspace, project)
            return [{'number': r['number'], 'parent': r['parent'], 'createdAt': r['created_at'], 'operation': json.loads(r['operation'])}
                    for r in conn.execute('SELECT number,parent,created_at,operation FROM revisions WHERE project_id=? ORDER BY number DESC LIMIT 500', (project,))]

    def append(self, conn, row, scene, operation, correlation):
        version, now = row['current_revision'] + 1, utcnow()
        conn.execute('INSERT INTO revisions VALUES (?,?,?,?,?,?)',
                     (row['id'], version, row['current_revision'], json_text(scene), json_text(operation), now))
        conn.execute('UPDATE projects SET current_revision=?,updated_at=? WHERE id=?', (version, now, row['id']))
        self.db.event(conn, row['workspace_id'], 'project', row['id'], 'project.revised', correlation, {'revision': version, 'source': operation['source']})
        return version

    def restore(self, workspace, project, data, correlation):
        with self.db.tx() as conn:
            row = self.row(conn, workspace, project)
            _expect(row, data.expectedRevision)
            restored = self.revision(conn, row, data.revision)
            self.append(conn, row, json.loads(restored['scene']), {'source': 'user', 'operation': 'restore', 'restoredRevision': data.revision}, correlation)
            return self.get(workspace, project, conn)

    def review_dimensions(self, workspace, project, data, correlation):
        with self.db.tx() as conn:
            row = self.row(conn, workspace, project)
            _expect(row, data.expectedRevision)
            scene = json.loads(self.revision(conn, row)['scene'])
            if dimensions_pending(scene):
                scene['dimensionReview'] = dimension_fingerprint(scene)
                self.append(conn, row, scene, {'source': 'user', 'operation': 'confirmGeneratedDimensions'}, correlation)
            return self.get(workspace, project, conn)

    def enqueue_import(self, workspace_id, asset_id, *, title=None, units='mm', source=None, correlation_id='internal', project_id=None):
        with self.db.tx() as conn:
            asset = self.assets.get(workspace_id, asset_id, conn)
            require_editable_file(asset['filename'], asset['kind'])
            limit = import_limits().get(Path(asset['filename']).suffix.lower())
            if limit is None:
                raise ApiError('UNSUPPORTED_FORMAT', 'Choose an editable STL, STEP, 3MF, or self-contained GLB/glTF file.', 415)
            if asset['size'] > limit:
                raise ApiError('IMPORT_FORMAT_LIMIT', 'This file exceeds its format limit. Split or simplify it before importing.', 413, {'maxBytes': limit})
            if source:
                source = {**source, 'acquiredAt': source.get('acquiredAt') or asset['created_at'], 'fileSha256': asset['sha256']}
            base = self.row(conn, workspace_id, project_id)['current_revision'] if project_id else None
            name = _title(title) or _title(Path(asset['filename']).stem) or 'Imported model'
            return self.jobs.enqueue(conn, workspace_id, 'import', {'assetId': asset_id, 'title': name, 'units': units,
                                  'source': source, 'projectId': project_id, 'expectedRevision': base}, correlation_id)

    def enqueue_edit(self, workspace, project, command, correlation):
        from services.workers.geometry import operations

        from . import solid_measurement

        if command.projectId != project:
            raise ApiError('PROJECT_MISMATCH', 'Select this project before previewing the operation.', 409)
        if command.operation not in {item.get('operation', item.get('name', item.get('id'))) for item in operations()}:
            raise ApiError('UNKNOWN_OPERATION', 'Choose a registered edit operation.', 422)
        if command.operation == 'mapTexturePalette' and command.source != 'user':
            raise ApiError('USER_EDIT_REQUIRED', 'Choose a texture palette in the Workspace to preview this edit.', 422)
        data, sha = command.model_dump(mode='json'), digest(command.model_dump(mode='json'))
        with self.db.tx() as conn:
            current = self.row(conn, workspace, project)
            saved = conn.execute('SELECT id,command_hash FROM edit_previews WHERE project_id=? AND command_id=?', (project, command.commandId)).fetchone()
            if saved:
                if saved['command_hash'] != sha:
                    raise ApiError('IDEMPOTENCY_CONFLICT', 'This command ID was already used for a different edit.', 409)
                if solid_measurement.planar_requested(data):
                    return self.jobs.describe(workspace, saved['id'], conn)
                from .jobs import job_payload

                return job_payload(self.jobs.get(workspace, saved['id'], conn))
            _expect(current, command.expectedRevision)
            before = json.loads(self.revision(conn, current)['scene'])
            objects = {o['objectId']: o for o in before['objects']}
            for selection in command.selections:
                obj = objects.get(selection.objectId)
                if obj is None or obj['geometryRevision'] != selection.geometryRevision:
                    raise ApiError('STALE_SELECTION', 'Reselect the object on its current geometry before editing.', 409)
            if solid_measurement.requested(data):
                binding = solid_measurement.binding(before, data)
                solid_measurement.require_inventory(conn, workspace, data, binding)
            job = self.jobs.enqueue(conn, workspace, 'edit', data, correlation)
            conn.execute('INSERT INTO edit_previews (id,workspace_id,project_id,base_revision,command_id,command_hash,command) VALUES (?,?,?,?,?,?,?)',
                         (job['id'], workspace, project, command.expectedRevision, command.commandId, sha, json_text(data)))
            return job

    def apply(self, workspace, project, data, correlation):
        with self.db.tx() as conn:
            row = self.row(conn, workspace, project)
            preview = conn.execute('SELECT * FROM edit_previews WHERE id=? AND project_id=? AND workspace_id=?', (data.previewId, project, workspace)).fetchone()
            if not preview:
                raise _missing('preview')
            if preview['applied_revision'] is not None:
                if data.expectedRevision != preview['base_revision']:
                    raise ApiError('PREVIEW_REVISION_MISMATCH', 'Preview approval was bound to a different revision.', 409)
                return self.get(workspace, project, conn)
            _expect(row, data.expectedRevision)
            if preview['base_revision'] != data.expectedRevision:
                raise ApiError('STALE_PROJECT_REVISION', 'This preview used an older revision. Preview again before applying.', 409,
                               {'expectedRevision': preview['base_revision'], 'currentRevision': row['current_revision']})
            if not preview['scene']:
                raise ApiError('PREVIEW_NOT_READY', 'Wait for a successful preview before applying.', 409)
            command = json.loads(preview['command'])
            if command['operation'] == 'measure':
                raise ApiError('MEASUREMENT_ONLY', 'Measurement reports do not modify the project.', 422)
            result = json.loads(preview['result'])
            summary = {'source': command['source'], 'operation': command['operation'], 'commandId': command['commandId'],
                       'parameters': command['parameters'], 'selections': command['selections'], 'previewId': data.previewId,
                       'changes': result['changes'], 'invalidated': result.get('invalidated', [])}
            new_rev = self.append(conn, row, json.loads(preview['scene']), summary, correlation)
            conn.execute('UPDATE edit_previews SET applied_revision=? WHERE id=?', (new_rev, data.previewId))
            return self.get(workspace, project, conn)

    def _slice_profile(self, data):
        from services.api.adapters.slicers import profiles

        return next((p for p in profiles(self.slicers) if (p['engine'], p['id']) == (data.engine, data.profileId)), None)

    def enqueue_slice(self, workspace, project, data, correlation):
        selected = self._slice_profile(data)
        with self.db.tx() as conn:
            return self._enqueue_bound_slice(conn, workspace, project, data, selected, correlation)

    def _enqueue_bound_slice(self, conn, workspace, project, data, selected, correlation, *, profile_snapshot=None):
        row = self.row(conn, workspace, project)
        _expect(row, data.expectedRevision)
        if selected is None:
            raise ApiError('PROFILE_UNAVAILABLE', 'Choose an installed, compatible P2S profile before slicing.', 409)
        if ((selected['variant'], selected['profileHash']) != (data.variant, data.profileHash)
                or profile_snapshot is not None and json_text(selected) != json_text(profile_snapshot)):
            raise ApiError('SLICE_PROFILE_CHANGED', 'The slicer build or effective profile changed. Review the current profile and slice again.', 409)
        scene = json.loads(self.revision(conn, row)['scene'])
        plate = next((p for p in scene['plates'] if p['id'] == data.plate), None)
        if not plate or not plate['objectIds']:
            raise ApiError('EMPTY_PLATE', 'Select a plate with printable objects.', 422)
        if dimensions_pending(scene):
            raise ApiError('GENERATED_DIMENSIONS_UNREVIEWED', 'Review and confirm the generated model’s current dimensions before slicing.', 409)
        from .slice_integration import validate_selection

        validate_selection(scene, data.plate, selected, data.options)
        return self.jobs.enqueue(conn, workspace, 'slice', {**data.model_dump(), 'projectId': project, 'profileSnapshot': selected}, correlation)

    def enqueue_export(self, workspace, data, correlation):
        with self.db.tx() as conn:
            row = self.row(conn, workspace, data.projectId)
            rev = self.revision(conn, row, data.revision)['number']
            return self.jobs.enqueue(conn, workspace, 'export', {**data.model_dump(), 'revision': rev}, correlation)

    def _snapshot(self, workspace, project, rev):
        with self.db.read() as conn:
            row = self.row(conn, workspace, project)
            return json.loads(self.revision(conn, row, rev)['scene'])

    def _paths(self, workspace, scene):
        keys = {key for obj in scene['objects'] for name, key in obj.items() if name in ('meshAssetId', 'solidAssetId', 'cadAssetId', 'payloadAssetId', 'previewAssetId', 'stepAssetId', 'textureAssetId') and key}
        return {key: str(self.assets.path(workspace, key)) for key in keys}

    def _commit_files(self, workspace, result, out, lineage):
        refs = {}
        for ref, relative in result.pop('_files', {}).items():
            path = safe_output(out, relative)
            refs[ref] = self.assets.put(workspace, path, Path(relative).name, ROLE_MIME.get(path.suffix.lower()),
                                        'derived', lineage)['id']

        def substitute(value):
            if isinstance(value, str):
                return refs.get(value, value)
            if isinstance(value, dict):
                return {key: substitute(val) for key, val in value.items()}
            if isinstance(value, list):
                return [substitute(item) for item in value]
            return value

        return substitute(result), list(refs.values())

    def run(self, job, work, checkpoint):
        payload = json.loads(job['payload'])
        workspace, kind, job_id = job['workspace_id'], job['kind'], job['id']
        lineage = {'jobId': job_id, 'producer': kind}
        if kind == 'import':
            asset, original = verified_asset(self, workspace, payload['assetId'])
            require_editable_file(asset['filename'], asset['kind'])
            result, out = compute({'kind': kind, 'filename': asset['filename'], 'input': str(original),
                                   'units': payload['units']}, work, checkpoint)
            scene, ids = self._commit_files(workspace, result, out, {**lineage, 'originalAssetId': asset['id']})
            scene['originalAssetIds'] = [asset['id']]
            if asset['kind'] == 'generated' or (payload['source'] or {}).get('requiresDimensionReview'):
                scene['generatedReviewRequired'] = True
            Scene.model_validate(scene)
            return {'scene': scene, 'ids': ids}
        if kind == 'printability':
            from .printability import run

            return run(self, workspace, payload, work, checkpoint)
        if kind in {'edit', 'slice'}:
            base = self._snapshot(workspace, payload['projectId'], payload['expectedRevision'])
            data = {'kind': kind, 'scene': base, 'assets': self._paths(workspace, base)}
            if kind == 'edit':
                from . import solid_measurement

                data['command'] = payload
                solid_binding = solid_measurement.binding(base, payload) if solid_measurement.requested(payload) else None
                inventory = None
                if solid_binding is not None:
                    with self.db.read() as conn:
                        inventory = solid_measurement.require_inventory(conn, workspace, payload, solid_binding)
                if payload['operation'] == 'mapTexturePalette' and len(payload['selections']) == 1:
                    selected = payload['selections'][0]['objectId']
                    texture_id = next((o.get('textureAssetId') for o in base['objects'] if o['objectId'] == selected), None)
                    if texture_id:
                        verified_asset(self, workspace, texture_id)
                limits = solid_measurement.compute_limits() if solid_binding is not None else {}
                result, out = compute(data, work, checkpoint, **limits)
                if solid_binding is not None:
                    solid_measurement.check_output(base, result, solid_binding, mode=payload['parameters']['mode'], inventory=inventory)
                scene, ids = self._commit_files(workspace, result, out, lineage)
                Scene.model_validate(scene)
                info = {'baseRevision': payload['expectedRevision'], 'changes': object_changes(base, scene),
                        'artifactIds': ids, 'invalidated': scene.get('_invalidated', scene.get('invalidated', [])),
                        'diagnostics': scene.get('_diagnostics', scene.get('diagnostics', [])),
                        'measurements': scene.get('measurements'), 'paletteReview': scene.get('paletteReview')}
                return {'scene': scene, 'info': info}
            return self._slice(base, payload, data, work, checkpoint, lineage)
        if kind in {'export', 'backup', 'support'}:
            from .portability import run_portability

            return run_portability(self, workspace, kind, payload, work, checkpoint, lineage)
        raise ApiError('UNKNOWN_JOB', 'This computation is not supported by this version.', 422)

    def _slice(self, base, payload, data, work, checkpoint, lineage):
        from .slice_integration import slice_pipeline

        return slice_pipeline(self, base, payload, data, work, checkpoint, lineage)

    def finalize(self, conn, row, output):
        workspace, kind, correlation = row['workspace_id'], row['kind'], row['correlation_id']
        data = json.loads(row['payload'])
        if kind == 'printability':
            from .printability import finalize

            return finalize(self, conn, workspace, data, output)
        if kind == 'import':
            if data['projectId']:
                project = self.row(conn, workspace, data['projectId'])
                current = json.loads(self.revision(conn, project)['scene'])
                if project['current_revision'] != data['expectedRevision']:
                    return {'conflict': True, 'code': 'STALE_PROJECT_REVISION', 'scene': output['scene'], 'assetId': data['assetId'], 'projectId': project['id']}
                scene = merge_import(current, output['scene'])
                self.append(conn, project, scene, {'source': 'user', 'operation': 'import', 'assetId': data['assetId']}, correlation)
                pid = project['id']
            else:
                project = self.create(conn, workspace, data['title'] or 'Imported model', None, [], output['scene'],
                                      {'source': 'user', 'operation': 'import', 'assetId': data['assetId']}, data['source'], correlation)
                pid = project['id']
            return {'projectId': pid, 'originalAssetId': data['assetId'], 'assetIds': output['ids']}
        if kind == 'edit':
            from . import solid_measurement

            conn.execute('UPDATE edit_previews SET scene=?,result=? WHERE id=?', (json_text(output['scene']), json_text(output['info']), row['id']))
            current = self.row(conn, workspace, data['projectId'])['current_revision']
            result = {**output['info'], 'previewId': row['id'], 'stale': current != data['expectedRevision']}
            if not solid_measurement.planar_requested(data):
                result['scene'] = output['scene']
            return result
        if kind == 'slice':
            # Both assets, the print-ready index and job completion share this fenced transaction.
            archive = self.assets.register(conn, workspace, output['archive'])
            toolpaths = self.assets.register(conn, workspace, output['toolpaths'])
            result = {**output['review'], 'id': row['id'], 'projectId': data['projectId'], 'revision': data['expectedRevision'],
                      'assetId': archive['id'], 'previewAssetId': toolpaths['id']}
            conn.execute('INSERT INTO slice_artifacts VALUES (?,?,?,?,?,?,?,?)',
                         (row['id'], workspace, data['projectId'], data['expectedRevision'], archive['id'], toolpaths['id'], json_text(result), utcnow()))
            return result
        return output


def additional_preservation_reports(scene):
    reports = scene.get('additionalPreservation')
    return reports if isinstance(reports, list) else []


def _source_preservation_report(scene):
    report = scene.get('preservation')
    if settings := scene.get('importedSettings'):
        # Already allowlisted by import. Keep the settings with their source,
        # not as the destination project's top-level editable 3MF metadata.
        if not isinstance(report, dict):
            report = {'features': report} if isinstance(report, list) else {}
        return {**report, 'importedSettings': settings}
    return report


def merge_import(scene, extra):
    # Imported geometry, materials and plates retain separate identities and provenance.
    # Reject ambiguous collisions instead of silently rewriting referenced topology.
    known_objects = {obj['objectId'] for obj in scene['objects']}
    originals = list(dict.fromkeys([*scene.get('originalAssetIds', []), *extra.get('originalAssetIds', [])]))
    prior_reports = additional_preservation_reports(scene)
    if known_objects:
        result = {**scene, 'originalAssetIds': originals}
        reports = [*prior_reports, _source_preservation_report(extra)]
    else:
        # The first import supplies the working scene, but a plate emptied by
        # edits may still have earlier sources to review and retain.
        result = {**extra, 'originalAssetIds': originals}
        reports = [_source_preservation_report(scene), *prior_reports]
    retained = [report for report in [*reports, *additional_preservation_reports(extra)] if report is not None]
    if retained:
        result['additionalPreservation'] = retained
    if not known_objects:
        return result
    if known_objects & {obj['objectId'] for obj in extra['objects']}:
        raise ApiError('IMPORT_IDENTITY_CONFLICT', 'Import this file as a separate project to preserve its identities.', 409)
    known_filaments = {f['id']: f for f in scene['filaments']}
    for other in extra['filaments']:
        if other['id'] in known_filaments and known_filaments[other['id']] != other:
            raise ApiError('IMPORT_MATERIAL_CONFLICT', 'Import this file as a separate project to preserve its material palette.', 409)
        known_filaments[other['id']] = other
    result['objects'] = scene['objects'] + extra['objects']
    existing_plates = {p['id'] for p in scene['plates']}
    new_plates = []
    for plate in extra['plates']:
        pid = plate['id'] if plate['id'] not in existing_plates else new_id()
        new_plates.append({**plate, 'id': pid})
        existing_plates.add(pid)
    result['plates'] = scene['plates'] + new_plates
    result['filaments'] = list(known_filaments.values())
    if extra.get('generatedReviewRequired'):
        result['generatedReviewRequired'] = True
        result.pop('dimensionReview', None)
    return result


def verified_asset(studio, workspace, asset_id):
    asset = studio.assets.get(workspace, asset_id)
    path = studio.assets.path(workspace, asset_id)
    if path.stat().st_size != asset['size'] or file_hash(path) != asset['sha256']:
        raise ApiError('ASSET_INTEGRITY', 'A stored artifact changed. Restore a backup.', 409)
    return asset, path
