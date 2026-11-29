"""A single sampled vertical segment, not a clearance or support verdict."""

import json
import os
import struct
from functools import partial
from hashlib import sha256
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from services.api.adapters.slicers import bambu
from services.api.auth import COOKIE
from services.api.core import utcnow
from services.api.domain import horizontal_review, printability
from services.workers import horizontal_sample
from services.workers.geometry import _printability as review
from services.workers.geometry._core import parse_stl, stl_bytes
from test_printability_jobs import _execute, _import, _inventory, _post, studio as studio
from test_printability_mesh import _asset, _asset_bytes, _box, _must_not_run
from test_studio import preview, request

_BED = {'min': [0, 0, 0], 'max': [256, 256, 256]}
_BOUNDS = [[0, 0, 0], [8, 3, 12]]
_FIELD = 'horizontalCentroidPath'
_COUNTERS = {'examinedFaces', 'startedRays', 'boxVisits', 'exactTests'}

# Original CC0 synthetic STLs (the source receipt calls flat "air"). The second
# digest is the separately qualified ordered STL after Studio normalization.
_FIXTURES = {
    'flat': ('894adb16c7477e9afc49e9060093ef2cbf5c7b99893bbd42e04312ff25716b03',
             '4ddd7a52b37954ebdbfc56aaeef06a0fdc076da802ec25eb720e61b7dc7f6a24', 28),
    'foot': ('9db974d2562130c58cd464b846d149479a5e8f21c880498d5c93b5f16eb3d656',
             '676ff8aaddf4bda5722dc147d8ae4a9730786c392a80f3b07273aa4c31ce5f6b', 28),
    'open': ('89b318fa6f1c4681cf655da7abcb3ded8984888617d579aea7e1df448c46197e',
             '035bbc5842a7d78a4d6d54045ea924d1a85939d941d30497331a47e93ab5e55e', 27),
}


def _original(kind):
    raw = (Path(__file__).parents[1] / 'fixtures' / f'horizontal-face-{kind}.stl').read_bytes()
    assert sha256(raw).hexdigest() == _FIXTURES[kind][0]
    return raw


def _matrix(*, xx=1., tx=0., ty=0., zx=0., tz=0.):
    return [xx, 0., 0., tx, 0., 1., 0., ty, zx, 0., 1., tz, 0., 0., 0., 1.]


def _witness(obj, face):
    return {key: obj[key] for key in ('objectId', 'geometryRevision', 'matrix')} | {'faceIndex': face}


def _assert_path(result, state, faces, *, obj=None, face=None, rays=None, reason=None):
    path = result[_FIELD]
    assert all(_FIELD not in item for item in result['objects'])
    if state == 'unavailable':
        assert path == {'state': state, 'reason': reason}
        return path
    assert path['state'] == state
    keys = {'state', *_COUNTERS}
    assert all(type(path[key]) is int and path[key] >= 0 for key in _COUNTERS)
    assert path['startedRays'] <= path['examinedFaces'] <= faces
    assert path['exactTests'] <= path['boxVisits'] <= path['startedRays'] * (faces - 1)
    if rays is not None:
        assert path['startedRays'] == rays
    if state == 'observed':
        keys.add('witness')
        assert path['witness'] == _witness(obj, face) and type(path['witness']['faceIndex']) is int
        assert struct.pack('<16d', *path['witness']['matrix']) == struct.pack('<16d', *obj['matrix'])
        assert path['examinedFaces'] == face + 1 and path['boxVisits'] >= faces - 1
    elif state == 'unconfirmed':
        assert path['examinedFaces'] == faces and path['exactTests'] >= path['startedRays']
    elif state == 'incomplete':
        keys.add('reason')
        assert path['reason'] == reason
    assert set(path) == keys
    return path


def _direct_model(tmp_path, kind, placement=None):
    if kind == 'convex':
        obj, paths = _asset(tmp_path, kind, _box())
        faces = 12
    else:
        _, canonical, faces = _FIXTURES[kind]
        obj, paths = _asset_bytes(tmp_path, kind, stl_bytes(parse_stl(_original(kind), 'mm')))
        assert obj['geometryRevision'] == canonical
    return {**obj, 'matrix': placement if placement is not None else _matrix()}, paths, faces


def _direct_review(objects, paths):
    # In-process inspection with a synthetic bed; no API, profile or supervisor proof.
    return review.inspect_plate(objects, paths, None, bed_reference=_BED)


@pytest.mark.parametrize(('kind', 'placement', 'state', 'face', 'rays', 'reason'), [
    ('flat', _matrix(xx=-1., tx=10.), 'observed', 20, 1, None),
    # All three float-placed roof Z values round to 4, but exact Z values differ.
    ('flat', _matrix(zx=2. ** -56), 'unconfirmed', None, 0, None),
    ('flat', _matrix(tz=1.), 'observed', 12, 1, None),
    ('convex', _matrix(), 'unconfirmed', None, 0, None),
    ('convex', _matrix(tz=1.), 'observed', 0, 1, None),
    ('open', _matrix(), 'unavailable', None, None, 'surface-unverified'),
    ('flat', _matrix(tx=249.), 'unavailable', None, None, 'outside-bed'),
], ids=['mirror', 'sub-ulp-tilt', 'lift', 'convex-on-bed', 'convex-lifted', 'open', 'outside-bed'])
def test_direct_centroid_exact_placement_and_eligibility(tmp_path, monkeypatch, kind, placement, state, face, rays, reason):
    monkeypatch.setattr(review, '_sweep', _must_not_run)
    obj, paths, faces = _direct_model(tmp_path, kind, placement)
    result = _direct_review([obj], paths)
    item, = result['objects']
    assert item['componentCount'] == 1 and item['components'][0]['triangles'] == faces
    _assert_path(result, state, faces, obj=obj, face=face, rays=rays, reason=reason)


def test_direct_centroid_declines_extra_placement_even_of_same_asset(tmp_path):
    obj, paths, faces = _direct_model(tmp_path, 'flat')
    other = {**obj, 'objectId': 'second-instance', 'matrix': _matrix(tx=30.)}
    result = _direct_review([obj, other], paths)
    assert [item['componentCount'] for item in result['objects']] == [1, 1]
    _assert_path(result, 'unavailable', faces, reason='multi-object-plate')


def test_direct_centroid_box_limit_preserves_earlier_cues(tmp_path, monkeypatch):
    obj, paths, faces = _direct_model(tmp_path, 'flat')
    baseline = _direct_review([obj], paths)
    _assert_path(baseline, 'observed', faces, obj=obj, face=20, rays=1)
    # Tighten only this direct search's budget, not the other worker passes.
    monkeypatch.setattr(horizontal_sample, 'search', partial(horizontal_sample.search, max_boxes=1))
    bounded = _direct_review([obj], paths)
    path = _assert_path(bounded, 'incomplete', faces, reason='box-budget', rays=1)
    assert path['boxVisits'] == 1
    assert {k: v for k, v in bounded.items() if k != _FIELD} == {k: v for k, v in baseline.items() if k != _FIELD}


_PINNED_PRESETS = pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1',
                                    reason='opt in to read the verified installed presets only')


@pytest.fixture
def stock_pla(studio, monkeypatch):
    _, client = studio
    monkeypatch.setattr(bambu, 'invoke', _must_not_run)
    stock, = (p for p in request(client, 'GET', '/profiles') if p['id'] == 'bambu-p2s-04-pla-standard')
    assert stock['engine'] == 'bambu' and stock['material'] == 'PLA' and stock['buildEnvelopeMm'] == _BED
    resolve = printability.printability_profile

    def without_section_solver(config, reference):
        # Resolve the installed profile normally. Withhold only the unrelated
        # contour prerequisite so the real child never invokes Manifold.slice.
        material, hints, bed = resolve(config, reference)
        assert material == 'PLA' and bed == _BED and hints is not None
        return material, {**hints, 'outerWallWidthMm': None}, bed

    monkeypatch.setattr(printability, 'printability_profile', without_section_solver)
    return {key: stock[key] for key in ('engine', 'id', 'profileHash')}


@pytest.fixture
def synthetic_profile(monkeypatch):
    """Portable parent/replay cases stub only the approved profile projection."""
    reference = {'id': 'fixture-nominal-bed', 'engine': 'bambu', 'profileHash': 'a' * 64}

    def resolve(_config, selected):
        assert selected == reference
        return 'PLA', None, _BED

    monkeypatch.setattr(printability, 'printability_profile', resolve)
    monkeypatch.setattr(bambu, 'invoke', _must_not_run)
    return reference


def _saved_plate(app, client, kind='flat'):
    pid = _import(app, client, _original(kind))['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    obj, = project['scene']['objects']
    plate, = project['scene']['plates']
    _, canonical, faces = _FIXTURES[kind]
    assert plate['objectIds'] == [obj['objectId']]
    assert obj['matrix'] == _matrix() and obj['bounds'] == _BOUNDS
    assert obj['geometryRevision'] == canonical and obj['geometryReport']['triangles'] == faces
    with app.state.db.read() as conn:
        scope, = conn.execute('SELECT workspace_id FROM projects WHERE id=?', (pid,)).fetchone()
        assert app.state.assets.get(scope, obj['meshAssetId'], conn)['sha256'] == canonical
    return project, obj


def _inventory_with_intents(app):
    with app.state.db.read() as conn:
        intents, = conn.execute('SELECT COUNT(*) FROM print_intents').fetchone()
    return _inventory(app) | {'print_intents': intents}


def _finished(app, client, job):
    finished = _execute(app, client, job)
    assert finished['state'] == 'completed', finished
    return finished['result']


def _assert_binding(result, project, profile, *, stale=False):
    assert result['binding'] == {'projectId': project['id'], 'revision': project['currentRevision'],
                                 'plate': project['scene']['plates'][0]['id'], 'profile': profile}
    assert result['stale'] is stale


@_PINNED_PRESETS
@pytest.mark.parametrize(('kind', 'state', 'rays'), [('flat', 'observed', 1), ('foot', 'unconfirmed', 2)])
def test_supervised_centroid_equal_bounds_on_pinned_pla(studio, stock_pla, kind, state, rays):
    app, client = studio
    project, obj = _saved_plate(app, client, kind)
    url = '/projects/' + project['id']
    before = _inventory_with_intents(app)
    job = _post(client, project, profile=stock_pla)
    result = _finished(app, client, job)
    _assert_binding(result, project, stock_pla)
    item, = result['objects']
    assert obj['geometryReport']['watertight'] and item['aboveFirstLayerCount'] == 0
    assert item['sectionReview'] == {'state': 'unavailable', 'reason': 'unsupported-width'}
    assert item['components'] == [{'id': 'c:0', 'triangles': 28,
                                   'boundsMm': {'min': _BOUNDS[0], 'max': _BOUNDS[1]}}]
    assert _inventory_with_intents(app) == before and request(client, 'GET', url) == project
    assert sha256(app.state.assets.blob(obj['geometryRevision']).read_bytes()).hexdigest() == obj['geometryRevision']
    _assert_path(result, state, 28, obj=obj, face=20, rays=rays)
    assert result['bedReference'] == _BED

    if kind == 'flat':
        with app.state.db.tx() as conn:
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('other-centroid', 'Other fixture', utcnow()))
            password_hash, = conn.execute('SELECT password_hash FROM owners').fetchone()
            conn.execute('INSERT INTO owners VALUES (?,?,?,?)', ('other-centroid', 'other-centroid', password_hash, utcnow()))
        other = TestClient(app, cookies={COOKIE: app.state.auth.issue('other-centroid')})
        try:
            assert _post(other, project, expected=404, profile=stock_pla)['code'] == 'PROJECT_NOT_FOUND'
            assert request(other, 'GET', '/jobs/' + job['id'], expected=404)['code'] == 'JOB_NOT_FOUND'
        finally:
            other.close()


@_PINNED_PRESETS
def test_supervised_same_digest_move_stales_queued_centroid_witness(studio, stock_pla):
    app, client = studio
    project, original = _saved_plate(app, client)
    url = '/projects/' + project['id']
    draft = _finished(app, client, preview(client, project, 'move', {'offset': [6, 2, 1]}))
    queued = _post(client, project, profile=stock_pla)
    applied = request(client, 'POST', url + '/operations/apply',
                      json={'previewId': draft['previewId'], 'expectedRevision': project['currentRevision']})
    moved, = applied['scene']['objects']
    assert applied['currentRevision'] == project['currentRevision'] + 1
    assert moved['objectId'] == original['objectId'] and moved['geometryRevision'] == original['geometryRevision']
    assert moved['matrix'] == _matrix(tx=6., ty=2., tz=1.)
    before = _inventory_with_intents(app)
    stale = _finished(app, client, queued)
    _assert_binding(stale, project, stock_pla, stale=True)
    _assert_path(stale, 'observed', 28, obj=original, face=20, rays=1)
    current = _finished(app, client, _post(client, applied, profile=stock_pla))
    _assert_binding(current, applied, stock_pla)
    _assert_path(current, 'observed', 28, obj=moved, face=12, rays=1)
    assert current['bedReference'] == stale['bedReference'] == _BED
    assert _inventory_with_intents(app) == before and request(client, 'GET', url) == applied


def test_supervised_centroid_requires_server_bed_and_does_not_backfill_legacy_result(studio):
    app, client = studio
    project, _ = _saved_plate(app, client)
    assert _post(client, project, expected=422, bedReference=_BED)['code'] == 'INVALID_REQUEST'
    before = _inventory_with_intents(app)
    queued = _post(client, project)
    result = _finished(app, client, queued)
    _assert_binding(result, project, None)
    _assert_path(result, 'unavailable', 28, reason='bed-unavailable')
    assert result.get('bedReference') is None and _inventory_with_intents(app) == before

    # Model a previously completed receipt without either new field.
    legacy = {k: v for k, v in result.items() if k not in (_FIELD, 'bedReference')}
    with app.state.db.tx() as conn:
        conn.execute('UPDATE jobs SET result=? WHERE id=?', (json.dumps(legacy), queued['id']))
    assert request(client, 'GET', '/jobs/' + queued['id'])['result'] == legacy


def test_supervised_centroid_rejects_multi_object_plate_before_missing_bed(studio):
    app, client = studio
    project, original = _saved_plate(app, client)
    url = '/projects/' + project['id']
    draft = _finished(app, client, preview(client, project, 'duplicate', {'offset': [30, 0, 0]}))
    applied = request(client, 'POST', url + '/operations/apply',
                      json={'previewId': draft['previewId'], 'expectedRevision': project['currentRevision']})
    plate, = applied['scene']['plates']
    assert len(plate['objectIds']) == 2
    assert {obj['geometryRevision'] for obj in applied['scene']['objects']} == {original['geometryRevision']}
    result = _finished(app, client, _post(client, applied))
    _assert_binding(result, applied, None)
    assert len(result['objects']) == 2
    _assert_path(result, 'unavailable', 28, reason='multi-object-plate')


def test_parent_centroid_replay_deadline_withholds_only_witness(studio, synthetic_profile, monkeypatch):
    app, client = studio
    project, obj = _saved_plate(app, client)
    calls = []

    def expire(triangles, matrix, bed, face_index, *, deadline):
        assert len(triangles) == 28 and bed == _BED and deadline is not None
        calls.append((matrix, face_index))
        return None

    monkeypatch.setattr(horizontal_review.sample, 'replay', expire)
    result = _finished(app, client, _post(client, project, profile=synthetic_profile))
    assert calls == [(obj['matrix'], 20)]
    _assert_binding(result, project, synthetic_profile)
    assert result['bedReference'] == _BED
    _assert_path(result, 'unavailable', 28, reason='replay-deadline')
    item, = result['objects']
    assert item['components'][0]['triangles'] == 28 and item['surfaceCrossing']['state'] == 'unconfirmed'


@pytest.mark.parametrize('mutation', [
    'blocked-face', 'matrix', 'digest', 'impossible-work', 'worker-replay-deadline', 'corrupt-bytes',
])
def test_parent_refuses_forged_horizontal_centroid_receipts(studio, synthetic_profile, tmp_path, monkeypatch, mutation):
    app, client = studio
    project, obj = _saved_plate(app, client, 'foot' if mutation == 'blocked-face' else 'flat')
    replayed = []
    if mutation == 'blocked-face':
        control, paths, faces = _direct_model(tmp_path, 'flat')
        plausible = _assert_path(_direct_review([control], paths), 'observed', faces, obj=control, face=20, rays=1)
        real_replay = horizontal_review.sample.replay

        def record(triangles, matrix, bed, face_index, *, deadline):
            passed = real_replay(triangles, matrix, bed, face_index, deadline=deadline)
            replayed.append((face_index, passed))
            return passed

        monkeypatch.setattr(horizontal_review.sample, 'replay', record)
    compute = printability.compute

    def forge_after_child(data, *args, **limits):
        result, out = compute(data, *args, **limits)
        if mutation == 'blocked-face':
            _assert_path(result, 'unconfirmed', 28, rays=2)
            # Use genuine work counters from the equal-bounds clear control. The
            # replacement witness is in range, horizontal, and bound to this foot.
            # Its segment still hits saved faces, so only geometry can reject it.
            result[_FIELD] = {**plausible, 'witness': _witness(obj, 20)}
        else:
            path = _assert_path(result, 'observed', 28, obj=obj, face=20, rays=1)
            if mutation == 'matrix':
                path['witness']['matrix'][3] = 2. ** -40  # Not the exact saved translation.
            elif mutation == 'digest':
                path['witness']['geometryRevision'] = '0' * 64
            elif mutation == 'impossible-work':
                path['exactTests'] = 28  # One ray cannot test all 28 faces, including its own.
                path['boxVisits'] = max(path['boxVisits'], path['exactTests'])
            elif mutation == 'worker-replay-deadline':
                result[_FIELD] = {'state': 'unavailable', 'reason': 'replay-deadline'}
            elif mutation == 'corrupt-bytes':
                asset = Path(data['assets'][obj['meshAssetId']])
                original = asset.read_bytes()
                assert sha256(original).hexdigest() == obj['geometryRevision']
                # A binary STL attribute byte, not a corner or count. The parent
                # must verify original bytes again, even if the geometry is identical.
                asset.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
        return result, out

    monkeypatch.setattr(printability, 'compute', forge_after_child)
    before = _inventory_with_intents(app)
    job = _execute(app, client, _post(client, project, profile=synthetic_profile))
    assert job['state'] == 'failed' and job['result'] is None, job
    assert job['error']['code'] == ('ASSET_INTEGRITY' if mutation == 'corrupt-bytes' else 'INVALID_OUTPUT')
    if mutation == 'blocked-face':
        assert replayed == [(20, False)]  # Structural validation passed; the actual ray was blocked.
    assert _inventory_with_intents(app) == before
