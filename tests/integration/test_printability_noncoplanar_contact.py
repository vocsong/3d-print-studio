"""Real selected-plate receipts for noncoplanar contact within one saved mesh."""

from time import monotonic

import numpy as np
import pytest

from services.api.domain import printability
from services.workers.mesh_review_limits import MAX_COMPONENT_DETAILS, MAX_TRIANGLES
from test_mesh_placed_noncoplanar import _A, _CROSS, _EDGE_CHORD, _TOUCH
from test_printability_contact import _project, _stl
from test_printability_jobs import _execute, _import, _post, studio as studio
from test_printability_placed_coplanar import _IDENTITY, _PLACED, _shift
from test_printability_placed_coplanar import _project as _placed_project
from test_printability_placed_crossing import _project as _transverse_project
from test_printability_placed_crossing import _witnesses
from test_printability_placed_noncoplanar import _assert_read_only, _snapshot
from test_studio import preview, request

_FIELD = 'noncoplanarContact'
_EXISTING = {'surfaceCrossing': 'crossing', 'coplanarContact': 'contact', 'coplanarOverlap': 'overlap'}
_COPLANAR_EDGE = ((1, 0, 0), (3, 0, 0), (2, -1, 0))
_COPLANAR_AREA = ((1, 1, 0), (2, 1, 0), (1, 2, 0))
_A0, _A1 = _A[:2]
_B1, _B2 = _EDGE_CHORD[1:]
# Fixture proof: f:0--f:2--f:3--f:1 is one edge-connected component, but
# f:0/f:1 have disjoint welded indices and meet along (1,1,0)--(2,1,0).
_FOLDED = (_A, _EDGE_CHORD, (_A0, _A1, _B2), (_A1, _B2, _B1))
_HINGE = (_A1, _A0, (0, 0, 2))
_CORNER = (_A0, (-1, 0, 1), (0, -1, 1))


def _finding(obj, state, broad, exact, **extra):
    return {'state': state, 'geometryRevision': obj['geometryRevision'], 'broadSteps': broad, 'testedPairs': exact, **extra}


def _contact(obj, kind, *, broad=1, exact=1, faces=(0, 1), ids=(0, 1)):
    return _finding(obj, 'contact', broad, exact, contactKind=kind, faceIndices=list(faces), componentIndices=list(ids))


def _existing_hit(obj, field, *, faces=(0, 1), tested=1):
    finding = {'state': _EXISTING[field], 'geometryRevision': obj['geometryRevision'],
               'testedPairs': tested, 'faceIndices': list(faces)}
    if field == 'coplanarContact':
        finding.update(contactKind='segment', componentIndices=list(faces))  # These coupons use only singletons.
    return finding


def _review(app, client, project, *, plate=None, profile=None, queued=None, stale=False):
    plate = project['scene']['plates'][0] if plate is None else plate
    pending = queued if queued is not None else _post(client, project, plate=plate['id'], profile=profile)
    job = _execute(app, client, pending)
    assert job['state'] == 'completed', job
    report = job['result']
    assert report['method'] == 'mesh-detail-v2' and report['stale'] is stale
    assert report['binding'] == {'projectId': project['id'], 'revision': project['currentRevision'],
                                 'plate': plate['id'], 'profile': profile}
    assert [row['objectId'] for row in report['objects']] == [
        obj['objectId'] for obj in project['scene']['objects'] if obj['objectId'] in plate['objectIds']
    ]
    return report


def _component(obj, triangles):
    lo, hi = obj['bounds']
    return {'id': 'c:0', 'triangles': triangles, 'boundsMm': {'min': lo, 'max': hi}}


def _assert_folded(obj, item):
    assert obj['geometryReport']['triangles'] == 4 and obj['geometryReport']['degenerateFaces'] == 0
    assert item['componentCount'] == 1 and item['components'] == [_component(obj, 4)]
    finding = item[_FIELD]
    # Every slab pair overlaps, but only f:0/f:1 may reach the exact test.
    assert 1 <= finding['broadSteps'] <= 6
    assert finding == _contact(obj, 'segment', broad=finding['broadSteps'], ids=(0, 0))


@pytest.mark.parametrize(('other', 'kind', 'sizes', 'tested', 'existing'), [
    pytest.param(_TOUCH, 'point', [1, 1], 1, None, id='closed-chord-endpoints'),
    pytest.param(_EDGE_CHORD, 'segment', [1, 1], 1, None, id='boundary-edge-through-open-chord'),
    pytest.param(_HINGE, None, [2], 0, None, id='welded-hinge'),
    pytest.param(_CORNER, None, [1, 1], 0, None, id='welded-corner-across-components'),
    pytest.param(_CROSS, None, [1, 1], 1, 'surfaceCrossing', id='strict-crossing'),
    pytest.param(_COPLANAR_EDGE, None, [1, 1], 1, 'coplanarContact', id='coplanar-segment'),
    pytest.param(_COPLANAR_AREA, None, [1, 1], 1, 'coplanarOverlap', id='coplanar-area'),
])
def test_real_noncoplanar_contact_distinguishes_touches_welds_and_other_relations(studio, other, kind, sizes, tested, existing):
    app, client = studio
    project = _project(app, client, _A, other)
    obj, = project['scene']['objects']
    before = _snapshot(app)
    item, = _review(app, client, project)['objects']
    assert item['componentCount'] == len(sizes)
    assert [(row['id'], row['triangles']) for row in item['components']] == [(f'c:{i}', size) for i, size in enumerate(sizes)]
    assert item[_FIELD] == (_contact(obj, kind) if kind else _finding(obj, 'unconfirmed', 1, tested))
    for field in _EXISTING:
        if field == existing:
            assert item[field] == _existing_hit(obj, field)
        else:
            assert item[field]['state'] == 'unconfirmed'
    _assert_read_only(app, client, project, before)


def test_different_face_pairs_can_witness_all_four_local_relations(studio):
    app, client = studio
    # Disjoint X windows. Crossing and both coplanar pairs precede the only contact.
    triangles = [face for i, other in enumerate((_CROSS, _COPLANAR_EDGE, _COPLANAR_AREA, _EDGE_CHORD))
                 for face in (_shift(_A, 8 * i, 0), _shift(other, 8 * i, 0))]
    project = _project(app, client, *triangles)
    obj, = project['scene']['objects']
    before = _snapshot(app)
    item, = _review(app, client, project)['objects']
    assert item[_FIELD] == _contact(obj, 'segment', broad=4, exact=4, faces=(6, 7), ids=(6, 7))
    for i, field in enumerate(_EXISTING):
        assert item[field] == _existing_hit(obj, field, faces=(2 * i, 2 * i + 1), tested=i + 1)
    _assert_read_only(app, client, project, before)


def test_review_scopes_same_mesh_contact_to_selected_plate_and_keeps_profile_binding(studio, monkeypatch):
    app, client = studio
    # First plate has a point between two placements of shared bytes, not within either mesh.
    first = _transverse_project(app, client, tip=131.5)
    _import(app, client, _stl(_FOLDED), projectId=first['id'])
    project = request(client, 'GET', '/projects/' + first['id'])
    plate, other_plate = project['scene']['plates']
    a, b, folded = project['scene']['objects']
    assert a['geometryRevision'] == b['geometryRevision'] and a['objectId'] != b['objectId']
    before = _snapshot(app)
    report = _review(app, client, project, plate=plate)
    assert report['placedNoncoplanarContact'] == {
        'state': 'contact', 'broadSteps': 1, 'testedPairs': 1, 'contactKind': 'point', 'witnesses': _witnesses(first),
    }
    for obj, item in zip((a, b), report['objects'], strict=True):
        assert item[_FIELD] == _finding(obj, 'unconfirmed', 0, 0)

    selection = {'engine': 'bambu', 'id': 'fixture', 'profileHash': '1' * 64}
    hints = {'outerWallWidthMm': 0.42, 'firstLayerHeightMm': 0.2, 'supportsEnabled': False}

    def verified_projection(_config, ref):
        assert ref == selection
        return 'PLA', hints, None  # Exercise the real queue and worker without installed presets or a slicer.

    monkeypatch.setattr(printability, 'printability_profile', verified_projection)
    report = _review(app, client, project, plate=other_plate, profile=selection)
    assert report['hints'] == hints and report['profileNote'] is None
    item, = report['objects']
    _assert_folded(folded, item)
    _assert_read_only(app, client, project, before)


@pytest.mark.parametrize(('op', 'parameters'), [
    pytest.param('rotate', {'degrees': [20, -31, 12]}, id='rotate'),
    pytest.param('move', {'offset': [6, 0, 2]}, id='move'),
])
def test_folded_contact_survives_placement_but_the_queued_old_report_is_stale(studio, op, parameters):
    app, client = studio
    project = _project(app, client, *_FOLDED)
    obj, = project['scene']['objects']
    draft = _execute(app, client, preview(client, project, op, parameters))
    assert draft['state'] == 'completed', draft
    queued = _post(client, project)
    placed = request(client, 'POST', '/projects/' + project['id'] + '/operations/apply',
                     json={'expectedRevision': project['currentRevision'], 'previewId': draft['result']['previewId']})
    moved, = placed['scene']['objects']
    assert (project['currentRevision'], placed['currentRevision']) == (1, 2)
    for key in ('objectId', 'meshAssetId', 'geometryRevision'):
        assert moved[key] == obj[key]
    assert moved['matrix'] != obj['matrix'] and moved['bounds'] != obj['bounds']

    before = _snapshot(app)
    old, = _review(app, client, project, queued=queued, stale=True)['objects']
    current, = _review(app, client, placed)['objects']
    _assert_folded(obj, old)
    _assert_folded(moved, current)
    assert old[_FIELD] == current[_FIELD] and old['components'] != current['components']
    _assert_read_only(app, client, placed, before)


def test_witness_keeps_hidden_component_indices_in_face_order(studio):
    app, client = studio
    offset = MAX_COMPONENT_DETAILS + 2
    distant = [_shift(_A, 8 * i, 0) for i in range(1, offset + 1)]
    flap = (_A0, _A[2], (-4, 0, 0))  # Welds to A, not to the preceding f:35.
    project = _project(app, client, *distant, flap, _EDGE_CHORD, _A)
    obj, = project['scene']['objects']
    before = _snapshot(app)
    item, = _review(app, client, project)['objects']
    assert item['componentCount'] == offset + 2 and len(item['components']) == MAX_COMPONENT_DETAILS
    assert [row['id'] for row in item['components']] == [f'c:{i}' for i in range(MAX_COMPONENT_DETAILS)]
    # A comes last in storage, but its component starts at the flap. Neither row is displayed.
    assert item[_FIELD] == _contact(obj, 'segment', broad=2, faces=(offset + 1, offset + 2), ids=(offset + 1, offset))
    _assert_read_only(app, client, project, before)


def _reject_worker_output(app, client, project, monkeypatch, mutate):
    before = _snapshot(app)
    compute = printability.compute
    mutated = False

    def forged(*args, **limits):
        nonlocal mutated
        result, out = compute(*args, **limits)
        assert list(out.iterdir()) == [out / 'result.json']
        item, = result['objects']
        mutate(item)
        mutated = True
        return result, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert mutated and job['state'] == 'failed' and job['result'] is None, job
    assert job['error']['code'] == 'INVALID_OUTPUT', job
    _assert_read_only(app, client, project, before)


@pytest.mark.parametrize('change', [
    pytest.param(None, id='missing-fresh-field'),
    pytest.param({'geometryRevision': '0' * 64}, id='wrong-digest-echo'),
    pytest.param({'extra': True}, id='unknown-field'),
    pytest.param({'state': 'overlap'}, id='unknown-state'),
    pytest.param({'contactKind': 'area'}, id='unknown-kind'),
    pytest.param({'faceIndices': [0, 2]}, id='face-range'),
    pytest.param({'faceIndices': [1, 0], 'componentIndices': [1, 0]}, id='face-order'),
    pytest.param({'componentIndices': [0, 2]}, id='component-range'),
    pytest.param({'componentIndices': [1, 0]}, id='incorrect-singleton-correspondence'),
    pytest.param({'broadSteps': True}, id='boolean-work'),
    pytest.param({'broadSteps': 2}, id='more-than-possible-pairs'),
    pytest.param({'broadSteps': 0}, id='exact-exceeds-broad'),
    pytest.param({'testedPairs': 0}, id='hit-without-exact-work'),
    pytest.param({'reason': 'broad-budget'}, id='forged-broad-budget'),
    pytest.param({'reason': 'exact-budget'}, id='forged-exact-budget'),
    pytest.param({'reason': 'triangle-budget'}, id='unknown-reason'),
    *(pytest.param(field, id=f'contradicts-{field}') for field in _EXISTING),
])
def test_forged_noncoplanar_receipt_cannot_publish(studio, monkeypatch, change):
    app, client = studio
    project = _project(app, client, _A, _EDGE_CHORD)
    obj, = project['scene']['objects']

    def mutate(item):
        assert item[_FIELD] == _contact(obj, 'segment')
        if change is None:
            del item[_FIELD]
        elif isinstance(change, str):
            # A well-shaped existing witness, but on the exact same face pair.
            item[change] = _existing_hit(obj, change)
        elif 'reason' in change:
            item[_FIELD] = _finding(obj, 'incomplete', 1, 1, **change)
        else:
            item[_FIELD].update(change)

    _reject_worker_output(app, client, project, monkeypatch, mutate)


def test_forged_noncoplanar_receipt_cannot_reverse_singleton_component_order(studio, monkeypatch):
    app, client = studio
    # f:0, f:1, and f:4 form c:0 in a distant X window. f:2 and f:3
    # touch along a segment without welding, making them c:1 and c:2.
    first, middle, last = (_shift(face, 8, 0) for face in (_A, *_FOLDED[2:]))
    project = _project(app, client, first, middle, _A, _EDGE_CHORD, last)
    obj, = project['scene']['objects']
    assert obj['geometryReport']['triangles'] == 5 and obj['geometryReport']['degenerateFaces'] == 0

    def mutate(item):
        assert item['componentCount'] == 3
        assert [(row['id'], row['triangles']) for row in item['components']] == [('c:0', 3), ('c:1', 1), ('c:2', 1)]
        finding = item[_FIELD]
        assert finding == _contact(obj, 'segment', faces=(2, 3), ids=(1, 2))
        # f:2 is in c:2's possible range [2, 4], and f:3 in c:1's [1, 3].
        # Together that's impossible: the first (only) face of c:1 must precede c:2's.
        finding['componentIndices'].reverse()

    _reject_worker_output(app, client, project, monkeypatch, mutate)


@pytest.mark.parametrize('change', ['same-component-hit', 'impossible-exact-work'])
def test_forged_receipt_cannot_claim_a_disjoint_pair_in_a_three_face_path(studio, monkeypatch, change):
    app, client = studio
    # Remove B from the folded coupon: f:0--f:1--f:2 is still one component.
    # Both joined edges of f:1 share a vertex, so all three pairs share a
    # welded vertex. The sweep can spend broad steps but no exact work.
    project = _project(app, client, _A, *_FOLDED[2:])
    obj, = project['scene']['objects']

    def mutate(item):
        assert item['componentCount'] == 1 and item['components'] == [_component(obj, 3)]
        assert item[_FIELD] == _finding(obj, 'unconfirmed', 3, 0)
        if change == 'same-component-hit':
            item[_FIELD] = _contact(obj, 'segment', broad=3, faces=(0, 2), ids=(0, 0))
        else:
            item[_FIELD]['testedPairs'] = 1

    _reject_worker_output(app, client, project, monkeypatch, mutate)


def test_parent_deadline_keeps_inventory_and_spends_no_noncoplanar_work(studio, monkeypatch):
    app, client = studio
    project = _project(app, client, *_FOLDED)
    obj, = project['scene']['objects']
    before = _snapshot(app)
    # Expire only the parent's advisory cutoff; don't change the worker or supervisor clock.
    monkeypatch.setattr(printability, 'monotonic', lambda: -100.)
    item, = _review(app, client, project)['objects']
    assert item[_FIELD] == _finding(obj, 'incomplete', 0, 0, reason='deadline')
    assert item['componentCount'] == 1 and item['components'] == [_component(obj, 4)]
    assert item['sectionReview'] == {'state': 'unavailable', 'reason': 'no-profile'}
    _assert_read_only(app, client, project, before)


def _paired_tiles(n):
    # No shared vertices within a tile; disjoint X windows between tiles.
    tiles = np.tile(np.asarray([_A, _COPLANAR_AREA], dtype=np.int32), (n, 1, 1, 1))
    tiles[0, 1] = _COPLANAR_EDGE  # Earlier coplanar contact and overlap both have real witnesses.
    tiles[..., 0] += (np.arange(n) * 8)[:, None, None]
    return tiles.reshape(-1, 3, 3)


def _assert_cutoff(obj, finding, *, broad_cap, exact_cap, cutoff, work):
    broad, tested = finding['broadSteps'], finding['testedPairs']
    assert type(broad) is type(tested) is int and 0 <= tested <= min(broad, exact_cap) and broad <= broad_cap
    if finding['reason'] == 'deadline':
        # The 0.60 s search cutoff may come first on a loaded host.
        assert finding == _finding(obj, 'incomplete', broad, tested, reason='deadline')
    else:
        assert finding == _finding(obj, 'incomplete', *work, reason=cutoff)


def test_noncoplanar_work_is_divided_among_objects_without_losing_earlier_hit(studio):
    app, client = studio
    # One tiny positive, a 250-face welded pile (31,125 slab pairs, no exact tests),
    # and 4,001 eligible coplanar tile pairs. Separate placements cannot meet.
    tiles = _paired_tiles(4_001)
    project = _placed_project(app, client, (_FOLDED, _IDENTITY, 1), ((_A,), _PLACED, 250),
                              (tiles, '1 0 0 0 1 0 0 0 1 0 32 0', 1))
    fold, pile, tiled = project['scene']['objects']
    before = _snapshot(app)
    first, second, third = _review(app, client, project)['objects']
    _assert_folded(fold, first)
    assert second['componentCount'] == 1 and second['components'] == [_component(pile, 250)]
    assert third['componentCount'] == len(tiles) and len(third['components']) == MAX_COMPONENT_DETAILS - 2
    assert second[_FIELD]['testedPairs'] == 0
    _assert_cutoff(pile, second[_FIELD], broad_cap=20_000, exact_cap=4_000, cutoff='broad-budget', work=(20_000, 0))
    _assert_cutoff(tiled, third[_FIELD], broad_cap=20_000, exact_cap=4_000, cutoff='exact-budget', work=(4_001, 4_000))
    print('NONCOPLANAR_SHARES ' + ' '.join(f"{f['reason']}:{f['broadSteps']}/{f['testedPairs']}" for f in (second[_FIELD], third[_FIELD])))
    _assert_read_only(app, client, project, before)


def test_printability_admission_rejects_60001_placed_triangles_without_queuing(studio):
    app, client = studio
    # Same tiled mesh as the at-cap case, plus one face. Import real geometry,
    # but admission must refuse it before a review job exists.
    faces = _paired_tiles(30_001)[:60_001]
    pid = _import(app, client, _stl(faces))['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    obj, = project['scene']['objects']
    plate, = project['scene']['plates']
    assert plate['objectIds'] == [obj['objectId']] and obj['geometryReport']['triangles'] == 60_001
    before = _snapshot(app)
    assert _post(client, project, expected=413)['code'] == 'PRINTABILITY_LIMIT'
    with app.state.db.read() as conn:
        assert conn.execute("SELECT COUNT(*) FROM jobs WHERE kind='printability'").fetchone()[0] == 0
    _assert_read_only(app, client, project, before)


def test_60000_face_single_mesh_keeps_inventory_and_coplanar_hits_at_cutoff(studio):
    app, client = studio
    pid = _import(app, client, _stl(_paired_tiles(MAX_TRIANGLES // 2)))['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    obj, = project['scene']['objects']
    assert obj['geometryReport']['triangles'] == 60_000
    before = _snapshot(app)
    start = monotonic()
    item, = _review(app, client, project)['objects']
    elapsed = monotonic() - start
    assert item['componentCount'] == 60_000 and len(item['components']) == MAX_COMPONENT_DETAILS
    assert all(row['triangles'] == 1 for row in item['components'])
    assert item['coplanarContact'] == _existing_hit(obj, 'coplanarContact')
    assert item['coplanarOverlap'] == _existing_hit(obj, 'coplanarOverlap', faces=(2, 3), tested=2)
    finding = item[_FIELD]
    # The 12,001st candidate is counted in the broad pass before the exact cap stops it.
    _assert_cutoff(obj, finding, broad_cap=60_000, exact_cap=12_000, cutoff='exact-budget', work=(12_001, 12_000))
    print(f"NONCOPLANAR_LOAD faces=60000 components={item['componentCount']} review_s={elapsed:.3f} "
          f"reason={finding['reason']} broad={finding['broadSteps']} tested={finding['testedPairs']}")
    _assert_read_only(app, client, project, before)
