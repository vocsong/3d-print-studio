"""Real selected-plate mesh-detail receipts for coplanarity between saved instances."""

import io
import zipfile

import pytest

from services.api.domain import printability
from services.workers.geometry._three_mf import CORE, MODEL_PART, MREL, REL
from test_printability_jobs import _execute, _inventory, _post, studio as studio
from test_printability_placed_crossing import _project as _transverse_project
from test_printability_placed_crossing import _witnesses
from test_studio import preview, request

_A = ((4, 0, 0), (0, 4, 0), (0, 0, 0))  # In XY: x >= 0, y >= 0, x + y <= 4.
_B = ((8, 0, 2), (10, 0, 2), (8, 1, 2))  # Different stored mesh, initially on another plane.
_PLACED = '1 0 0 0 1 0 0 0 1 128 128 10'
_IDENTITY = '1 0 0 0 1 0 0 0 1 0 0 0'
_OVERLAP = (138, 129, 8)
_POINT = (142, 128, 8)
_SEGMENT = (136, 129, 8)
_SEPARATED = (145, 136, 8)


def _project(app, client, *placements):
    # Separate mesh resources in one build, preserving the XML face order in each STL.
    resources, items = [], []
    for index, (triangles, transform, copies) in enumerate(placements, 1):
        vertices = ''.join(f'<vertex x="{x}" y="{y}" z="{z}"/>' for face in triangles for x, y, z in face)
        faces = ''.join(f'<triangle v1="{i}" v2="{i + 1}" v3="{i + 2}"/>' * copies
                        for i in range(0, 3 * len(triangles), 3))
        resources.append(f'<object id="{index}" name="Sheet {index}"><mesh><vertices>{vertices}</vertices>'
                         f'<triangles>{faces}</triangles></mesh></object>')
        items.append(f'<item objectid="{index}" transform="{transform}"/>')
    model = (f'<model xmlns="{CORE}" unit="millimeter"><resources>{"".join(resources)}</resources>'
             f'<build>{"".join(items)}</build></model>')
    raw = io.BytesIO()
    with zipfile.ZipFile(raw, 'w') as archive:
        archive.writestr('_rels/.rels', f'<Relationships xmlns="{REL}"><Relationship Id="m" Type="{MREL}" '
                         f'Target="/{MODEL_PART}"/></Relationships>')
        archive.writestr(MODEL_PART, model)
    pending = request(client, 'POST', '/imports', expected=202,
                      files={'file': ('placed-coplanar.3mf', raw.getvalue(), 'application/octet-stream')})
    job = _execute(app, client, pending)
    assert job['state'] == 'completed', job
    return request(client, 'GET', '/projects/' + job['result']['projectId'])


def _coupon(app, client, offset=_OVERLAP):
    items = [((_A,), _PLACED, 1)]
    if offset is not None:
        # Mirror X and scale Y only on B. At z=10 relative to A's XY origin:
        # overlap contains (1.5, 1.25); point touches (4, 0); segment shares x=0, 1<=y<=3.
        x, y, z = offset
        items.append(((_B,), f'-1 0 0 0 2 0 0 0 1 {x} {y} {z}', 1))
    return _project(app, client, *items)


def _finding(state, broad, exact, **extra):
    return {'state': state, 'broadSteps': broad, 'testedPairs': exact, **extra}


def _review(app, client, project, *, queued=None, stale=False):
    job = _execute(app, client, queued if queued is not None else _post(client, project))
    assert job['state'] == 'completed', job
    report = job['result']
    assert report['method'] == 'mesh-detail-v2' and report['stale'] is stale
    assert report['binding'] == {'projectId': project['id'], 'revision': project['currentRevision'],
                                 'plate': project['scene']['plates'][0]['id'], 'profile': None}
    assert [row['objectId'] for row in report['objects']] == [obj['objectId'] for obj in project['scene']['objects']]
    return report


def _assert_unchanged(app, client, project, before):
    assert _inventory(app) == before and request(client, 'GET', '/projects/' + project['id']) == project
    with app.state.db.read() as conn:
        assert conn.execute('SELECT count(*) FROM print_intents').fetchone()[0] == 0
        assert conn.execute('SELECT count(*) FROM print_attempts').fetchone()[0] == 0


@pytest.mark.parametrize(('offset', 'state', 'contact', 'tested'), [
    pytest.param(_OVERLAP, 'overlap', None, 1, id='independent-placed-overlap'),
    pytest.param(_POINT, 'contact', 'point', 1, id='point-only'),
    pytest.param(_SEGMENT, 'contact', 'segment', 1, id='segment-only'),
    pytest.param(_SEPARATED, 'unconfirmed', None, 0, id='separated-in-plane'),
    pytest.param(None, 'not-applicable', None, 0, id='one-object'),
])
def test_placed_coplanar_reports_only_the_placed_relation(studio, offset, state, contact, tested):
    app, client = studio
    project = _coupon(app, client, offset)
    saved = project['scene']['objects']
    assert len(saved) == (1 if offset is None else 2)
    if offset is not None:
        first, second = saved
        for key in ('objectId', 'meshAssetId', 'geometryRevision', 'matrix'):
            assert first[key] != second[key]
    before = _inventory(app)
    report = _review(app, client, project)
    expected = _finding(state, tested, tested)
    if state in ('overlap', 'contact'):
        expected['witnesses'] = _witnesses(project)
    if contact is not None:
        expected['contactKind'] = contact
    assert report['placedCoplanar'] == expected
    assert report['placedCrossing'] == _finding('not-applicable' if offset is None else 'unconfirmed', tested, tested)
    for item in report['objects']:
        assert item['componentCount'] == 1 and item['components'][0]['triangles'] == 1
        assert all(item[key]['state'] == 'unconfirmed' for key in ('surfaceCrossing', 'coplanarOverlap', 'coplanarContact'))
    _assert_unchanged(app, client, project, before)


def test_placed_coplanar_does_not_relabel_a_real_transverse_crossing(studio):
    app, client = studio
    project = _transverse_project(app, client)
    before = _inventory(app)
    report = _review(app, client, project)
    assert report['placedCrossing'] == _finding('crossing', 1, 1, witnesses=_witnesses(project))
    assert report['placedCoplanar'] == _finding('unconfirmed', 1, 1)
    _assert_unchanged(app, client, project, before)


def _shift(face, dx, dy):
    return tuple((x + dx, y + dy, z) for x, y, z in face)


def test_placed_coplanar_keeps_first_sweep_hit_even_with_a_later_overlap(studio):
    app, client = studio
    # The X sweep has two eligible cross-instance windows. The first is a point
    # (A face 1 vs B face 0), then an area (A face 0 vs B face 1) at larger X.
    point = ((4, 0, 0), (6, 0, 0), (6, 2, 0))
    area = ((17, 1, 0), (18, 1, 0), (17, 2, 0))
    project = _project(app, client, ((_shift(_A, 16, 0), _A), _PLACED, 1), ((point, area), _PLACED, 1))
    witnesses = _witnesses(project)
    witnesses[0]['faceIndex'] = 1
    report = _review(app, client, project)
    assert report['placedCoplanar'] == _finding('contact', 1, 1, witnesses=witnesses, contactKind='point')


def test_placed_coplanar_old_witness_is_stale_after_a_move_without_mesh_changes(studio):
    app, client = studio
    project = _coupon(app, client)
    draft = _execute(app, client, preview(client, project, 'move', {'offset': [-16, 0, 0]}))
    assert draft['state'] == 'completed', draft
    queued = _post(client, project)
    moved = request(client, 'POST', '/projects/' + project['id'] + '/operations/apply',
                    json={'expectedRevision': project['currentRevision'], 'previewId': draft['result']['previewId']})
    assert (project['currentRevision'], moved['currentRevision']) == (1, 2)
    old_objects, new_objects = project['scene']['objects'], moved['scene']['objects']
    assert _witnesses(project) == _witnesses(moved)
    assert [obj['meshAssetId'] for obj in old_objects] == [obj['meshAssetId'] for obj in new_objects]
    assert old_objects[0]['matrix'] != new_objects[0]['matrix'] and old_objects[1]['matrix'] == new_objects[1]['matrix']
    before = _inventory(app)
    old = _review(app, client, project, queued=queued, stale=True)
    current = _review(app, client, moved)
    assert old['placedCoplanar'] == _finding('overlap', 1, 1, witnesses=_witnesses(project))
    assert current['placedCoplanar'] == _finding('unconfirmed', 0, 0)
    _assert_unchanged(app, client, moved, before)


def test_placed_coplanar_respects_the_parent_deadline_without_losing_inventory(studio, monkeypatch):
    app, client = studio
    project = _coupon(app, client)
    before = _inventory(app)
    # Expire only the parent's absolute search cutoff; the child and supervisor clocks are real.
    monkeypatch.setattr(printability, 'monotonic', lambda: -100.)
    report = _review(app, client, project)
    assert report['placedCoplanar'] == report['placedCrossing'] == _finding('incomplete', 0, 0, reason='deadline')
    assert [item['components'][0]['triangles'] for item in report['objects']] == [1, 1]
    _assert_unchanged(app, client, project, before)


def test_placed_coplanar_broad_budget_does_not_require_full_aabb_candidates(studio):
    app, client = studio
    # Diagonally opposite XY blocks: on X or Y, 2 * 174**2 cross-instance
    # slab pairs; on both axes together, none. Every face is on the same plane.
    project = _project(app, client, ((_A, _shift(_A, 16, 16)), _PLACED, 174),
                       ((_shift(_A, 0, 16), _shift(_A, 16, 0)), _PLACED, 174))
    report = _review(app, client, project)
    assert report['placedCoplanar'] == _finding('incomplete', 60_000, 0, reason='broad-budget')


def test_invalid_fresh_placed_coplanar_output_fails_after_real_compute(studio, monkeypatch):
    app, client = studio
    project = _coupon(app, client, _SEGMENT)
    before = _inventory(app)
    expected = _finding('contact', 1, 1, witnesses=_witnesses(project), contactKind='segment')
    compute = printability.compute
    # Reuse the saved coupon, not a canned output. Every mutation follows a fresh worker run.
    for change in ('missing', 'extra-field', 'contact-kind', 'unknown-instance', 'same-instance', 'digest',
                   'ordinal', 'order', 'bool-counter', 'too-many-pairs', 'false-budget'):
        mutated = False

        def forged(*args, **kwargs):
            nonlocal mutated
            result, out = compute(*args, **kwargs)
            finding = result['placedCoplanar']
            assert finding == expected
            a, b = finding['witnesses']
            if change == 'missing':
                result.pop('placedCoplanar')
            elif change == 'extra-field':
                b['meshAssetId'] = project['scene']['objects'][1]['meshAssetId']
            elif change == 'contact-kind':
                finding['contactKind'] = 'area'
            elif change == 'unknown-instance':
                b['objectId'] = 'outside-this-plate'
            elif change == 'same-instance':
                finding['witnesses'][1] = dict(a)
            elif change == 'digest':
                b['geometryRevision'] = a['geometryRevision']
            elif change == 'ordinal':
                b['faceIndex'] = 1  # The saved B has exactly one face.
            elif change == 'order':
                finding['witnesses'].reverse()
            elif change == 'bool-counter':
                finding['testedPairs'] = True
            elif change == 'too-many-pairs':
                finding['broadSteps'] = 2  # Only one distinct-instance pair exists.
            elif change == 'false-budget':
                result['placedCoplanar'] = _finding('incomplete', 1, 1, reason='exact-budget')
            mutated = True
            return result, out

        with monkeypatch.context() as patch:
            patch.setattr(printability, 'compute', forged)
            job = _execute(app, client, _post(client, project))
        assert mutated and job['state'] == 'failed' and job['result'] is None, (change, job)
        assert job['error']['code'] == 'INVALID_OUTPUT', (change, job)
        _assert_unchanged(app, client, project, before)


def test_placed_coplanar_exact_cap_at_60000_faces_preserves_inventory(studio):
    app, client = studio
    # Every cross-instance XY box overlaps on [3, 4]^2, and the faces are
    # coplanar. A has x+y <= 4, B has x+y >= 6: no area or boundary contact.
    # Keep the inner side small so this stresses the pair cap, not lattice setup per candidate.
    miss = ((3, 3, 0), (5, 3, 0), (3, 5, 0))
    counts = (59_936, 64)
    project = _project(app, client, ((_A,), _IDENTITY, counts[0]), ((miss,), _IDENTITY, counts[1]))
    saved = project['scene']['objects']
    assert tuple(obj['geometryReport']['triangles'] for obj in saved) == counts
    before = _inventory(app)
    report = _review(app, client, project)
    # The pending 12,001st full-box candidate spends a broad step, not an exact test.
    assert report['placedCoplanar'] == _finding('incomplete', 12_001, 12_000, reason='exact-budget')
    for item, obj, count in zip(report['objects'], saved, counts, strict=True):
        assert item['componentCount'] == 1
        lo, hi = obj['bounds']
        assert item['components'] == [{'id': 'c:0', 'triangles': count, 'boundsMm': {'min': lo, 'max': hi}}]
    _assert_unchanged(app, client, project, before)
