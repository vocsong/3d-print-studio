"""Bound coplanar contact witnesses from a real printability child to original face ordinals."""

from time import monotonic

import numpy as np
import pytest
import trimesh

from services.api.domain import printability
from services.workers.geometry._printability import inspect_plate
from services.workers.mesh_review_limits import MAX_COMPONENT_DETAILS, MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS, MAX_TRIANGLES
from test_printability_jobs import _execute, _import, _inventory, _post, studio as studio
from test_printability_mesh import _asset
from test_studio import preview, request

FIRST = [(0, 2, 4), (8, 2, 4), (0, 10, 4)]
SECOND = {
    'point': [(4, 2, 4), (3, -2, 4), (5, -2, 4)],
    'segment': [(2, 2, 4), (6, 2, 4), (4, -2, 4)],
    'seam': [(8, 2, 4), (0, 2, 4), (4, -2, 4)],
    'gap': [(2, float(np.nextafter(np.float32(2), np.float32(0))), 4),
            (6, float(np.nextafter(np.float32(2), np.float32(0))), 4), (4, -2, 4)],
    'off-plane': [(4, 2, 4), (3, -2, 5), (5, -2, 5)],
    'overlap': [(1, 3, 4), (5, 3, 4), (1, 7, 4)],
}


def _stl(triangles):
    vertices = np.asarray(triangles).reshape(-1, 3)
    return trimesh.Trimesh(vertices=vertices, faces=np.arange(len(vertices)).reshape(-1, 3), process=False).export(file_type='stl')


def _project(app, client, *triangles):
    ident = _import(app, client, _stl(triangles))['projectId']
    return request(client, 'GET', '/projects/' + ident)


def _witness(obj, kind, faces=(0, 1), ids=(0, 1)):
    return {'state': 'contact', 'geometryRevision': obj['geometryRevision'], 'testedPairs': 1,
            'faceIndices': list(faces), 'componentIndices': list(ids), 'contactKind': kind}


@pytest.mark.parametrize('kind', SECOND)
def test_real_contact_report_separates_boundaries_from_seams_overlap_and_gaps(studio, kind):
    app, client = studio
    project = _project(app, client, FIRST, SECOND[kind])
    saved, = project['scene']['objects']
    originals = _inventory(app)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'completed', job
    result = job['result']
    report, = result['objects']
    assert report['objectId'] == saved['objectId']
    assert report['componentCount'] == (1 if kind == 'seam' else 2)
    finding = report['coplanarContact']
    if kind in ('point', 'segment'):
        assert finding == _witness(saved, kind)
    else:
        assert finding == {'state': 'unconfirmed', 'geometryRevision': saved['geometryRevision'],
                           'testedPairs': int(kind in ('overlap', 'off-plane'))}
    assert report['coplanarOverlap']['state'] == ('overlap' if kind == 'overlap' else 'unconfirmed')
    assert report['surfaceCrossing']['state'] == 'unconfirmed'
    assert result['binding']['revision'] == 1 and result['stale'] is False
    assert request(client, 'GET', '/projects/' + project['id']) == project and _inventory(app) == originals


def test_capped_inventory_does_not_hide_contact_witness_or_reorder_after_placement(studio):
    app, client = studio
    distant = np.array(FIRST, dtype=np.float32)[None, :, :].repeat(34, axis=0)
    distant[..., 0] += (np.arange(1, 35) * 16)[:, None]
    project = _project(app, client, *distant, FIRST, SECOND['point'])
    path = '/projects/' + project['id']
    original, = project['scene']['objects']
    # Let the old queued review run across the explicit placement commit.
    draft = _execute(app, client, preview(client, project, 'rotate', {'degrees': [20, -31, 12]}))['result']
    old_review = _post(client, project)
    placed = request(client, 'POST', path + '/operations/apply', json={'expectedRevision': 1, 'previewId': draft['previewId']})
    old_result = _execute(app, client, old_review)['result']
    new_result = _execute(app, client, _post(client, placed))['result']
    assert old_result['stale'] is True and new_result['stale'] is False
    assert placed['scene']['objects'][0]['geometryRevision'] == original['geometryRevision']
    for version in (old_result, new_result):
        report, = version['objects']
        assert report['componentCount'] == 36 and len(report['components']) == MAX_COMPONENT_DETAILS
        assert report['coplanarContact'] == _witness(original, 'point', faces=(34, 35), ids=(34, 35))
    assert old_result['objects'][0]['components'] != new_result['objects'][0]['components']


@pytest.mark.parametrize('change', ['missing', 'geometry', 'kind', 'same-component', 'component-range', 'component-order',
                                    'component-bool', 'face-order', 'over-counter', 'zero-counter', 'field',
                                    'impossible-budget', 'witness-without-hit'])
def test_malformed_contact_receipt_cannot_publish(studio, monkeypatch, change):
    app, client = studio
    project = _project(app, client, FIRST, SECOND['segment'])
    saved, = project['scene']['objects']
    originals = _inventory(app)
    compute = printability.compute

    def forged(*args, **kwargs):
        result, out = compute(*args, **kwargs)
        item, = result['objects']
        finding = item['coplanarContact']
        assert finding == _witness(saved, 'segment')
        if change == 'missing':
            item.pop('coplanarContact')
        elif change == 'geometry':
            finding['geometryRevision'] = '0' * 64
        elif change == 'kind':
            finding['contactKind'] = 'overlap'
        elif change == 'same-component':
            finding['componentIndices'] = [0, 0]
        elif change == 'component-range':
            finding['componentIndices'] = [0, 2]
        elif change == 'component-order':
            finding['componentIndices'] = [1, 0]
        elif change == 'component-bool':
            finding['componentIndices'] = [False, 1]
        elif change == 'face-order':
            finding['faceIndices'] = [1, 0]
        elif change == 'over-counter':
            finding['testedPairs'] = 2
        elif change == 'zero-counter':
            finding['testedPairs'] = 0
        elif change == 'field':
            finding['unsupported'] = True
        elif change == 'impossible-budget':
            item['coplanarContact'] = {k: finding[k] for k in ('geometryRevision', 'testedPairs')}
            item['coplanarContact'].update(state='incomplete', reason='broad-budget')
        elif change == 'witness-without-hit':
            finding['state'] = 'unconfirmed'
        return result, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'failed' and job['error']['code'] == 'INVALID_OUTPUT' and job['result'] is None
    assert _inventory(app) == originals


def test_contact_rejects_impossible_singleton_witness(studio, monkeypatch):
    app, client = studio
    isolated = np.asarray(FIRST) + (40, 0, 0)
    project = _project(app, client, isolated, FIRST, SECOND['seam'])
    saved, = project['scene']['objects']
    original = _inventory(app)
    compute = printability.compute

    def forged(*args, **kwargs):
        output, out = compute(*args, **kwargs)
        item, = output['objects']
        assert [row['triangles'] for row in item['components']] == [1, 2]
        assert item['coplanarContact']['state'] == 'unconfirmed'
        # The child claims c:0 contains f:2, but its singleton is necessarily f:0.
        item['coplanarContact'] = _witness(saved, 'segment', faces=(1, 2), ids=(1, 0))
        return output, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'failed' and job['error']['code'] == 'INVALID_OUTPUT'
    assert job['result'] is None and _inventory(app) == original


def test_singleton_component_can_begin_after_an_earlier_multiface_component(studio):
    app, client = studio
    point = [(4, -2, 4), (3, -5, 4), (5, -5, 4)]
    project = _project(app, client, FIRST, SECOND['seam'], point)
    saved, = project['scene']['objects']
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'completed', job
    item, = job['result']['objects']
    assert [row['triangles'] for row in item['components']] == [2, 1]
    assert item['coplanarContact'] == _witness(saved, 'point', faces=(1, 2), ids=(0, 1))


def test_contact_counters_exclude_pairs_that_cannot_use_distinct_components():
    limits = MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS
    source = {'geometryRevision': 'fixture'}
    base = {'geometryRevision': 'fixture', 'state': 'unconfirmed', 'testedPairs': 0}
    assert printability._valid_contact({'componentCount': 1, 'components': [{'triangles': 22}], 'coplanarContact': base},
                                       source, 22, limits)
    item = {'componentCount': 2, 'components': [{'triangles': 21}, {'triangles': 1}], 'coplanarContact': {**base, 'testedPairs': 21}}
    assert printability._valid_contact(item, source, 22, limits)
    item['coplanarContact']['testedPairs'] = 22
    assert not printability._valid_contact(item, source, 22, limits)
    # 32 singletons and two hidden groups of 2 and 3 maximize the distinct-component pairs on 37 faces.
    item = {'componentCount': 34, 'components': [{'triangles': 1}] * 32, 'coplanarContact': {**base, 'testedPairs': 662}}
    assert printability._valid_contact(item, source, 37, limits)
    item['coplanarContact']['testedPairs'] += 1
    assert not printability._valid_contact(item, source, 37, limits)


def test_contact_does_not_compare_separately_placed_objects_and_can_report_timeout(tmp_path):
    one, a = _asset(tmp_path, 'first', np.array([FIRST]))
    two, b = _asset(tmp_path, 'second', np.array([SECOND['point']]))
    for obj, item in zip((one, two), inspect_plate([one, two], {**a, **b}, None)['objects']):
        assert item['coplanarContact'] == {'state': 'unconfirmed', 'geometryRevision': obj['geometryRevision'], 'testedPairs': 0}
    both, paths = _asset(tmp_path, 'together', np.array([FIRST, SECOND['point']]))
    item, = inspect_plate([both], paths, None, crossing_deadline=monotonic() - 1)['objects']
    assert item['coplanarContact'] == {'state': 'incomplete', 'geometryRevision': both['geometryRevision'],
                                      'testedPairs': 0, 'reason': 'deadline'}
    assert item['componentCount'] == 2


def test_contact_budget_keeps_inventory_on_full_plate(tmp_path):
    # 30,000 isolated cells. Each pair overlaps in positive area, so none
    # is a boundary-only witness and the independent budget stops the search.
    count = MAX_TRIANGLES // 2
    corners = np.array([FIRST, SECOND['overlap']])
    cells = np.broadcast_to(corners, (count, *corners.shape)).copy()
    cells[..., 0] += (np.arange(count) * 16)[:, None, None]
    obj, paths = _asset(tmp_path, 'contact-load', cells.reshape(-1, 3, 3))
    work = tmp_path / 'review'
    work.mkdir()
    start = monotonic()
    output, out = printability.compute(
        {'kind': 'printability', 'objects': [obj], 'assets': {key: str(path) for key, path in paths.items()},
         'hints': None, 'crossingDeadline': start + 12}, work, lambda: None, timeout=15, max_memory=512 * 1024**2,
    )
    assert list(out.iterdir()) == [out / 'result.json']
    item, = output['objects']
    assert item['componentCount'] == MAX_TRIANGLES and len(item['components']) == MAX_COMPONENT_DETAILS
    assert item['coplanarOverlap']['state'] == 'overlap'
    finding = item['coplanarContact']
    assert finding['state'] == 'incomplete' and finding['reason'] in ('exact-budget', 'deadline')
    assert finding['geometryRevision'] == obj['geometryRevision'] and 'faceIndices' not in finding
    assert 0 <= finding['testedPairs'] <= MAX_CONTACT_TESTS
    if finding['reason'] == 'exact-budget':
        assert finding['testedPairs'] == MAX_CONTACT_TESTS
    print(f"CONTACT_LOAD faces={MAX_TRIANGLES} components={item['componentCount']} worker_s={monotonic()-start:.3f} "
          f"contact={finding['reason']} tested={finding['testedPairs']}")
