"""§9.2: read-only planar STEP face inventory and area at the geometry worker boundary."""

import re
from copy import deepcopy
from math import cos, hypot, pi, radians, sin
from pathlib import Path

import cadquery as cq
import numpy as np
import pytest
from test_geometry_edits import Harness, select

from services.workers.geometry import GeometryError, edit_scene
from services.workers.geometry._core import MAX_MM, mesh_asset

CYLINDER = Path(__file__).resolve().parents[1] / 'fixtures' / 'solid-bounds-cylinder.step'
PROJECT, REVISION = 'a1' * 16, 7
PREVIEW = 'b2' * 16
INVENTORY, AREA = 'brepPlanarFaces', 'brepFaceArea'
METHOD = 'occt-brep-planar-v1'
ATOL = 2e-7
RESULT_FIELDS = {'_files', 'changes', 'invalidated', 'diagnostics', 'measurements'}


@pytest.fixture
def cylinder(tmp_path):
    h = Harness(tmp_path)
    return h, h.import_file(CYLINDER)


def _step(h, shape, name):
    path = h.work / f'{name}.step'
    shape.exportStep(str(path), unit='MM', outputUnit='MM')
    return h.import_file(path)


def _area_params(handle, preview=PREVIEW):
    # Only HTTP proves that the preview listed this handle. The worker recomputes the handle.
    return {'mode': AREA, 'inventoryPreviewId': preview, 'faceHandle': handle}


def _measure(h, scene, params=None, *, obj=None, **overrides):
    if obj is None:
        obj = scene['objects'][0]
    h.turn += 1
    command = {
        'operation': 'measure', 'commandId': f'planar-{h.turn}', 'source': 'user',
        'projectId': PROJECT, 'expectedRevision': REVISION, 'selections': [select(obj)],
        'parameters': {'mode': INVENTORY, 'solidRevision': obj.get('solidRevision', '0' * 64)} | (params or {}),
    } | overrides
    base = {k: v for k, v in scene.items() if k not in RESULT_FIELDS}
    before = deepcopy(base)
    out = h.work / str(h.turn)
    result = edit_scene(base, command, h.assets, out)
    assert base == before
    assert {k: v for k, v in result.items() if k not in RESULT_FIELDS} == before
    assert result['changes'] == result['invalidated'] == []
    assert result['_files'] == {}
    assert not any(p.is_file() for p in out.rglob('*'))

    mode = command['parameters']['mode']
    report = result['measurements']
    assert report.keys() == {'mode', 'method', 'objects'}
    assert report['mode'] == mode and report['method'] == METHOD
    row, = report['objects']
    plate, = (p['id'] for p in before['plates'] if obj['objectId'] in p['objectIds'])
    binding = {'projectId': command['projectId'], 'revision': command['expectedRevision'], 'plate': plate, 'surface': 'brep'}
    binding.update({k: obj[k] for k in ('objectId', 'geometryRevision', 'solidRevision', 'matrix')})
    assert {k: row[k] for k in binding} == binding
    fields = {'faces'} if mode == INVENTORY else {'face', 'areaMm2', 'inventoryPreviewId'}
    assert row.keys() == binding.keys() | {'family'} | fields
    if mode == INVENTORY:
        faces = row['faces']
        assert 1 <= len(faces) <= 128
        for face in faces:
            assert face.keys() == {'handle', 'ordinal', 'centroidMm', 'normal', 'innerLoops'}
            assert type(face['ordinal']) is int and face['ordinal'] >= 0
            assert re.fullmatch(rf"bf1:{face['ordinal']}:[0-9a-f]{{64}}", face['handle'])
            assert type(face['innerLoops']) is int and face['innerLoops'] >= 0
        assert len({face['ordinal'] for face in faces}) == len(faces)
        assert len({face['handle'].rsplit(':', 1)[1] for face in faces}) == len(faces)
    return row


def _assert_area(row, family, face, area, preview=PREVIEW):
    assert row['family'] == family
    assert row['face'] == face
    assert row['inventoryPreviewId'] == preview
    assert type(row['areaMm2']) in (int, float)
    assert row['areaMm2'] == pytest.approx(area, abs=ATOL, rel=0)


@pytest.mark.parametrize('placed', [False, True], ids=['identity', 'tilted-reflection-and-scale'])
def test_equal_cylinder_caps_are_distinct_and_area_is_not_ordered_stl(cylinder, placed):
    h, scene = cylinder
    obj, = scene['objects']
    transform = np.eye(4)
    scale = 1.0
    if placed:
        angle, scale = radians(37), 2.25
        c, s = cos(angle), sin(angle)
        # Rotate around X after reflecting local Z, so both cap normals must move and reverse.
        transform[:3, :3] = scale * np.array([[1, 0, 0], [0, c, s], [0, s, -c]])
        transform[:3, 3] = [105, 93, 120]
        scene = h.edit(scene, 'setTransform', {'matrix': transform.ravel().tolist()}, [select(obj)])
        obj, = scene['objects']

    axis = transform[:3, 2] / scale
    inventory = _measure(h, scene)
    assert inventory['family'] == 'capped-cylinder'
    caps = sorted(inventory['faces'], key=lambda face: np.dot(face['centroidMm'], axis))
    assert len(caps) == 2  # The curved wall is never selectable in a planar inventory.
    mesh = mesh_asset(obj, h.assets)
    triangles = mesh.vertices[mesh.faces]
    for face, z, sign in zip(caps, [8, 43], [-1, 1], strict=True):
        assert face['centroidMm'] == pytest.approx((transform @ [4, -3, z, 1])[:3], abs=ATOL, rel=0)
        assert face['normal'] == pytest.approx(sign * axis, abs=ATOL, rel=0)
        assert face['innerLoops'] == 0
        exact = _measure(h, scene, _area_params(face['handle']))
        _assert_area(exact, 'capped-cylinder', face, 400 * pi * scale**2)

        # Select every ordered-STL triangle in this cap, not one representative triangle.
        ids = [f'f:{i}' for i in np.flatnonzero((triangles[:, :, 2] == z).all(axis=1))]
        assert len(ids) > 1
        legacy = h.edit(scene, 'measure', selected=[select(obj, 'face_set', ids)])
        mesh_row, = legacy['measurements']['objects']
        assert mesh_row['surface'] == 'orderedMesh'
        assert mesh_row['selectedAreaMm2'] == pytest.approx(1255.466 * scale**2, abs=.002 * scale**2, rel=0)
        assert exact['areaMm2'] - mesh_row['selectedAreaMm2'] > scale**2


def test_planar_inventory_refuses_an_analytic_extremum_outside_the_mm_limit(cylinder):
    h, scene = cylinder
    original, = scene['objects']
    vertices = mesh_asset(original, h.assets).vertices
    tilt, turn = radians(37), radians(7)
    c, s = cos(tilt), sin(tilt)
    u, v = cos(turn), sin(turn)
    transform = np.eye(4)
    # Turn about local Z, then tilt about Y. Uniform scale makes the STL deficit easy to separate from rounding.
    transform[:3, :3] = 64 * np.array([[c * u, -c * v, s], [v, u, 0], [-s * u, s * v, c]])
    x = transform[0, :3]
    # The furthest cap center in world X plus the X projection of a radius-20 disk in local XY.
    analytic_x = max(x @ [4, -3, z] for z in (8, 43)) + 20 * hypot(*x[:2])
    gap = float(analytic_x - (vertices @ x).max())
    assert gap > .1

    transform[0, 3] = MAX_MM - analytic_x - gap / 2
    scene = h.edit(scene, 'setTransform', {'matrix': transform.ravel().tolist()}, [select(original)])
    assert _measure(h, scene)['family'] == 'capped-cylinder'
    scene = h.edit(scene, 'move', {'offset': [gap, 0, 0]}, [select(scene['objects'][0])])
    obj, = scene['objects']
    assert all(obj[k] == original[k] for k in ('meshAssetId', 'solidAssetId', 'geometryRevision', 'solidRevision'))
    placed = np.array(obj['matrix']).reshape(4, 4)
    world = vertices @ placed[:3, :3].T + placed[:3, 3]
    assert np.abs(world).max() < MAX_MM < analytic_x + placed[0, 3]

    with pytest.raises(GeometryError) as exc:
        _measure(h, scene)
    assert exc.value.code == 'PLANAR_FACE_UNAVAILABLE'


def test_rectangular_opening_is_subtracted_from_face_area_and_centroid(tmp_path):
    h = Harness(tmp_path)
    box = cq.Solid.makeBox(20, 10, 8, (2, 3, 4))
    opening = cq.Solid.makeBox(2, 4, 12, (5, 5, 2))
    scene = _step(h, box.cut(opening), 'rectangle-with-opening')
    row = _measure(h, scene)
    assert row['family'] == 'straight-edged-planar'
    assert sorted(face['ordinal'] for face in row['faces']) == list(range(10))
    assert sorted(face['innerLoops'] for face in row['faces']) == [0] * 8 + [1, 1]
    bottom, top = sorted((f for f in row['faces'] if f['innerLoops']), key=lambda f: f['centroidMm'][2])
    # The off-centre opening shifts both material centroids away from the hole.
    x, y = (200 * np.array([12, 8]) - 8 * np.array([6, 7])) / 192
    for face, z, sign in ((bottom, 4, -1), (top, 12, 1)):
        assert face['centroidMm'] == pytest.approx([x, y, z], abs=ATOL, rel=0)
        assert face['normal'] == pytest.approx([0, 0, sign], abs=ATOL, rel=0)
        _assert_area(_measure(h, scene, _area_params(face['handle'])), 'straight-edged-planar', face, 192)


def test_refetch_of_identical_saved_bytes_keeps_face_handles(cylinder):
    h, scene = cylinder
    inventory = _measure(h, scene)
    refetched = Harness(h.work / 'refetched')
    refetched.work.mkdir()
    for i, (asset, original) in enumerate(h.assets.items()):
        copy = refetched.work / f'fetched-{i}{original.suffix}'
        copy.write_bytes(original.read_bytes())
        refetched.assets[asset] = copy
    snapshot = deepcopy(scene)
    assert _measure(refetched, snapshot, commandId='refetched-list') == inventory
    face = inventory['faces'][0]
    new_preview = 'c3' * 16
    result = _measure(refetched, snapshot, _area_params(face['handle'], new_preview))
    _assert_area(result, 'capped-cylinder', face, 400 * pi, new_preview)
    for asset, original in h.assets.items():
        assert original.read_bytes() == refetched.assets[asset].read_bytes()


@pytest.mark.parametrize('field', ['matrix', 'objectId', 'plate', 'projectId', 'revision'])
def test_handle_cannot_move_to_another_binding_with_the_same_assets(cylinder, field):
    h, scene = cylinder
    original, = scene['objects']
    inventory = _measure(h, scene)
    face = inventory['faces'][0]
    obj, overrides = original, {}
    if field == 'matrix':
        scene = h.edit(scene, 'move', {'offset': [7, -11, 9]}, [select(original)])
        obj, = scene['objects']
    elif field == 'objectId':
        scene = h.edit(scene, 'duplicate', {'offset': [0, 0, 0]}, [select(original)])
        _, obj = scene['objects']  # Isolate occurrence identity even when placements coincide.
    elif field == 'plate':
        scene['plates'][0]['id'] = '2'
    elif field == 'projectId':
        overrides['projectId'] = 'd4' * 16
    else:
        overrides['expectedRevision'] = REVISION + 1

    for key in ('meshAssetId', 'solidAssetId', 'geometryRevision', 'solidRevision'):
        assert obj[key] == original[key]
    current = _measure(h, scene, obj=obj, **overrides)
    assert {key for key in inventory if inventory[key] != current[key]} == {field, 'faces'}
    new_face, = (f for f in current['faces'] if f['ordinal'] == face['ordinal'])
    assert new_face['handle'] != face['handle']
    with pytest.raises(GeometryError):
        _measure(h, scene, _area_params(face['handle']), obj=obj, **overrides)
    _assert_area(_measure(h, scene, _area_params(new_face['handle']), obj=obj, **overrides),
                 'capped-cylinder', new_face, 400 * pi)


@pytest.mark.parametrize('bad', ['ai', 'empty', 'two-objects', 'triangle-set', 'object-with-triangle',
                                 'stale-geometry', 'stale-solid', 'project-id', 'revision'])
def test_both_modes_require_a_saved_user_command_and_one_whole_object(cylinder, bad):
    h, scene = cylinder
    obj, = scene['objects']
    handle = _measure(h, scene)['faces'][0]['handle']
    params, overrides = {}, {}
    if bad == 'ai':
        overrides['source'] = 'ai'
    elif bad == 'empty':
        overrides['selections'] = []
    elif bad == 'two-objects':
        scene = h.edit(scene, 'duplicate', {'offset': [0, 0, 0]}, [select(obj)])
        overrides['selections'] = [select(o) for o in scene['objects']]
    elif bad in {'triangle-set', 'object-with-triangle'}:
        kind = 'face_set' if bad == 'triangle-set' else 'object'
        overrides['selections'] = [select(obj, kind, ['f:0'])]
    elif bad == 'stale-geometry':
        overrides['selections'] = [select(obj) | {'geometryRevision': '0' * 64}]
    elif bad == 'stale-solid':
        params['solidRevision'] = '0' * 64
    elif bad == 'project-id':
        overrides['projectId'] = PROJECT.upper()
    else:
        overrides['expectedRevision'] = str(REVISION)
    for command_params in (params, params | _area_params(handle)):
        with pytest.raises(GeometryError):
            _measure(h, scene, command_params, **overrides)


def test_area_recomputes_the_full_handle_not_just_the_ordinal(cylinder):
    h, scene = cylinder
    first, second = _measure(h, scene)['faces']
    second_digest = second['handle'].rsplit(':', 1)[1]
    for handle in ('f:0', f"bf1:{first['ordinal']}:{second_digest}", f'bf1:4095:{second_digest}'):
        with pytest.raises(GeometryError):
            _measure(h, scene, _area_params(handle))
    with pytest.raises(GeometryError):
        _measure(h, scene, _area_params(first['handle'], PREVIEW.upper()))


@pytest.mark.parametrize('bad', ['shear', 'nonuniform'])
def test_nonsimilarity_placements_are_not_supported(cylinder, bad):
    h, scene = cylinder
    obj, = scene['objects']
    transform = np.eye(4)
    if bad == 'shear':
        transform[0, 1] = .25
    else:
        transform[0, 0] = 2
    scene = h.edit(scene, 'setTransform', {'matrix': transform.ravel().tolist()}, [select(obj)])
    with pytest.raises(GeometryError):
        _measure(h, scene)


@pytest.mark.parametrize('bad', ['changed-mesh', 'changed-brep', 'empty-brep'])
def test_both_modes_recheck_the_paired_asset_bytes(cylinder, bad):
    h, scene = cylinder
    obj, = scene['objects']
    handle = _measure(h, scene)['faces'][0]['handle']
    if bad == 'changed-mesh':
        path = h.assets[obj['meshAssetId']]
        data = bytearray(path.read_bytes())
        data[-1] ^= 1  # Change one STL attribute byte, not the triangles that are measured.
        path.write_bytes(data)
    else:
        path = h.assets[obj['solidAssetId']]
        path.write_bytes(b'' if bad == 'empty-brep' else path.read_bytes() + b'\n')
    for params in (None, _area_params(handle)):
        with pytest.raises(GeometryError):
            _measure(h, scene, params)


def test_valid_brep_with_matching_extents_but_foreign_mesh_is_refused(tmp_path):
    h = Harness(tmp_path)
    box = cq.Solid.makeBox(20, 10, 8)
    cut = box.cut(cq.Solid.makeBox(2, 4, 12, (5, 5, -2)))
    scene = _step(h, cut, 'cut')
    obj, = scene['objects']
    uncut = _step(h, box, 'uncut')
    foreign, = uncut['objects']
    assert _measure(h, scene)['family'] == _measure(h, uncut)['family'] == 'straight-edged-planar'
    assert obj['bounds'] == foreign['bounds'] and obj['geometryRevision'] != foreign['geometryRevision']
    obj.update(solidAssetId=foreign['solidAssetId'], solidRevision=foreign['solidRevision'])
    with pytest.raises(GeometryError):
        _measure(h, scene)


def test_mesh_import_has_no_native_inventory(cylinder):
    h, scene = cylinder
    obj, = scene['objects']
    handle = _measure(h, scene)['faces'][0]['handle']
    mesh = h.import_file(h.assets[obj['meshAssetId']])
    assert mesh['objects'][0]['kind'] == 'mesh'
    for params in ({}, _area_params(handle)):
        with pytest.raises(GeometryError):
            _measure(h, mesh, params | {'solidRevision': obj['solidRevision']})


@pytest.mark.parametrize('family', ['frustum', 'torus'])
def test_unsupported_step_solids_do_not_produce_partial_or_empty_inventories(tmp_path, family):
    shape = cq.Solid.makeCone(20, 12, 35) if family == 'frustum' else cq.Solid.makeTorus(20, 5)
    assert sum(face.geomType() == 'PLANE' for face in shape.Faces()) == (2 if family == 'frustum' else 0)
    h = Harness(tmp_path)
    scene = _step(h, shape, family)
    with pytest.raises(GeometryError):
        _measure(h, scene)


@pytest.mark.parametrize('count', [128, 129])
def test_planar_inventory_limit_refuses_instead_of_truncating(tmp_path, count):
    # Each straight edge produces one side face; the two end faces complete the list.
    prism = cq.Workplane('XY').polygon(count - 2, 60).extrude(10).val()
    assert len(prism.Faces()) == count
    h = Harness(tmp_path)
    scene = _step(h, prism, f'faces-{count}')
    if count == 128:
        row = _measure(h, scene)
        assert row['family'] == 'straight-edged-planar'
        assert sorted(f['ordinal'] for f in row['faces']) == list(range(count))
    else:
        with pytest.raises(GeometryError):
            _measure(h, scene)
