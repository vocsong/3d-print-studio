"""Receipt fences for opt-in read-only solid measurements."""

import json
import re

from services.api.core import ApiError, json_text
from services.workers.geometry import _solid_bounds, _solid_faces
from services.workers.geometry._core import MAX_MM, GeometryError


REPORT_FIELDS = {'_files', 'measurements', 'changes', 'diagnostics', 'invalidated', 'paletteReview'}
EMPTY_EFFECTS = ('changes', 'artifactIds', 'diagnostics', 'invalidated')


def planar_requested(command):
    return command['operation'] == 'measure' and command['parameters'].get('mode') in _solid_faces.MODES


def requested(command):
    return command['operation'] == 'measure' and command['parameters'].get('mode') in (_solid_bounds.MODE, *_solid_faces.MODES)


def binding(scene, command):
    try:
        if command['parameters'].get('mode') in _solid_faces.MODES:
            return _solid_faces.binding(scene, command)
        return _solid_bounds.binding(scene, command)
    except GeometryError as error:
        status = 409 if error.code == _solid_bounds.StaleSolidRevision.code else 422
        raise ApiError(error.code, str(error), status) from None


def _numbers(values):
    return isinstance(values, list) and len(values) == 3 and all(type(n) in (int, float) and -2 * MAX_MM <= n <= 2 * MAX_MM for n in values)


def _valid_report(report, expected):
    if (not isinstance(report, dict) or report.keys() != {'mode', 'method', 'objects'} or report['mode'] != _solid_bounds.MODE
            or report['method'] != _solid_bounds.METHOD or not isinstance(report['objects'], list) or len(report['objects']) != 1):
        return False
    item, = report['objects']
    if (not isinstance(item, dict) or item.keys() != expected.keys() | {'surface', 'family', 'bounds', 'dimensions'}
            or item['surface'] != 'brep' or item['family'] not in _solid_bounds.FAMILIES
            or json_text({key: item[key] for key in expected}) != json_text(expected)):
        return False
    bounds, dims = item['bounds'], item['dimensions']
    if not (isinstance(bounds, list) and len(bounds) == 2 and all(_numbers(row) for row in bounds) and _numbers(dims)):
        return False
    lo, hi = bounds
    return all(-MAX_MM <= a < b <= MAX_MM and d == b - a for a, b, d in zip(lo, hi, dims, strict=True))


def _valid_face(face):
    if not isinstance(face, dict) or set(face) != {'handle', 'ordinal', 'centroidMm', 'normal', 'innerLoops'}:
        return False
    ordinal, handle, centre, normal, holes = (face[k] for k in ('ordinal', 'handle', 'centroidMm', 'normal', 'innerLoops'))
    return (type(ordinal) is int and 0 <= ordinal <= _solid_faces.MAX_FACE_ORDINAL
            and isinstance(handle, str) and re.fullmatch(_solid_faces.HANDLE_PATTERN, handle)
            and handle.startswith(f'bf1:{ordinal}:') and type(holes) is int and 0 <= holes <= _solid_faces.MAX_INNER_LOOPS
            and _numbers(centre) and all(-MAX_MM <= x <= MAX_MM for x in centre)
            and _numbers(normal) and abs(sum(x*x for x in normal) - 1) <= 1e-10)


def _planar_item(report, expected, mode, fields):
    if (not isinstance(report, dict) or set(report) != {'mode', 'method', 'objects'} or report['mode'] != mode
            or report['method'] != _solid_faces.METHOD or not isinstance(report['objects'], list) or len(report['objects']) != 1):
        return None
    item, = report['objects']
    if (isinstance(item, dict) and set(item) == expected.keys() | fields | {'surface', 'family'}
            and item['surface'] == 'brep' and item['family'] in _solid_bounds.FAMILIES
            and json_text({k: item[k] for k in expected}) == json_text(expected)):
        return item
    return None


def _inventory_item(report, expected):
    item = _planar_item(report, expected, _solid_faces.INVENTORY, {'faces'})
    if item is None:
        return None
    faces = item['faces']
    if not isinstance(faces, list) or not 0 < len(faces) <= _solid_faces.MAX_PLANAR_FACES or not all(_valid_face(f) for f in faces):
        return None
    ids = [f['ordinal'] for f in faces]
    if item['family'] == 'capped-cylinder':
        # The only supported cylinder has three native faces, exactly two planar caps without holes.
        return item if len(faces) == 2 and ids[0] < ids[1] <= 2 and all(f['innerLoops'] == 0 for f in faces) else None
    return item if ids == list(range(len(faces))) else None


def _object(text, limit):
    if isinstance(text, str) and len(text) <= limit:
        try:
            value = json.loads(text)
            if isinstance(value, dict):
                return value
        except (ValueError, RecursionError):
            pass
    return {}


def readback_report(command, saved, mirror, preview, project, revision, mode):
    """Read only matching, bounded durable receipts. Never project an editable scene."""
    source = _object(command, 16384)
    params, selections = source.get('parameters'), source.get('selections')
    if (source.get('operation') != 'measure' or source.get('source') != 'user' or source.get('projectId') != project
            or type(source.get('expectedRevision')) is not int or source['expectedRevision'] != revision
            or not isinstance(params, dict) or params.get('mode') != mode or mode not in _solid_faces.MODES
            or not isinstance(selections, list) or len(selections) != 1 or not isinstance(selections[0], dict)):
        return None
    selection, = selections
    parameters = {'mode', 'solidRevision'} | ({'inventoryPreviewId', 'faceHandle'} if mode == _solid_faces.AREA else set())
    if (set(params) != parameters or not isinstance(params['solidRevision'], str)
            or not re.fullmatch(_solid_faces.SOLID_REVISION_PATTERN, params['solidRevision'])
            or set(selection) != {'kind', 'elementIds', 'objectId', 'geometryRevision'}
            or selection['kind'] != 'object' or selection['elementIds'] != []
            or not isinstance(selection['objectId'], str) or not selection['objectId']
            or not isinstance(selection['geometryRevision'], str)
            or not re.fullmatch(_solid_faces.SOLID_REVISION_PATTERN, selection['geometryRevision'])):
        return None
    saved, mirror = _object(saved, 65536), _object(mirror, 65536)
    if (mirror.get('previewId') != preview or not all(type(r.get('baseRevision')) is int and r['baseRevision'] == revision
            and all(r.get(k) == [] for k in EMPTY_EFFECTS) and r.get('paletteReview') is None for r in (saved, mirror))):
        return None
    report = saved.get('measurements')
    if not isinstance(report, dict):
        return None
    rows = report.get('objects')
    if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], dict):
        return None
    row, = rows
    matrix, plate = row.get('matrix'), row.get('plate')
    if (not isinstance(plate, str) or not plate or not isinstance(matrix, list) or len(matrix) != 16
            or not all(type(x) in (int, float) for x in matrix)):
        return None
    # Plate and matrix reflect the immutable publication-time binding. That scope is checked again
    # against the project for area admission and against the opened revision in the browser.
    expected = {'projectId': project, 'revision': revision, 'objectId': selection['objectId'],
                'geometryRevision': selection['geometryRevision'], 'solidRevision': params['solidRevision'],
                'plate': plate, 'matrix': matrix}
    try:
        if json_text(report) != json_text(mirror.get('measurements')):
            return None
        if mode == _solid_faces.INVENTORY:
            return report if _inventory_item(report, expected) is not None else None
        face, list_id = row.get('face'), params['inventoryPreviewId']
        if (not isinstance(face, dict) or face.get('handle') != params['faceHandle']
                or not isinstance(list_id, str) or not re.fullmatch(_solid_faces.PREVIEW_ID_PATTERN, list_id) or list_id == preview):
            return None
        inventory = {'id': list_id, 'face': face, 'family': row.get('family')}
        return report if _valid_measurement(report, expected, mode, inventory) else None
    except (TypeError, ValueError, OverflowError, RecursionError):
        return None


def require_inventory(conn, workspace, command, expected):
    """Resolve one member of the original successful list, not a client-provided descriptor."""
    params = command['parameters']
    if params.get('mode') != _solid_faces.AREA:
        return None
    preview = params['inventoryPreviewId']
    project, revision = expected['projectId'], expected['revision']
    row = conn.execute('''SELECT e.command, e.result AS saved, j.result AS mirror
        FROM edit_previews e JOIN jobs j ON j.id=e.id AND j.workspace_id=e.workspace_id AND j.payload=e.command
        WHERE e.id=? AND e.workspace_id=? AND e.project_id=? AND e.base_revision=? AND e.applied_revision IS NULL
          AND e.scene IS NOT NULL AND length(e.command)<=16384 AND length(e.result)<=65536 AND length(j.result)<=65536
          AND j.kind='edit' AND j.state='completed' AND j.cancel_requested=0''',
        (preview, workspace, project, revision)).fetchone()
    if row:
        report = readback_report(row['command'], row['saved'], row['mirror'], preview, project, revision, _solid_faces.INVENTORY)
        item = _inventory_item(report, expected)
        if item:
            picked = next((face for face in item['faces'] if face['handle'] == params['faceHandle']), None)
            if picked:
                return {'id': preview, 'face': picked, 'family': item['family']}
    raise ApiError('PLANAR_FACE_INVENTORY_REQUIRED', 'Choose a face from a completed list for this saved solid and placement.', 409)


def _valid_measurement(report, expected, mode, inventory):
    if mode == _solid_faces.INVENTORY:
        return _inventory_item(report, expected) is not None
    if mode == _solid_faces.AREA:
        item = _planar_item(report, expected, mode, {'face', 'inventoryPreviewId', 'areaMm2'})
        if item is None or inventory is None:
            return False
        area = item['areaMm2']
        return (item['inventoryPreviewId'] == inventory['id'] and item['family'] == inventory['family']
                and _valid_face(item['face']) and json_text(item['face']) == json_text(inventory['face'])
                and type(area) in (float, int) and 0 < area <= _solid_faces.MAX_AREA_MM2)
    return _valid_report(report, expected)


def check_output(base, result, expected, *, mode=_solid_bounds.MODE, inventory=None):
    """No measurement can publish artifacts or a different model or placement."""
    try:
        if (isinstance(result, dict) and result.get('_files') == {} and result.get('changes') == []
                and result.get('diagnostics') == [] and result.get('invalidated') == [] and 'paletteReview' not in result
                and _valid_measurement(result.get('measurements'), expected, mode, inventory)
                and json_text({k: v for k, v in result.items() if k not in REPORT_FIELDS})
                == json_text({k: v for k, v in base.items() if k not in REPORT_FIELDS})):
            return
    except (TypeError, ValueError, OverflowError, RecursionError):
        pass
    raise ApiError('INVALID_OUTPUT', 'The solid measurement did not match the saved object and placement.', 409)


def compute_limits():
    return {'timeout': _solid_bounds.TIMEOUT, 'max_memory': _solid_bounds.MEMORY}
