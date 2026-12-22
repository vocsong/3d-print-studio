"""§9.2: placed B-rep bounds, not tessellation or a declared dimension."""

from copy import deepcopy
from math import cos, radians, sin, sqrt
from pathlib import Path

import cadquery as cq
import numpy as np
import pytest
from fastapi.testclient import TestClient
from test_geometry_edits import Harness, select
from test_studio import AUTH, request

from services.api.adapters.ai.conversation import _catalogue
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import ApiError
from services.api.domain import solid_measurement
from services.api.domain import studio as studio_domain
from services.api.settings import Settings
from services.workers.geometry import GeometryError, operations
from services.workers.geometry._solid_bounds import MODE, SolidBoundsUnavailable

CYLINDER = Path(__file__).resolve().parents[1] / 'fixtures' / 'solid-bounds-cylinder.step'
ATOL = 2e-7


def _params(obj):
    return {'mode': MODE, 'solidRevision': obj['solidRevision']}


def _measure(h, scene, params=None, picked=None):
    obj = scene['objects'][0]
    return h.edit(scene, 'measure', _params(obj) if params is None else params, [select(obj)] if picked is None else picked)


def _tilt():
    a, b, g = map(radians, (25, 31, 17))
    rx = np.array([[1, 0, 0], [0, cos(a), -sin(a)], [0, sin(a), cos(a)]])
    ry = np.array([[cos(b), 0, sin(b)], [0, 1, 0], [-sin(b), 0, cos(b)]])
    rz = np.array([[cos(g), -sin(g), 0], [sin(g), cos(g), 0], [0, 0, 1]])
    transform = np.eye(4)
    transform[:3, :3] = 2 * np.diag([-1, 1, 1]) @ rz @ ry @ rx
    transform[:3, 3] = [105, 93, 30]
    return transform


def _cylinder_extrema(transform):
    linear = transform[:3, :3]
    axis, scale = linear[:, 2] / 2, 2
    center = linear @ [4, -3, 8] + transform[:3, 3]
    span = [20 * scale * sqrt(1 - v**2) for v in axis]
    shift = 35 * scale * axis
    return np.stack([center + np.minimum(0, shift) - span, center + np.maximum(0, shift) + span])


def _step(h, path, shape):
    shape.exportStep(str(path), unit='MM', outputUnit='MM')
    return h.import_file(path)


def test_tilted_mirrored_cylinder_bounds_are_analytic_not_rounded_mesh(tmp_path):
    h = Harness(tmp_path)
    scene = h.import_file(CYLINDER)
    transform = _tilt()
    scene = h.edit(scene, 'setTransform', {'matrix': transform.ravel().tolist()}, [select(scene['objects'][0])])
    obj, = scene['objects']
    analytic = _cylinder_extrema(transform)
    measured = _measure(h, scene)
    row, = measured['measurements']['objects']
    assert row['family'] == 'capped-cylinder' and row['surface'] == 'brep'
    assert row['matrix'] == obj['matrix'] and row['solidRevision'] == obj['solidRevision']
    np.testing.assert_allclose(row['bounds'], analytic, rtol=0, atol=ATOL)
    np.testing.assert_allclose(row['dimensions'], np.ptp(analytic, axis=0), rtol=0, atol=ATOL)
    mesh, = _measure(h, scene, {})['measurements']['objects']
    assert mesh['surface'] == 'orderedMesh' and row['dimensions'][1] - mesh['dimensions'][1] > .045
    assert measured['objects'] == scene['objects'] and measured['changes'] == [] and measured['_files'] == {}

    offset = [7, -11, 9]
    duplicates = h.edit(scene, 'duplicate', {'offset': offset}, [select(obj)])
    dup = duplicates['objects'][1]
    assert (dup['geometryRevision'], dup['solidRevision']) == (obj['geometryRevision'], obj['solidRevision'])
    receipt = _measure(h, duplicates, _params(dup), [select(dup)])['measurements']['objects'][0]
    assert receipt['objectId'] == dup['objectId'] != obj['objectId']
    np.testing.assert_allclose(receipt['bounds'], analytic + offset, rtol=0, atol=ATOL)
    np.testing.assert_allclose(receipt['dimensions'], row['dimensions'], rtol=0, atol=ATOL)


def test_placed_planar_solid_with_opening_and_same_bounds_brep_substitution(tmp_path):
    h = Harness(tmp_path)
    box = cq.Solid.makeBox(35, 40, 22, (2, 3, 4))
    # A rectangular cut preserves the six extrema but changes ordered geometry.
    cut = box.cut(cq.Solid.makeBox(3, 4, 30, (9, 9, 0)))
    scene = _step(h, tmp_path / 'cut.step', cut)
    obj, = scene['objects']
    m = _tilt()
    scene = h.edit(scene, 'setTransform', {'matrix': m.ravel().tolist()}, [select(obj)])
    obj, = scene['objects']
    row, = _measure(h, scene)['measurements']['objects']
    assert row['family'] == 'straight-edged-planar'
    corners = np.array([[x, y, z] for x in (2, 37) for y in (3, 43) for z in (4, 26)]) @ m[:3, :3].T + m[:3, 3]
    np.testing.assert_allclose(row['bounds'], [corners.min(axis=0), corners.max(axis=0)], rtol=0, atol=ATOL)

    foreign = _step(h, tmp_path / 'enclosing.step', box)['objects'][0]
    assert foreign['geometryRevision'] != obj['geometryRevision']
    obj.update(solidAssetId=foreign['solidAssetId'], solidRevision=foreign['solidRevision'])
    with pytest.raises(SolidBoundsUnavailable, match='does not reproduce'):
        _measure(h, scene)


@pytest.mark.parametrize('shape', ['sector', 'tube', 'slant-cap', 'frustum'])
def test_unsupported_trims_do_not_report_a_solid_number(tmp_path, shape):
    cylinder = cq.Solid.makeCylinder(20, 35)
    if shape == 'sector':
        solid = cq.Solid.makeCylinder(20, 35, angleDegrees=73)
    elif shape == 'tube':
        solid = cylinder.cut(cq.Solid.makeCylinder(10, 35))
    elif shape == 'slant-cap':
        plane = cq.Solid.makeBox(160, 160, 80, (-80, -80, 27)).rotate((0, 0, 27), (1, 0, 27), 10)
        solid = cylinder.cut(plane)
        assert sorted(f.geomType() for f in solid.Faces()) == ['CYLINDER', 'PLANE', 'PLANE']
    else:
        solid = cq.Solid.makeCone(20, 12, 35)
    h = Harness(tmp_path)
    scene = _step(h, tmp_path / f'{shape}.step', solid)
    with pytest.raises(SolidBoundsUnavailable, match='full circular cylinders'):
        _measure(h, scene)
    assert _measure(h, scene, {})['measurements']['objects'][0]['surface'] == 'orderedMesh'


@pytest.mark.parametrize('bad', ['shear', 'nonuniform', 'missing', 'changed', 'mesh', 'part', 'face', 'points', 'bed'])
def test_binding_and_similarity_refusals_leave_existing_measurement_mode(tmp_path, bad):
    h = Harness(tmp_path)
    scene = h.import_file(CYLINDER)
    obj, = scene['objects']
    params, picked = _params(obj), [select(obj)]
    if bad == 'shear':
        obj['matrix'][1] = .25
    elif bad == 'nonuniform':
        obj['matrix'][0] = 2
    elif bad == 'missing':
        obj.pop('solidAssetId')
    elif bad == 'changed':
        h.assets[obj['solidAssetId']].write_bytes(b'DBRep_DrawableShape changed fixture')
    elif bad == 'mesh':
        obj['kind'] = 'mesh'
        obj.pop('solidAssetId')
        obj.pop('solidRevision')
    elif bad == 'part':
        obj['partId'] = 'synthetic-leaf'
        picked = [select(obj, 'part', ['synthetic-leaf'])]
    elif bad == 'face':
        picked = [select(obj, 'face_set', ['f:0'])]
    else:
        params.update({'points': [[0, 0, 0], [1, 0, 0]]} if bad == 'points' else {'bedSize': [256, 256, 256]})
    with pytest.raises(GeometryError):
        _measure(h, scene, params, picked)
    assert _measure(h, scene, {})['measurements']['objects'][0]['surface'] == 'orderedMesh'


def test_mesh_blob_changed_in_place_does_not_validate_the_pair(tmp_path):
    h = Harness(tmp_path)
    scene = h.import_file(CYLINDER)
    obj, = scene['objects']
    mesh = h.assets[obj['meshAssetId']]
    data = bytearray(mesh.read_bytes())
    data[-8] ^= 1
    mesh.write_bytes(data)  # Same name, size, declared geometry digest and intact B-rep.
    with pytest.raises(SolidBoundsUnavailable, match='stored mesh'):
        _measure(h, scene)


def test_small_valid_solid_with_uniform_scale_keeps_a_positive_extent(tmp_path):
    h = Harness(tmp_path)
    scene = _step(h, tmp_path / 'tiny.step', cq.Solid.makeBox(0.5, 0.5, 0.5))
    scene = h.edit(scene, 'scale', {'factors': [0.0001] * 3, 'pivot': [0, 0, 0]}, [select(scene['objects'][0])])
    result, = _measure(h, scene)['measurements']['objects']
    assert result['family'] == 'straight-edged-planar'
    np.testing.assert_allclose(result['dimensions'], [0.00005] * 3, rtol=0, atol=1e-12)


def test_assistant_and_cached_workspace_keep_original_measure_schema():
    spec = next(s for s in operations() if s['operation'] == 'measure')
    assert set(spec['parameterSchema']['properties']) == {'points', 'bedSize'}
    assert MODE in spec['measurementModes']
    ai = _catalogue([{'kind': 'imported_solid'}], operations)['measure']
    assert ai['parameterSchema'] == spec['parameterSchema']


@pytest.fixture
def saved(tmp_path):
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', expected=201, json=AUTH)
        queued = request(client, 'POST', '/imports', expected=202, files={'file': (CYLINDER.name, CYLINDER.read_bytes())})
        job = _run(app, client, queued)
        path = '/projects/' + job['result']['projectId']
        project = request(client, 'GET', path)
        yield app, client, path, project


def _run(app, client, queued, expected='completed'):
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row['id'] == queued['id']
    jobs._execute(row)
    job = request(client, 'GET', '/jobs/' + queued['id'])
    assert job['state'] == expected, job['error']
    return job


def _command(project, name, params=None, **kwargs):
    obj, = project['scene']['objects']
    return {'operation': 'measure', 'source': 'user', 'projectId': project['id'], 'commandId': name,
            'expectedRevision': project['currentRevision'], 'selections': [select(obj)],
            'parameters': _params(obj) if params is None else params} | kwargs


def _assets(app):
    with app.state.db.read() as c:
        return c.execute('SELECT COUNT(*) FROM assets').fetchone()[0]


def test_http_admits_both_revisions_and_persists_only_read_only_report(saved):
    app, client, path, project = saved
    baseline = _assets(app)
    history = request(client, 'GET', path + '/history')
    queue = path + '/operations/preview'
    old = _command(project, 'wrong-solid-revision', {'mode': MODE, 'solidRevision': '0' * 64})
    assert request(client, 'POST', queue, expected=409, json=old)['code'] == 'STALE_SOLID_REVISION'
    assert request(client, 'POST', queue, expected=422, json=_command(project, 'agent-request', source='ai'))['code'] == 'SOLID_BOUNDS_UNAVAILABLE'
    assert len(request(client, 'GET', '/jobs')) == 1
    measured = _run(app, client, request(client, 'POST', queue, expected=202, json=_command(project, 'solid-measurement')))
    report = measured['result']['measurements']
    assert report['mode'] == MODE and report['method'] == 'occt-brep-optimal-v1'
    assert measured['result']['changes'] == measured['result']['artifactIds'] == []
    expected = [[-16, -23, 8], [24, 17, 43]]
    np.testing.assert_allclose(report['objects'][0]['bounds'], expected, rtol=0, atol=ATOL)
    apply_request = {'previewId': measured['id'], 'expectedRevision': project['currentRevision']}
    assert request(client, 'POST', path + '/operations/apply', expected=422, json=apply_request)['code'] == 'MEASUREMENT_ONLY'
    assert request(client, 'GET', path) == project and request(client, 'GET', path + '/history') == history and _assets(app) == baseline

    move = _command(project, 'solid-move', {'offset': [30, 0, 0]}, operation='move')
    moved = _run(app, client, request(client, 'POST', queue, expected=202, json=move))
    new = request(client, 'POST', path + '/operations/apply', json={**apply_request, 'previewId': moved['id']})
    obj, = project['scene']['objects']
    shifted, = new['scene']['objects']
    assert shifted['matrix'] != obj['matrix'] and all(shifted[k] == obj[k] for k in ('geometryRevision', 'solidRevision'))
    stale = request(client, 'GET', '/jobs/' + measured['id'])['result']
    assert stale['stale'] and stale['measurements'] == report
    assert request(client, 'POST', queue, expected=409, json=_command(project, 'old-revision'))['code'] == 'STALE_PROJECT_REVISION'


@pytest.fixture
def valid_projection(tmp_path):
    h = Harness(tmp_path)
    scene = h.import_file(CYLINDER)
    base = {k: v for k, v in scene.items() if k != '_files'}
    result = _measure(h, base)
    expected = solid_measurement.binding(base, {'source': 'user', 'parameters': _params(base['objects'][0]),
                                               'selections': [select(base['objects'][0])]})
    solid_measurement.check_output(base, result, expected)
    return base, result, expected


@pytest.mark.parametrize('mutation', ['method', 'matrix', 'mesh-revision', 'solid-revision', 'plate', 'object', 'type', 'nan', 'extent', 'scene', 'files'])
def test_publication_refuses_unbound_or_invalid_measurements(valid_projection, mutation):
    base, result, expected = valid_projection
    report = result['measurements']
    item, = report['objects']
    if mutation == 'method':
        report['method'] = 'orderedMesh'
    elif mutation == 'matrix':
        item['matrix'] = [float(v) for v in item['matrix']]
        item['matrix'][3] += 1
    elif mutation in {'mesh-revision', 'solid-revision'}:
        item['geometryRevision' if mutation == 'mesh-revision' else 'solidRevision'] = 'f' * 64
    elif mutation in {'object', 'plate'}:
        item['objectId' if mutation == 'object' else 'plate'] = 'different'
    elif mutation == 'type':
        item['dimensions'][0] = True
    elif mutation == 'nan':
        item['bounds'][1][0] = float('nan')
    elif mutation == 'extent':
        item['bounds'][1][0] += 1
    elif mutation == 'scene':
        result['objects'][0]['name'] = 'Injected edit'
    else:
        result['_files'] = {'test-staged': 'unexpected.bin'}
    with pytest.raises(ApiError, match='did not match') as exc:
        solid_measurement.check_output(base, result, expected)
    assert exc.value.code == 'INVALID_OUTPUT'


def test_worker_fault_never_registers_staged_asset(saved, monkeypatch):
    app, client, path, project = saved
    count = _assets(app)

    def forged(data, work, _checkpoint, **limits):
        assert limits == {'timeout': 25, 'max_memory': 1536 * 1024**2}
        base, cmd = data['scene'], data['command']
        bound = solid_measurement.binding(base, cmd)
        out = work / 'out'
        out.mkdir()
        (out / 'staged.json').write_text('{}', encoding='utf-8')
        item = {**bound, 'surface': 'brep', 'family': 'capped-cylinder', 'bounds': [[-16, -23, 8], [24, 17, 43]], 'dimensions': [40, 40, 35]}
        payload = deepcopy(base) | {'_files': {'fixture-staged': 'staged.json'}, 'changes': [], 'diagnostics': [],
                                    'invalidated': [], 'measurements': {'mode': MODE, 'method': 'occt-brep-optimal-v1', 'objects': [item]}}
        return payload, out

    monkeypatch.setattr(studio_domain, 'compute', forged)
    failed = _run(app, client, request(client, 'POST', path + '/operations/preview', expected=202,
                                     json=_command(project, 'invalid-output')), expected='failed')
    assert failed['result'] is None and failed['error']['code'] == 'INVALID_OUTPUT'
    assert _assets(app) == count and request(client, 'GET', path) == project
