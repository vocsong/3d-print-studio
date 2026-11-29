"""Real selected-plate mesh-detail receipts for noncoplanar contact between placed objects."""

import pytest

from services.api.domain import printability
from test_printability_jobs import _execute, _inventory, _post, studio as studio
from test_printability_placed_coplanar import _A, _IDENTITY, _PLACED, _assert_unchanged, _finding, _review, _shift
from test_printability_placed_coplanar import _OVERLAP as _COPLANAR_OVERLAP
from test_printability_placed_coplanar import _SEGMENT as _COPLANAR_SEGMENT
from test_printability_placed_coplanar import _coupon as _coplanar_coupon
from test_printability_placed_coplanar import _project as _placed_project
from test_printability_placed_crossing import _project as _transverse_project
from test_printability_placed_crossing import _witnesses
from test_studio import preview, request

_FIELD = 'placedNoncoplanarContact'


def _hinge(app, client):
    # A is one open sheet. Only its original f:1 reaches B's X range;
    # its exposed edge is y=128, z=10, x in [128, 132]. B's saved rotation
    # puts it in y=128 with an interior chord at z=10 from x=129 to x=130.
    # B straddles A's plane, but A only meets B's plane on its boundary.
    extension = ((4, 0, 0), (8, 2, 0), (4, 4, 0))
    edge_face = ((0, 0, 0), (4, 0, 0), (4, 4, 0))
    vertical = ((1, -2, 0), (1, 2, 0), (3, 2, 0))
    turned = '1 0 0 0 0 1 0 -1 0 128 128 10'
    return _placed_project(app, client, ((extension, edge_face), _PLACED, 1), ((vertical,), turned, 1))


def _contact(project, kind, *, first_face=0):
    witnesses = _witnesses(project)
    witnesses[0]['faceIndex'] = first_face
    return _finding('contact', 1, 1, witnesses=witnesses, contactKind=kind)


def _assert_components(report, project, counts):
    for item, obj, count in zip(report['objects'], project['scene']['objects'], counts, strict=True):
        assert obj['geometryReport']['triangles'] == count
        assert item['componentCount'] == 1
        lo, hi = obj['bounds']
        assert item['components'] == [{'id': 'c:0', 'triangles': count, 'boundsMm': {'min': lo, 'max': hi}}]


def _asset_files(app):
    root = app.state.assets.root
    return {path.relative_to(root) for path in root.rglob('*') if path.is_file()}


def _snapshot(app):
    return _inventory(app), _asset_files(app)


def _assert_read_only(app, client, project, before):
    inventory, files = before
    _assert_unchanged(app, client, project, inventory)
    assert _asset_files(app) == files  # Includes any unregistered or partial asset files.
    assert not list((app.state.db.root / 'jobs').iterdir())


def test_real_placed_noncoplanar_endpoint_binds_distinct_instances_of_shared_bytes(studio):
    app, client = studio
    # The closed chords from the existing affine fixture meet only at x=130.
    project = _transverse_project(app, client, tip=131.5)
    a, b = project['scene']['objects']
    assert a['objectId'] != b['objectId'] and a['matrix'] != b['matrix']
    assert a['meshAssetId'] == b['meshAssetId'] and a['geometryRevision'] == b['geometryRevision']
    before = _snapshot(app)
    report = _review(app, client, project)
    assert report[_FIELD] == _contact(project, 'point')
    assert report['placedCrossing'] == report['placedCoplanar'] == _finding('unconfirmed', 1, 1)
    _assert_components(report, project, (1, 1))
    _assert_read_only(app, client, project, before)


def test_real_placed_noncoplanar_hinge_keeps_original_face_ordinal_on_open_sheet(studio):
    app, client = studio
    project = _hinge(app, client)
    a, b = project['scene']['objects']
    assert a['geometryReport']['boundaryEdges'] == 4 and b['geometryReport']['boundaryEdges'] == 3
    before = _snapshot(app)
    report = _review(app, client, project)
    assert report[_FIELD] == _contact(project, 'segment', first_face=1)
    assert report['placedCrossing'] == report['placedCoplanar'] == _finding('unconfirmed', 1, 1)
    _assert_components(report, project, (2, 1))
    for item in report['objects']:
        assert all(item[key]['state'] == 'unconfirmed' for key in ('surfaceCrossing', 'coplanarOverlap', 'coplanarContact'))
    _assert_read_only(app, client, project, before)


@pytest.mark.parametrize(('factory', 'placement', 'crossing', 'coplanar', 'tested'), [
    pytest.param(_transverse_project, 131, 'crossing', 'unconfirmed', 1, id='strict-crossing'),
    pytest.param(_coplanar_coupon, _COPLANAR_SEGMENT, 'unconfirmed', 'contact', 1, id='coplanar-segment'),
    pytest.param(_coplanar_coupon, _COPLANAR_OVERLAP, 'unconfirmed', 'overlap', 1, id='coplanar-area'),
    pytest.param(_transverse_project, 133, 'unconfirmed', 'unconfirmed', 0, id='separated'),
    pytest.param(_transverse_project, None, 'not-applicable', 'not-applicable', 0, id='single-object'),
])
def test_placed_noncoplanar_does_not_relabel_other_relations(studio, factory, placement, crossing, coplanar, tested):
    app, client = studio
    project = factory(app, client, placement)
    before = _snapshot(app)
    report = _review(app, client, project)
    assert report['placedCrossing']['state'] == crossing and report['placedCoplanar']['state'] == coplanar
    state = 'not-applicable' if placement is None else 'unconfirmed'
    assert report[_FIELD] == _finding(state, tested, tested)
    _assert_components(report, project, (1,) if placement is None else (1, 1))
    _assert_read_only(app, client, project, before)


def test_placed_noncoplanar_witness_becomes_stale_after_move_with_same_digests(studio):
    app, client = studio
    project = _transverse_project(app, client, tip=131.5)
    draft = _execute(app, client, preview(client, project, 'move', {'offset': [-8, 0, 0]}))
    assert draft['state'] == 'completed', draft
    queued = _post(client, project)
    moved = request(client, 'POST', '/projects/' + project['id'] + '/operations/apply',
                    json={'expectedRevision': project['currentRevision'], 'previewId': draft['result']['previewId']})
    assert (project['currentRevision'], moved['currentRevision']) == (1, 2)
    old_objects, new_objects = project['scene']['objects'], moved['scene']['objects']
    assert _witnesses(project) == _witnesses(moved)
    assert [obj['meshAssetId'] for obj in old_objects] == [obj['meshAssetId'] for obj in new_objects]
    assert old_objects[0]['matrix'] != new_objects[0]['matrix'] and old_objects[1]['matrix'] == new_objects[1]['matrix']
    before = _snapshot(app)
    old = _review(app, client, project, queued=queued, stale=True)
    current = _review(app, client, moved)
    assert old[_FIELD] == _contact(project, 'point')
    assert current[_FIELD] == _finding('unconfirmed', 0, 0)
    _assert_components(old, project, (1, 1))
    _assert_components(current, moved, (1, 1))
    _assert_read_only(app, client, moved, before)


def test_placed_noncoplanar_parent_deadline_keeps_complete_inventory(studio, monkeypatch):
    app, client = studio
    project = _hinge(app, client)
    before = _snapshot(app)
    # Expire the parent's advisory cutoff without changing supervisor or child time.
    monkeypatch.setattr(printability, 'monotonic', lambda: -100.)
    report = _review(app, client, project)
    expired = _finding('incomplete', 0, 0, reason='deadline')
    assert report[_FIELD] == report['placedCrossing'] == report['placedCoplanar'] == expired
    _assert_components(report, project, (2, 1))
    _assert_read_only(app, client, project, before)


def test_invalid_fresh_placed_noncoplanar_output_cannot_publish(studio, monkeypatch):
    app, client = studio
    project = _hinge(app, client)
    before = _snapshot(app)
    expected = _contact(project, 'segment', first_face=1)
    compute = printability.compute
    # Each mutation follows a real worker run. The parent validates the receipt
    # shape and saved references; the real geometry controls above test classification.
    for change in ('missing', 'too-many-pairs', 'false-exact-budget', 'false-broad-budget', 'digest', 'ordinal',
                   'same-instance', 'order', 'contact-kind', 'overlap', 'crossing', 'duplicate-coplanar', 'duplicate-crossing'):
        mutated = False

        def forged(*args, **kwargs):
            nonlocal mutated
            result, out = compute(*args, **kwargs)
            assert list(out.iterdir()) == [out / 'result.json']
            finding = result[_FIELD]
            assert finding == expected
            a, b = finding['witnesses']
            if change == 'missing':
                result.pop(_FIELD)
            elif change == 'too-many-pairs':
                result[_FIELD] = _finding('unconfirmed', 3, 3)  # Only 2 x 1 distinct-instance pairs.
            elif change in ('false-exact-budget', 'false-broad-budget'):
                result[_FIELD] = _finding('incomplete', 2, 1, reason=change.removeprefix('false-'))
            elif change == 'digest':
                b['geometryRevision'] = a['geometryRevision']  # Valid digest, but for the other sheet.
            elif change == 'ordinal':
                b['faceIndex'] = 1  # B has only f:0, even though f:1 exists on A.
            elif change == 'same-instance':
                finding['witnesses'][1] = dict(a)
            elif change == 'order':
                finding['witnesses'].reverse()
            elif change == 'contact-kind':
                finding['contactKind'] = 'area'
            elif change in ('overlap', 'crossing'):
                # Valid shapes for sibling passes are not valid hits in this field.
                result[_FIELD] = _finding(change, 1, 1, witnesses=[a, b])
            elif change == 'duplicate-coplanar':
                result['placedCoplanar'] = dict(finding)
            elif change == 'duplicate-crossing':
                result['placedCrossing'] = _finding('crossing', 1, 1, witnesses=[a, b])
            mutated = True
            return result, out

        with monkeypatch.context() as patch:
            patch.setattr(printability, 'compute', forged)
            job = _execute(app, client, _post(client, project))
        assert mutated and job['state'] == 'failed' and job['result'] is None, (change, job)
        assert job['error']['code'] == 'INVALID_OUTPUT', (change, job)
        _assert_read_only(app, client, project, before)


def test_placed_relations_can_find_different_faces_on_the_same_two_objects(studio):
    app, client = studio
    edge = ((0, 0, 0), (4, 0, 0), (4, 4, 0))
    hinge = ((1, 0, 0), (3, 0, 0), (2, 0, 2))
    inner = ((1, 1, 0), (2, 1, 0), (1, 2, 0))
    through = ((1, 1, 1), (2, 1, -1), (3, 1, 1))
    project = _placed_project(app, client, ((edge, _shift(_A, 16, 0), _shift(_A, 32, 0)), _PLACED, 1),
                              ((hinge, _shift(inner, 16, 0), _shift(through, 32, 0)), _PLACED, 1))
    before = _snapshot(app)
    report = _review(app, client, project)
    expected = [(_FIELD, 'contact', 0), ('placedCoplanar', 'overlap', 1), ('placedCrossing', 'crossing', 2)]
    assert report[_FIELD]['contactKind'] == 'segment'
    for field, state, face in expected:
        assert report[field]['state'] == state
        assert report[field]['witnesses'] == [w | {'faceIndex': face} for w in _witnesses(project)]
    _assert_read_only(app, client, project, before)


def test_placed_noncoplanar_broad_cap_counts_slab_pairs_without_exact_tests(studio):
    app, client = studio
    # On both X and Y the checkerboard has 2 * 174**2 distinct-instance
    # slab pairs, but no full-box pair. The three passes each have a broad cap.
    project = _placed_project(app, client, ((_A, _shift(_A, 16, 16)), _PLACED, 174),
                              ((_shift(_A, 0, 16), _shift(_A, 16, 0)), _PLACED, 174))
    before = _snapshot(app)
    report = _review(app, client, project)
    capped = _finding('incomplete', 60_000, 0, reason='broad-budget')
    assert report[_FIELD] == report['placedCrossing'] == report['placedCoplanar'] == capped
    _assert_read_only(app, client, project, before)


def test_placed_noncoplanar_exact_work_at_60000_faces_keeps_inventory_and_coplanar_hit(studio):
    app, client = studio
    # Every cross-instance box overlaps. The triangles are coplanar with
    # positive area, so the independent coplanar pass finds its first pair,
    # but no candidate is noncoplanar contact. Keep the sweep's inner side small.
    inner = ((1, 1, 0), (2, 1, 0), (1, 2, 0))
    counts = (59_936, 64)
    project = _placed_project(app, client, ((_A,), _IDENTITY, counts[0]), ((inner,), _IDENTITY, counts[1]))
    before = _snapshot(app)
    report = _review(app, client, project)
    assert report['placedCoplanar'] == _finding('overlap', 1, 1, witnesses=_witnesses(project))
    finding = report[_FIELD]
    broad, exact = finding['broadSteps'], finding['testedPairs']
    assert 0 <= exact <= min(broad, 12_000) and broad <= 60_000
    if finding['reason'] == 'deadline':
        # The 0.60 s search share can expire before the cap on a loaded host.
        assert finding == _finding('incomplete', broad, exact, reason='deadline')
    else:
        # The pending 12,001st candidate spends a broad step, not an exact test.
        assert finding == _finding('incomplete', 12_001, 12_000, reason='exact-budget')
    _assert_components(report, project, counts)
    _assert_read_only(app, client, project, before)
