"""Real selected-plate receipts for exact crossings between two placed instances."""

import io
import zipfile
from time import monotonic

import numpy as np
import pytest

from services.api.domain import printability
from services.workers.geometry._three_mf import CORE, MODEL_PART, MREL, REL
from services.workers.mesh_review_limits import (
    MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS, MAX_TRIANGLES,
)
from test_printability_jobs import _execute, _inventory, _post, studio as studio
from test_printability_mesh import _asset
from test_studio import preview, request

_TRIANGLE = ((0, 0, 0), (2, -1, 0), (2, 1, 0))


def _fixture_3mf(tip):
    # Reuse one stored open triangle as two distinct instances. The first lies in
    # z=10; the second is mirrored, scaled on X and rotated into y=128. Their
    # interior chords are (128, 130) and (tip - 1.5, tip) on the line y=128,z=10.
    vertices = ''.join(f'<vertex x="{x}" y="{y}" z="{z}"/>' for x, y, z in _TRIANGLE)
    mesh = f'<mesh><vertices>{vertices}</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh>'
    items = '<item objectid="1" transform="1 0 0 0 1 0 0 0 1 128 128 10"/>'
    if tip is not None:
        items += f'<item objectid="1" transform="-.75 0 0 0 0 1 0 -1 0 {tip} 128 10"/>'
    model = (f'<model xmlns="{CORE}" unit="millimeter"><resources><object id="1" name="Sheet">{mesh}</object>'
             f'</resources><build>{items}</build></model>')
    raw = io.BytesIO()
    with zipfile.ZipFile(raw, 'w') as archive:
        archive.writestr('_rels/.rels', f'<Relationships xmlns="{REL}"><Relationship Id="m" Type="{MREL}" '
                         f'Target="/{MODEL_PART}"/></Relationships>')
        archive.writestr(MODEL_PART, model)
    return raw.getvalue()


def _project(app, client, tip=131):
    pending = request(client, 'POST', '/imports', expected=202,
                      files={'file': ('placed-fixture.3mf', _fixture_3mf(tip), 'application/octet-stream')})
    job = _execute(app, client, pending)
    assert job['state'] == 'completed', job
    return request(client, 'GET', '/projects/' + job['result']['projectId'])


def _witnesses(project):
    return [{key: obj[key] for key in ('objectId', 'geometryRevision')} | {'faceIndex': 0}
            for obj in project['scene']['objects']]


@pytest.mark.parametrize(('tip', 'expected', 'tested'), [
    pytest.param(131, 'crossing', 1, id='interior-crossing'),
    pytest.param(131.5, 'unconfirmed', 1, id='endpoint-touch'),
    pytest.param(133, 'unconfirmed', 0, id='separated'),
    pytest.param(None, 'not-applicable', 0, id='single-object'),
])
def test_real_placed_crossing_distinguishes_cross_touch_and_separation(studio, tip, expected, tested):
    app, client = studio
    project = _project(app, client, tip)
    saved = project['scene']['objects']
    assert len(saved) == (1 if tip is None else 2)
    if tip is not None:
        first, second = saved
        assert first['objectId'] != second['objectId'] and first['geometryRevision'] == second['geometryRevision']
        assert first['meshAssetId'] == second['meshAssetId'] and first['matrix'] != second['matrix']
    before = _inventory(app)
    pending = _post(client, project)
    job = _execute(app, client, pending)
    assert job['state'] == 'completed', job
    result = job['result']
    assert result['stale'] is False and result['binding'] == {
        'projectId': project['id'], 'revision': 1, 'plate': project['scene']['plates'][0]['id'], 'profile': None,
    }
    expected_finding = {'state': expected, 'broadSteps': tested, 'testedPairs': tested}
    if expected == 'crossing':
        expected_finding['witnesses'] = _witnesses(project)
    assert result['placedCrossing'] == expected_finding
    for item in result['objects']:
        assert item['componentCount'] == 1
        assert all(item[name]['state'] == 'unconfirmed' for name in ('surfaceCrossing', 'coplanarOverlap', 'coplanarContact'))
    assert _inventory(app) == before and request(client, 'GET', '/projects/' + project['id']) == project
    assert request(client, 'GET', '/jobs/' + job['id']) == job
    with app.state.db.read() as conn:
        assert conn.execute('SELECT count(*) FROM print_intents').fetchone()[0] == 0
        assert conn.execute('SELECT count(*) FROM print_attempts').fetchone()[0] == 0


def test_placed_crossing_holds_old_placement_but_never_marks_it_current_after_move(studio):
    app, client = studio
    project = _project(app, client)
    draft = _execute(app, client, preview(client, project, 'move', {'offset': [-8, 0, 0]}))['result']
    old_job = _post(client, project)
    moved = request(client, 'POST', '/projects/' + project['id'] + '/operations/apply',
                    json={'expectedRevision': 1, 'previewId': draft['previewId']})
    assert moved['currentRevision'] == 2 and _witnesses(project) == _witnesses(moved)
    assert moved['scene']['objects'][0]['matrix'] != project['scene']['objects'][0]['matrix']
    inventory = _inventory(app)
    old = _execute(app, client, old_job)['result']
    now = _execute(app, client, _post(client, moved))['result']
    assert old['stale'] is True and old['binding']['revision'] == 1
    assert old['placedCrossing'] == {'state': 'crossing', 'broadSteps': 1, 'testedPairs': 1, 'witnesses': _witnesses(project)}
    assert now['stale'] is False and now['binding']['revision'] == 2
    assert now['placedCrossing'] == {'state': 'unconfirmed', 'broadSteps': 0, 'testedPairs': 0}
    assert _inventory(app) == inventory and request(client, 'GET', '/projects/' + project['id']) == moved


def test_exhausted_parent_deadline_withholds_only_advisory_searches(studio, monkeypatch):
    app, client = studio
    project = _project(app, client)
    monkeypatch.setattr(printability, 'monotonic', lambda: -100.)
    receipt = _execute(app, client, _post(client, project))['result']
    assert receipt['placedCrossing'] == {'state': 'incomplete', 'reason': 'deadline', 'broadSteps': 0, 'testedPairs': 0}
    assert [obj['componentCount'] for obj in receipt['objects']] == [1, 1]


@pytest.mark.parametrize('change', ['missing', 'unselected', 'same-instance', 'geometry', 'range', 'order', 'zero-test', 'bogus-budget'])
def test_placed_witness_validation_refuses_inconsistent_child_receipts(studio, monkeypatch, change):
    app, client = studio
    project = _project(app, client)
    before = _inventory(app)
    compute = printability.compute

    def forged(*args, **kwargs):
        result, out = compute(*args, **kwargs)
        finding = result['placedCrossing']
        assert finding['state'] == 'crossing' and finding['witnesses'] == _witnesses(project)
        a, b = finding['witnesses']
        if change == 'missing':
            result.pop('placedCrossing')
        elif change == 'unselected':
            b['objectId'] = 'outside-this-plate'
        elif change == 'same-instance':
            finding['witnesses'] = [a, dict(a)]
        elif change == 'geometry':
            b['geometryRevision'] = 'f' * 64
        elif change == 'range':
            b['faceIndex'] = 1
        elif change == 'order':
            finding['witnesses'].reverse()
        elif change == 'zero-test':
            finding['testedPairs'] = 0
        elif change == 'bogus-budget':
            result['placedCrossing'] = {'state': 'incomplete', 'reason': 'exact-budget', 'broadSteps': 1, 'testedPairs': 1}
        return result, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'failed' and job['error']['code'] == 'INVALID_OUTPUT'
    assert job['result'] is None and _inventory(app) == before


def test_placed_counter_limits_count_only_pairs_from_distinct_instances():
    objects = [{'objectId': str(i), 'geometryRevision': 'synthetic'} for i in range(2)]
    valid = printability._valid_placed_crossing
    broad, exact = MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS
    assert valid({'state': 'not-applicable', 'broadSteps': 0, 'testedPairs': 0}, objects[:1], [60_000])
    assert not valid({'state': 'not-applicable', 'broadSteps': 0, 'testedPairs': 0}, objects, [1, 1])
    assert not valid({'state': 'unconfirmed', 'broadSteps': True, 'testedPairs': 0}, objects, [1, 1])
    assert not valid({'state': 'unconfirmed', 'broadSteps': 1, 'testedPairs': False}, objects, [1, 1])
    assert not valid({'state': 'unconfirmed', 'broadSteps': 2, 'testedPairs': 2}, objects, [1, 1])
    assert not valid({'state': 'unconfirmed', 'broadSteps': 1, 'testedPairs': 2}, objects, [1, 2])
    exact_stop = {'state': 'incomplete', 'reason': 'exact-budget', 'broadSteps': exact + 1, 'testedPairs': exact}
    assert valid(exact_stop, objects, [1, exact + 1])
    assert not valid(exact_stop, objects, [1, exact])
    assert not valid({**exact_stop, 'broadSteps': exact}, objects, [1, exact + 1])
    broad_stop = {'state': 'incomplete', 'reason': 'broad-budget', 'broadSteps': broad, 'testedPairs': 0}
    assert not valid(broad_stop, objects, [100, broad // 100])
    assert valid(broad_stop, objects, [100, broad // 100 + 1])


def test_placed_budget_keeps_complete_inventory_at_worker_plate_limit(tmp_path):
    triangles = np.broadcast_to(_TRIANGLE, (MAX_TRIANGLES // 2, 3, 3))
    obj, paths = _asset(tmp_path, 'first', triangles)
    same_placement = {**obj, 'objectId': 'separate-instance'}
    work = tmp_path / 'review'
    work.mkdir()
    start = monotonic()
    report, out = printability.compute(
        {'kind': 'printability', 'objects': [obj, same_placement], 'assets': {key: str(path) for key, path in paths.items()},
         'hints': None, 'crossingDeadline': start + 12}, work, lambda: None, timeout=15, max_memory=512 * 1024**2,
    )
    assert list(out.iterdir()) == [out / 'result.json']
    assert len(report['objects']) == 2
    for item in report['objects']:
        assert item['componentCount'] == 1 and item['components'][0]['triangles'] == MAX_TRIANGLES // 2
        assert item['surfaceCrossing']['state'] == 'incomplete'
        assert item['coplanarOverlap']['state'] == 'overlap' and item['coplanarContact']['state'] == 'unconfirmed'
    finding = report['placedCrossing']
    assert finding['state'] == 'incomplete' and finding['reason'] in ('exact-budget', 'deadline')
    assert 0 <= finding['testedPairs'] <= finding['broadSteps'] <= MAX_PLACED_CROSSING_SLAB_STEPS
    assert finding['testedPairs'] <= MAX_PLACED_CROSSING_TESTS and 'witnesses' not in finding
    if finding['reason'] == 'exact-budget':
        assert (finding['broadSteps'], finding['testedPairs']) == (MAX_PLACED_CROSSING_TESTS + 1, MAX_PLACED_CROSSING_TESTS)
    assert printability._valid_placed_crossing(finding, [obj, same_placement], [MAX_TRIANGLES // 2] * 2)
    print(f"PLACED_LOAD faces={MAX_TRIANGLES} worker_s={monotonic()-start:.3f} reason={finding['reason']} "
          f"broad={finding['broadSteps']} exact={finding['testedPairs']}")
