"""Explicit owner request for a bounded, advisory report on an immutable plate."""

import json
from time import monotonic

from services.api.adapters.slicers.printability_profile import printability_profile
from services.api.core import ApiError, json_text
from services.workers.mesh_review_limits import (
    LOCAL_SECTION_MAX_CHECKS, MAX_COMPONENT_DETAILS, MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS, MAX_COPLANAR_SLAB_STEPS,
    MAX_COPLANAR_TESTS, MAX_CROSSING_SLAB_STEPS, MAX_CROSSING_TESTS, MAX_NONCOPLANAR_SLAB_STEPS, MAX_NONCOPLANAR_TESTS,
    MAX_OBJECT_ISLANDS, MAX_OBJECTS,
    MAX_PLACED_COPLANAR_SLAB_STEPS, MAX_PLACED_COPLANAR_TESTS, MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS,
    MAX_PLACED_NONCOPLANAR_SLAB_STEPS, MAX_PLACED_NONCOPLANAR_TESTS, MAX_TRIANGLES, MESH_DETAIL_METHOD, SECTION_PLANES,
    SECTION_SEPARATION_PAD_MM, SECTION_SURFACE_FIELDS, SECTION_WIDTH_MARGIN_MM, SECTION_WITNESS_EPS_MM,
)

from . import horizontal_review
from .computation import compute
from .jobs import job_payload
from .slice_integration import validate_selection
from .studio import _expect

KIND = 'printability'
_TIMEOUT_SECONDS = 15
_CROSSING_HEADROOM_SECONDS = 3
_PLACED_FIELDS = ('placedCrossing', 'placedCoplanar', 'placedNoncoplanarContact')


def _plate(scene, plate_id):
    plate = next((p for p in scene['plates'] if p['id'] == plate_id), None)
    if not plate or not plate['objectIds']:
        raise ApiError('EMPTY_PLATE', 'Select a plate with objects to review.', 422)
    ids = set(plate['objectIds'])
    objects = [o for o in scene['objects'] if o['objectId'] in ids]
    if {o['objectId'] for o in objects} != ids or len(objects) != len(ids) or len(ids) != len(plate['objectIds']):
        raise ApiError('INVALID_GEOMETRY', 'This plate has incomplete object references.', 422)
    if len(objects) > MAX_OBJECTS:
        raise ApiError('PRINTABILITY_LIMIT', f'Mesh detail review accepts at most {MAX_OBJECTS} placed objects. Review a smaller plate.', 413)
    return objects


def _trusted_hints(studio, scene, plate, objects, profile):
    if profile is None:
        return None, 'no_profile', None
    material, hints, bed = printability_profile(studio.slicers, profile)
    try:
        # Inspection uses only the verified values, never source settings, paint or modifiers.
        validate_selection(scene, plate, {'material': material}, {'acknowledgeGeometryOnly': True})
    except ApiError as exc:
        if exc.code not in ('UNSUPPORTED_PRINT_ANNOTATIONS', 'MULTI_MATERIAL_UNVERIFIED', 'PROFILE_MATERIAL_MISMATCH'):
            raise
        return None, 'plate_incompatible', bed
    if any(o.get('printable') is False or o.get('objectType', 'model') != 'model'
           or o.get('vendorPartRole', 'normal_part') not in ('normal_part', 'normal', 'model') for o in objects):
        return None, 'plate_incompatible', bed
    return hints, ('unsupported_preset' if hints is None or hints['outerWallWidthMm'] is None else None), bed


def _mesh_face_count(studio, workspace, obj, conn):
    asset = studio.assets.get(workspace, obj['meshAssetId'], conn)
    size = asset['size'] - 84
    if size <= 0 or size % 50 or asset['sha256'] != obj['geometryRevision']:
        raise ApiError('ASSET_INTEGRITY', 'The stored mesh does not match this geometry revision.', 409)
    return size // 50  # canonical binary STL size; checked again in the child


def enqueue(studio, workspace, project, request, correlation):
    # Pin the revision before verifying files/presets, then check again in the queue transaction.
    with studio.db.read() as conn:
        row = studio.row(conn, workspace, project)
        _expect(row, request.expectedRevision)
        scene = json.loads(studio.revision(conn, row)['scene'])
    objects = _plate(scene, request.plate)
    profile = request.profile.model_dump() if request.profile else None
    hints, note, bed = _trusted_hints(studio, scene, request.plate, objects, profile)
    binding = {'projectId': project, 'revision': request.expectedRevision, 'plate': request.plate, 'profile': profile}
    payload = {'binding': binding, 'hints': hints, 'profileNote': note, 'bedReference': bed}
    with studio.db.tx() as conn:
        _expect(studio.row(conn, workspace, project), request.expectedRevision)
        active = conn.execute("SELECT * FROM jobs WHERE workspace_id=? AND kind=? AND state IN ('queued','running') LIMIT 1",
                              (workspace, KIND)).fetchone()
        if active:
            if active['payload'] == json_text(payload):
                return job_payload(active)
            raise ApiError('PRINTABILITY_BUSY', 'Let the current mesh detail review finish or cancel it before starting another.', 409)
        if sum(_mesh_face_count(studio, workspace, obj, conn) for obj in objects) > MAX_TRIANGLES:
            raise ApiError('PRINTABILITY_LIMIT', f'Mesh detail review accepts at most {MAX_TRIANGLES:,} placed triangles. Review a smaller plate.', 413)
        return studio.jobs.enqueue(conn, workspace, KIND, payload, correlation)


def _valid_surface_pair(finding, obj, face_count, limits, hit, *, exact_possible=None):
    slab_limit, pair_limit = limits
    if not isinstance(finding, dict) or finding.get('geometryRevision') != obj['geometryRevision']:
        return False
    tested = finding.get('testedPairs')
    possible = face_count * (face_count - 1) // 2
    exact_possible = possible if exact_possible is None else exact_possible
    if type(tested) is not int or not 0 <= tested <= min(pair_limit, exact_possible):
        return False
    fields = {'state', 'geometryRevision', 'testedPairs'}
    if finding.get('state') == hit:
        faces = finding.get('faceIndices')
        return (set(finding) == fields | {'faceIndices'} and tested > 0 and isinstance(faces, list) and len(faces) == 2
                and all(type(face) is int for face in faces) and 0 <= faces[0] < faces[1] < face_count)
    if finding.get('state') == 'incomplete':
        if set(finding) != fields | {'reason'}:
            return False
        if finding['reason'] == 'exact-budget':
            return tested == pair_limit and tested < exact_possible
        if finding['reason'] == 'broad-budget':
            return possible > slab_limit
        # Triangle count is already fenced by plate admission and child preflight.
        return finding['reason'] == 'deadline'
    return set(finding) == fields and finding.get('state') == 'unconfirmed'


def _bounded_point(point, dimensions):
    limit = 1_000_000 + SECTION_WITNESS_EPS_MM  # Mesh coordinate envelope, not a bed-size check.
    return (isinstance(point, list) and len(point) == dimensions
            and all(type(n) in (int, float) and -limit <= n <= limit for n in point))


def _valid_inventory(item, face_count, hints, details_left):
    count, rows = item.get('componentCount'), item.get('components')
    if (type(count) is not int or not 1 <= count <= face_count
            or not isinstance(rows, list) or len(rows) != min(count, details_left)):
        return False
    above = item.get('aboveFirstLayerCount')
    if hints is None:
        if 'aboveFirstLayerCount' not in item or above is not None:
            return False
    elif type(above) is not int or not 0 <= above <= count:
        return False

    shown_faces = 0
    for i, row in enumerate(rows):
        if not isinstance(row, dict) or row.get('id') != f'c:{i}':
            return False
        triangles, bounds = row.get('triangles'), row.get('boundsMm')
        if (type(triangles) is not int or not 1 <= triangles <= face_count
                or not isinstance(bounds, dict) or set(bounds) != {'min', 'max'}
                or not all(_bounded_point(p, 3) for p in bounds.values())
                or not all(lo <= hi for lo, hi in zip(bounds['min'], bounds['max']))):
            return False
        shown_faces += triangles
    # The detail cap hides rows, not counts. Each omitted component still needs at least one face.
    hidden = count - len(rows)
    return shown_faces + hidden <= face_count if hidden else shown_faces == face_count


def _valid_component_pair(ids, faces, components, sizes, face_count):
    if not isinstance(ids, list) or len(ids) != 2 or not all(type(i) is int and 0 <= i < components for i in ids):
        return False
    # Component order is by first face. Each earlier component owns at least one
    # earlier ordinal; a known singleton cannot follow more faces than the sum
    # of the earlier sizes. If all components are singletons, ordinals coincide.
    if components == face_count:
        return faces == ids
    shown = sum(sizes)
    hidden_are_singletons = face_count - shown == components - len(sizes)

    def singleton(i):
        return sizes[i] == 1 if i < len(sizes) else hidden_are_singletons

    for i, face in zip(ids, faces, strict=True):
        preceding = sum(sizes[:i]) if i < len(sizes) else shown + i - len(sizes)
        if face < i or (singleton(i) and face > preceding):
            return False
    first, second = ids
    if first > second and singleton(second):
        return False  # The later face cannot be the earlier component's first face.
    return not (first < second and singleton(first) and faces[1] - faces[0] < second - first)


def _valid_contact(item, obj, face_count, limits):
    # Called only after validating the complete component count and capped rows.
    finding, components = item.get('coplanarContact'), item['componentCount']
    if not isinstance(finding, dict) or components == 1 and finding.get('state') != 'unconfirmed':
        return False
    sizes = [row['triangles'] for row in item['components']]
    square_sum = sum(size * size for size in sizes)
    hidden = components - len(sizes)
    if hidden:
        # The most possible cross-component tests occur when hidden sizes are
        # as even as possible. Broad steps still include same-component pairs.
        size, remainder = divmod(face_count - sum(sizes), hidden)
        square_sum += (hidden - remainder) * size**2 + remainder * (size + 1)**2
    exact_possible = (face_count**2 - square_sum) // 2
    if finding.get('state') == 'contact':
        core = {k: v for k, v in finding.items() if k not in ('componentIndices', 'contactKind')}
        ids = finding.get('componentIndices')
        return (_valid_surface_pair(core, obj, face_count, limits, 'contact', exact_possible=exact_possible)
                and finding.get('contactKind') in ('point', 'segment')
                and _valid_component_pair(ids, core['faceIndices'], components, sizes, face_count) and ids[0] != ids[1])
    return _valid_surface_pair(finding, obj, face_count, limits, 'contact', exact_possible=exact_possible)


def _valid_local_noncoplanar(item, obj, face_count, limits):
    finding, components = item.get('noncoplanarContact'), item['componentCount']
    if not isinstance(finding, dict) or finding.get('geometryRevision') != obj['geometryRevision']:
        return False
    broad, tested = finding.get('broadSteps'), finding.get('testedPairs')
    slab_limit, pair_limit = limits
    possible = face_count * (face_count - 1) // 2
    sizes = [row['triangles'] for row in item['components']]
    hidden = components - len(sizes)
    hidden_faces = face_count - sum(sizes)
    # In a spanning tree of m >= 2 faces there are m-1 adjacent pairs and at
    # least m-2 distinct distance-two pairs. Those two shared edges meet on
    # the middle triangle, so both kinds of pairs share a welded vertex.
    excluded = sum(max(0, 2 * n - 3) for n in sizes) + max(hidden_faces - hidden, 2 * hidden_faces - 3 * hidden)
    exact_possible = possible - excluded
    if (type(broad) is not int or not 0 <= broad <= min(possible, slab_limit)
            or type(tested) is not int or not 0 <= tested <= min(broad, pair_limit, exact_possible)):
        return False
    base = {'state', 'geometryRevision', 'broadSteps', 'testedPairs'}
    state = finding.get('state')
    if state == 'unconfirmed':
        return set(finding) == base
    if state == 'incomplete' and set(finding) == base | {'reason'}:
        reason = finding['reason']
        if reason == 'broad-budget':
            return broad == slab_limit and broad < possible
        if reason == 'exact-budget':
            return tested == pair_limit and tested < min(broad, exact_possible)
        return reason == 'deadline'
    if state != 'contact' or not tested or set(finding) != base | {'faceIndices', 'componentIndices', 'contactKind'}:
        return False
    faces, ids = finding['faceIndices'], finding['componentIndices']
    if (finding['contactKind'] not in ('point', 'segment') or not isinstance(faces, list) or len(faces) != 2
            or not all(type(face) is int for face in faces) or not 0 <= faces[0] < faces[1] < face_count
            or not _valid_component_pair(ids, faces, components, sizes, face_count)):
        return False
    if ids[0] == ids[1]:
        # A path of at most two shared-edge joins still shares a vertex: two
        # edges of the middle triangle intersect. A valid witness needs >=4 faces.
        largest = sizes[ids[0]] if ids[0] < len(sizes) else face_count - sum(sizes) - (components - len(sizes) - 1)
        if largest < 4:
            return False
    # The four local relations cannot claim the same exact face pair.
    return all(item[key].get('faceIndices') != faces for key in ('surfaceCrossing', 'coplanarOverlap', 'coplanarContact'))


def _placed_bounds(obj):
    bounds = obj.get('bounds')
    if (isinstance(bounds, list) and len(bounds) == 2 and all(_bounded_point(p, 3) for p in bounds)
            and all(lo <= hi for lo, hi in zip(*bounds))):
        return bounds
    return None


def _valid_residual(item, source, hints, region_limit):
    finding, section = item.get('sectionResidual'), item.get('sectionReview')
    if (not isinstance(finding, dict) or finding.get('geometryRevision') != source['geometryRevision']
            or not isinstance(section, dict)):
        return False
    base = {'state', 'geometryRevision'}
    state = finding.get('state')
    unavailable = state == 'unavailable' and set(finding) == base | {'reason'}
    if section.get('state') == 'unavailable':
        return (unavailable and finding['reason'] == section.get('reason') and finding['reason'] in
                ('no-profile', 'unsupported-width', 'unsupported-topology', 'section-budget', 'sweep-unavailable'))
    width = hints.get('outerWallWidthMm') if hints else None
    planes, total, gone = (section.get(key) for key in ('planes', 'examinedIslands', 'narrowIslands'))
    components = item.get('componentCount')
    if (section.get('state') != 'sampled' or type(planes) is not int or planes != SECTION_PLANES
            or type(components) is not int or components != 1
            or type(width) not in (int, float) or not SECTION_WIDTH_MARGIN_MM < width <= 4
            or type(total) is not int or type(gone) is not int or not 0 <= gone <= total <= MAX_OBJECT_ISLANDS
            or total < SECTION_PLANES):
        return False
    if gone == total:
        return unavailable and finding['reason'] == 'no-surviving-island'
    if unavailable:
        return finding['reason'] in ('deadline', 'region-budget', 'region-unavailable')
    if state == 'unconfirmed':
        # Unlike an early witness, a finished search must have checked every surviving island.
        return set(finding) == base and total - gone <= region_limit
    if state != 'observed' or set(finding) != base | {'sample', 'zMm', 'areaMm2', 'boundsMm'}:
        return False
    sample, z, area, xy = (finding[k] for k in ('sample', 'zMm', 'areaMm2', 'boundsMm'))
    if (type(sample) is not int or not 1 <= sample <= SECTION_PLANES or not _bounded_point([z], 1)
            or not isinstance(xy, dict) or set(xy) != {'min', 'max'} or not all(_bounded_point(p, 2) for p in xy.values())):
        return False
    low, high = xy['min'], xy['max']
    dx, dy = (hi - lo for lo, hi in zip(low, high))
    eps = SECTION_WITNESS_EPS_MM
    if (dx <= 0 or dy <= 0 or type(area) not in (int, float)
            or not (width - SECTION_WIDTH_MARGIN_MM) ** 2 < area <= (dx + eps) * (dy + eps)):
        return False
    bounds = _placed_bounds(source)
    if bounds is None:
        return True  # A legacy revision may lack bounds; the parent withholds this witness below.
    start, end = bounds
    expected_z = start[2] + (end[2] - start[2]) * sample / (SECTION_PLANES + 1)
    return (start[2] < z < end[2] and abs(expected_z - z) <= eps
            and all(start[i] - eps <= low[i] < high[i] <= end[i] + eps for i in range(2)))


def _valid_section_separation(item, source, *, single_object):
    finding, section = item.get('sectionSeparation'), item['sectionReview']
    if not isinstance(finding, dict) or finding.get('geometryRevision') != source['geometryRevision']:
        return False
    fields = {'state', 'geometryRevision'}
    state = finding.get('state')
    unavailable = state == 'unavailable' and set(finding) == fields | {'reason'}
    if not single_object:
        return unavailable and finding['reason'] == 'multi-object-plate'
    if section['state'] == 'unavailable':  # Whole-section and surface envelopes were already validated.
        return unavailable and finding['reason'] == section['reason']
    if any(item[key]['state'] != 'unconfirmed' for key in SECTION_SURFACE_FIELDS):
        return unavailable and finding['reason'] == 'surface-unverified'
    if unavailable:
        return finding['reason'] in ('deadline', 'section-unavailable')
    if state == 'unconfirmed':
        return set(finding) == fields
    if state != 'observed' or set(finding) != fields | {
        'lowerSample', 'upperSample', 'lowerZMm', 'upperZMm', 'lowerRegions', 'upperRegions', 'areaMm2', 'boundsMm',
    }:
        return False
    lower, upper, lo_z, hi_z, lo_count, hi_count = (finding[k] for k in (
        'lowerSample', 'upperSample', 'lowerZMm', 'upperZMm', 'lowerRegions', 'upperRegions',
    ))
    if (not all(type(n) is int for n in (lower, upper, lo_count, hi_count)) or not 1 <= lower < upper <= SECTION_PLANES
            or upper != lower + 1 or not _bounded_point([lo_z, hi_z], 2) or lo_z >= hi_z
            or lo_count < 1 or hi_count < 2 or lo_count + hi_count + SECTION_PLANES - 2 > section['examinedIslands']):
        return False
    area, xy = finding['areaMm2'], finding['boundsMm']
    if (not isinstance(xy, dict) or set(xy) != {'min', 'max'} or not all(_bounded_point(p, 2) for p in xy.values())):
        return False
    low, high = xy['min'], xy['max']
    dx, dy = high[0] - low[0], high[1] - low[1]
    eps = SECTION_WITNESS_EPS_MM
    if dx <= 0 or dy <= 0 or type(area) not in (int, float) or not 0 < area <= (dx + eps) * (dy + eps):
        return False
    bounds = _placed_bounds(source)
    if bounds is None:
        return True  # Legacy scene: structurally validate, then withhold the cue below.
    start, end = bounds
    # One component accounts for all mesh vertices here. The worker's own
    # inventory must agree with the independently saved placement as well.
    component = item['components'][0]['boundsMm']
    if any(abs(a - b) > eps for saved, reported in ((start, component['min']), (end, component['max']))
           for a, b in zip(saved, reported)):
        return False
    for sample, z in ((lower, lo_z), (upper, hi_z)):
        expected = start[2] + (end[2] - start[2]) * sample / (SECTION_PLANES + 1)
        if not start[2] < z < end[2] or abs(expected - z) > eps:
            return False
    # Another filled region has to fit beyond the witness's padded box on at least one axis.
    return (all(start[i] - eps <= low[i] < high[i] <= end[i] + eps for i in range(2))
            and any(max(low[i] - start[i], end[i] - high[i]) > 2 * (SECTION_SEPARATION_PAD_MM - eps) for i in range(2)))


def _valid_report_items(items, sources, face_counts, hints):
    crossing_limits = MAX_CROSSING_SLAB_STEPS // len(sources), MAX_CROSSING_TESTS // len(sources)
    overlap_limits = MAX_COPLANAR_SLAB_STEPS // len(sources), MAX_COPLANAR_TESTS // len(sources)
    contact_limits = MAX_CONTACT_SLAB_STEPS // len(sources), MAX_CONTACT_TESTS // len(sources)
    noncoplanar_limits = MAX_NONCOPLANAR_SLAB_STEPS // len(sources), MAX_NONCOPLANAR_TESTS // len(sources)
    region_limit = LOCAL_SECTION_MAX_CHECKS // len(sources)
    details_left = MAX_COMPONENT_DETAILS
    for item, source, count in zip(items, sources, face_counts):
        if not (_valid_inventory(item, count, hints, details_left)
                and _valid_surface_pair(item.get('surfaceCrossing'), source, count, crossing_limits, 'crossing')
                and _valid_surface_pair(item.get('coplanarOverlap'), source, count, overlap_limits, 'overlap')
                and _valid_contact(item, source, count, contact_limits)
                and _valid_local_noncoplanar(item, source, count, noncoplanar_limits)
                and _valid_residual(item, source, hints, region_limit)
                and _valid_section_separation(item, source, single_object=len(sources) == 1)):
            return False
        details_left -= len(item['components'])
    return True


def _valid_placed_crossing(finding, objects, face_counts):
    return _valid_placed_pair(finding, objects, face_counts, hits=('crossing',),
                              caps=(MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS))


def _valid_placed_coplanar(finding, objects, face_counts):
    return _valid_placed_pair(finding, objects, face_counts, hits=('overlap', 'contact'),
                              caps=(MAX_PLACED_COPLANAR_SLAB_STEPS, MAX_PLACED_COPLANAR_TESTS))


def _valid_placed_noncoplanar(finding, objects, face_counts):
    return _valid_placed_pair(finding, objects, face_counts, hits=('contact',),
                              caps=(MAX_PLACED_NONCOPLANAR_SLAB_STEPS, MAX_PLACED_NONCOPLANAR_TESTS))


def _valid_placed_pair(finding, objects, face_counts, *, hits, caps):
    if not isinstance(finding, dict):
        return False
    possible = (sum(face_counts)**2 - sum(count**2 for count in face_counts)) // 2
    broad, tested = finding.get('broadSteps'), finding.get('testedPairs')
    broad_limit, exact_limit = caps
    if (type(broad) is not int or not 0 <= broad <= min(possible, broad_limit)
            or type(tested) is not int or not 0 <= tested <= min(broad, exact_limit)):
        return False
    base = {'state', 'broadSteps', 'testedPairs'}
    state = finding.get('state')
    if len(objects) < 2:
        return set(finding) == base and state == 'not-applicable'
    if state == 'unconfirmed':
        return set(finding) == base
    if state == 'incomplete' and set(finding) == base | {'reason'}:
        reason = finding['reason']
        if reason == 'exact-budget':
            return tested == exact_limit and tested < broad
        if reason == 'broad-budget':
            return broad == broad_limit and broad < possible
        return reason == 'deadline'
    fields = base | {'witnesses'}
    if state == 'contact':
        if finding.get('contactKind') not in ('point', 'segment'):
            return False
        fields.add('contactKind')
    if state not in hits or set(finding) != fields or not tested:
        return False
    witnesses = finding['witnesses']
    if not isinstance(witnesses, list) or len(witnesses) != 2:
        return False
    # Index by object instance, not mesh digest. Several instances can share
    # the same bytes but have different saved placements on this revision.
    by_id = {obj['objectId']: i for i, obj in enumerate(objects)}
    previous = -1
    for witness in witnesses:
        if not isinstance(witness, dict) or set(witness) != {'objectId', 'geometryRevision', 'faceIndex'}:
            return False
        ident, ordinal = witness['objectId'], witness['faceIndex']
        i = by_id.get(ident, -1) if isinstance(ident, str) else -1
        if (i <= previous or witness['geometryRevision'] != objects[i]['geometryRevision']
                or type(ordinal) is not int or not 0 <= ordinal < face_counts[i]):
            return False
        previous = i
    return True


def _distinct_placed_witnesses(result):
    # Called after validating each pass. A triangle pair has at most one of
    # these mutually exclusive relations; other face pairs may still qualify.
    pairs = [tuple((row['objectId'], row['faceIndex']) for row in result[field]['witnesses'])
             for field in _PLACED_FIELDS if 'witnesses' in result[field]]
    return len(set(pairs)) == len(pairs)


def run(studio, workspace, payload, work, checkpoint):
    binding = payload['binding']
    scene = studio._snapshot(workspace, binding['projectId'], binding['revision'])
    objects = _plate(scene, binding['plate'])
    refs = {o['meshAssetId'] for o in objects}
    paths = {asset: str(studio.assets.path(workspace, asset)) for asset in refs}
    # Don't give this child the whole scene, preview GLBs, imported settings or profile files.
    fields = ('objectId', 'meshAssetId', 'geometryRevision', 'matrix')
    with studio.db.read() as conn:
        face_counts = [_mesh_face_count(studio, workspace, obj, conn) for obj in objects]
    # An unfinished review from an earlier version has no pinned bed reference.
    bed = payload.get('bedReference')
    horizontal_scope = horizontal_review.scope_reason(objects, bed)
    # time.monotonic() has a shared cross-process clock on the supported Python platforms.
    cutoff = monotonic() + _TIMEOUT_SECONDS - _CROSSING_HEADROOM_SECONDS
    data = {'kind': KIND, 'objects': [{key: o[key] for key in fields} for o in objects],
            'assets': paths, 'hints': payload['hints'], 'bedReference': bed, 'horizontalSkip': horizontal_scope,
            'crossingDeadline': cutoff}
    result, _ = compute(data, work, checkpoint, timeout=_TIMEOUT_SECONDS, max_memory=512 * 1024**2)
    field = horizontal_review.FIELD
    if (not isinstance(result, dict)
            or set(result) != {'method', 'objects', field, *_PLACED_FIELDS}
            or result['method'] != MESH_DETAIL_METHOD
            or not isinstance(result['objects'], list) or any(not isinstance(o, dict) for o in result['objects'])
            or [o.get('objectId') for o in result['objects']] != [o['objectId'] for o in objects]
            or not _valid_report_items(result['objects'], objects, face_counts, payload['hints'])
            or not _valid_placed_crossing(result['placedCrossing'], objects, face_counts)
            or not _valid_placed_coplanar(result['placedCoplanar'], objects, face_counts)
            or not _valid_placed_noncoplanar(result['placedNoncoplanarContact'], objects, face_counts)
            or not _distinct_placed_witnesses(result)
            or not horizontal_review.valid(result[field], objects[0], face_counts[0],
                                           result['objects'][0]['componentCount'], horizontal_scope)
            or len(json_text(result).encode('utf-8')) > 32 * 1024):
        raise ApiError('INVALID_OUTPUT', 'The worker did not return a bounded report for the selected plate.', 422)
    result[field] = horizontal_review.verify_witness(result[field], objects[0], face_counts[0],
                                                      paths[objects[0]['meshAssetId']], bed, cutoff, checkpoint)
    for item, source in zip(result['objects'], objects):
        if _placed_bounds(source) is None:
            for field in ('sectionResidual', 'sectionSeparation'):
                if item[field]['state'] == 'observed':
                    item[field] = {'state': 'unavailable', 'reason': 'bounds-unavailable',
                                   'geometryRevision': source['geometryRevision']}
    return result


def finalize(studio, conn, workspace, payload, output):
    binding = payload['binding']
    row = studio.row(conn, workspace, binding['projectId'])
    return {**output, **payload, 'stale': row['current_revision'] != binding['revision']}
