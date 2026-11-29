"""The real mesh review child publishes bound coplanar witnesses, not clearance."""

from time import monotonic

import numpy as np
import pytest
import trimesh

from services.api.domain import printability
from services.workers.geometry._printability import inspect_plate
from services.workers.mesh_review_limits import MAX_COMPONENT_DETAILS, MAX_COPLANAR_TESTS, MAX_TRIANGLES
from test_printability_jobs import _execute, _import, _inventory, _post, studio as studio
from test_printability_mesh import _asset
from test_studio import preview, request


def _overlapping_sheet():
    # At z=4, A is x+y<=4; B starts at (1,1) and spans another 4 mm on each axis.
    # Their intersection is the 2 mm leg triangle at (1,1), entirely off the facet vertices except that corner.
    vertices = [(0, 0, 4), (4, 0, 4), (0, 4, 4), (1, 1, 4), (5, 1, 4), (1, 5, 4)]
    return trimesh.Trimesh(vertices=vertices, faces=[(0, 1, 2), (3, 4, 5)], process=False).export(file_type='stl')


def _project(app, client):
    project = _import(app, client, _overlapping_sheet())['projectId']
    return request(client, 'GET', '/projects/' + project)


def _expected(obj):
    return {'state': 'overlap', 'geometryRevision': obj['geometryRevision'], 'testedPairs': 1, 'faceIndices': [0, 1]}


def test_coplanar_overlap_survives_rigid_placement_but_old_review_is_stale(studio):
    app, client = studio
    project = _project(app, client)
    path = '/projects/' + project['id']
    saved, = project['scene']['objects']
    assert saved['geometryReport']['triangles'] == 2
    inventory = _inventory(app)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'completed', job
    report = job['result']
    item, = report['objects']
    assert item['objectId'] == saved['objectId'] and item['componentCount'] == 2
    assert item['coplanarOverlap'] == _expected(saved)
    assert item['surfaceCrossing']['state'] == 'unconfirmed' and item['sectionReview']['reason'] == 'no-profile'
    assert report['binding'] == {'projectId': project['id'], 'revision': 1, 'plate': project['scene']['plates'][0]['id'], 'profile': None}
    assert report['method'] == 'mesh-detail-v2' and not report['stale']
    assert _inventory(app) == inventory and request(client, 'GET', path) == project

    draft = _execute(app, client, preview(client, project, 'rotate', {'degrees': [33, -18, 9]}))['result']
    queued = _post(client, project)
    updated = request(client, 'POST', path + '/operations/apply', json={'expectedRevision': 1, 'previewId': draft['previewId']})
    placed, = updated['scene']['objects']
    assert updated['currentRevision'] == 2 and placed['matrix'] != saved['matrix']
    assert placed['geometryRevision'] == saved['geometryRevision']
    stale = _execute(app, client, queued)['result']
    assert stale['stale'] is True and stale['binding']['revision'] == 1
    assert stale['objects'][0]['coplanarOverlap'] == _expected(saved)
    current = _execute(app, client, _post(client, updated))['result']
    assert current['stale'] is False and current['binding']['revision'] == 2
    assert current['objects'][0]['coplanarOverlap'] == _expected(placed)
    assert current['objects'][0]['components'] != stale['objects'][0]['components']
    assert request(client, 'GET', path) == updated


def test_coincident_separate_placements_are_not_compared(tmp_path):
    obj, paths = _asset(tmp_path, 'sheet', np.array([[(0, 0, 0), (1, 0, 0), (0, 1, 0)]]))
    reports = inspect_plate([obj, {**obj, 'objectId': 'second-placement'}], paths, None)['objects']
    assert [item['objectId'] for item in reports] == [obj['objectId'], 'second-placement']
    for item in reports:
        assert item['coplanarOverlap'] == {'state': 'unconfirmed', 'geometryRevision': obj['geometryRevision'], 'testedPairs': 0}


@pytest.mark.parametrize('case', ['missing', 'wrong-geometry', 'unsorted-faces', 'same-face', 'out-of-range',
                                  'no-exact-work', 'too-many-pairs', 'exact-budget', 'broad-budget', 'triangle-budget'])
def test_malformed_coplanar_worker_receipt_never_publishes(studio, monkeypatch, case):
    app, client = studio
    project = _project(app, client)
    saved, = project['scene']['objects']
    inventory = _inventory(app)
    compute = printability.compute

    def forged(*args, **limits):
        result, out = compute(*args, **limits)
        item, = result['objects']
        finding = item['coplanarOverlap']
        assert finding == _expected(saved)
        if case == 'missing':
            item.pop('coplanarOverlap')
        elif case == 'wrong-geometry':
            finding['geometryRevision'] = '0' * 64
        elif case == 'unsorted-faces':
            finding['faceIndices'] = [1, 0]
        elif case == 'same-face':
            finding['faceIndices'] = [0, 0]
        elif case == 'out-of-range':
            finding['faceIndices'] = [0, 2]
        elif case == 'no-exact-work':
            finding['testedPairs'] = 0
        elif case == 'too-many-pairs':
            finding['testedPairs'] = 2  # Two faces offer exactly one pair.
        else:
            finding.update(state='incomplete', reason=case)
            finding.pop('faceIndices')
        return result, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'failed' and job['result'] is None and job['error']['code'] == 'INVALID_OUTPUT'
    assert _inventory(app) == inventory


def test_independent_coplanar_budget_keeps_full_inventory_at_plate_cap(tmp_path):
    # 30,000 disconnected squares tiled far apart on X. Two coplanar faces
    # per AABB share only a diagonal, so each exact test is a negative.
    count = MAX_TRIANGLES // 2
    corners = np.array([[(0, 0, 0), (1, 0, 0), (1, 1, 0)], [(0, 0, 0), (1, 1, 0), (0, 1, 0)]])
    cells = np.broadcast_to(corners, (count, *corners.shape)).copy()
    cells[..., 0] += (np.arange(count) * 3)[:, None, None]
    obj, paths = _asset(tmp_path, 'many-seams', cells.reshape(-1, 3, 3))
    work = tmp_path / 'review'
    work.mkdir()
    start = monotonic()
    result, out = printability.compute(
        {'kind': 'printability', 'objects': [obj], 'assets': {key: str(path) for key, path in paths.items()},
         'hints': None, 'crossingDeadline': start + 12}, work, lambda: None, timeout=15, max_memory=512 * 1024**2,
    )
    elapsed = monotonic() - start
    assert list(out.iterdir()) == [out / 'result.json']
    item, = result['objects']
    assert item['componentCount'] == count and len(item['components']) == MAX_COMPONENT_DETAILS
    assert all(row['triangles'] == 2 for row in item['components'])
    assert item['surfaceCrossing']['state'] == 'incomplete'
    finding = item['coplanarOverlap']
    assert finding['state'] == 'incomplete' and finding['reason'] in ('exact-budget', 'deadline')
    assert finding['geometryRevision'] == obj['geometryRevision'] and 'faceIndices' not in finding
    assert 0 <= finding['testedPairs'] <= MAX_COPLANAR_TESTS
    if finding['reason'] == 'exact-budget':
        assert finding['testedPairs'] == MAX_COPLANAR_TESTS
    print(f"COPLANAR_LOAD faces={MAX_TRIANGLES} components={count} worker_s={elapsed:.3f} "
          f"coplanar={finding['reason']} tested={finding['testedPairs']}")
