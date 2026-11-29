"""Owner request, immutable mesh binding and the real bounded report child."""

import os
from types import SimpleNamespace

import numpy as np
import pytest
import trimesh
from fastapi.testclient import TestClient

from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import utcnow
from services.api.domain import printability
from services.api.settings import Settings
from services.workers.mesh_review_limits import MAX_CROSSING_TESTS, MAX_TRIANGLES
from test_studio import AUTH, box, preview, request


def _execute(app, client, job):
    jobs = app.state.studio.jobs
    running = jobs._claim()
    assert running['id'] == job['id']
    jobs._execute(running)
    return request(client, 'GET', '/jobs/' + job['id'])


def _import(app, client, raw, **values):
    pending = request(client, 'POST', '/imports', files={'file': ('synthetic.stl', raw, 'model/stl')}, data=values, expected=202)
    return _execute(app, client, pending)['result']


@pytest.fixture
def studio(tmp_path):
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        yield app, client


def _inventory(app):
    with app.state.db.read() as conn:
        return {table: conn.execute(f'SELECT COUNT(*) FROM {table}').fetchone()[0]
                for table in ('revisions', 'assets', 'slice_artifacts', 'edit_previews')}


def _post(client, project, *, expected=202, **changes):
    return request(client, 'POST', f'/projects/{project["id"]}/printability-reviews', expected=expected,
                   json={'expectedRevision': project['currentRevision'], 'plate': project['scene']['plates'][0]['id'], **changes})


def test_real_selected_mesh_report_deduplicates_and_cannot_apply_or_slice(studio):
    app, client = studio
    a = trimesh.creation.box(extents=(20, 20, 20), transform=trimesh.transformations.translation_matrix((128, 128, 10)))
    b = a.copy()
    b.apply_translation((30, 0, 27))
    project_id = _import(app, client, trimesh.util.concatenate((a, b)).export(file_type='stl'))['projectId']
    _import(app, client, box(), projectId=project_id)
    url = '/projects/' + project_id
    project = request(client, 'GET', url)
    original = _inventory(app)
    first, second = project['scene']['plates']
    queued = _post(client, project)
    assert _post(client, project)['id'] == queued['id']
    assert _post(client, project, expected=409, plate=second['id'])['code'] == 'PRINTABILITY_BUSY'
    item = _execute(app, client, queued)
    assert item['state'] == 'completed', item
    result = item['result']
    assert result['binding'] == {'projectId': project_id, 'revision': 2, 'plate': first['id'], 'profile': None}
    assert result['method'] == 'mesh-detail-v2' and result['profileNote'] == 'no_profile' and not result['stale']
    obj, = result['objects']
    assert obj['objectId'] in first['objectIds'] and obj['objectId'] not in second['objectIds']
    assert obj['componentCount'] == 2 and obj['aboveFirstLayerCount'] is None
    assert obj['sectionReview']['state'] == 'unavailable'
    assert obj['surfaceCrossing']['state'] == 'unconfirmed' and 'faceIndices' not in obj['surfaceCrossing']
    assert [row['id'] for row in obj['components']] == ['c:0', 'c:1']
    assert sorted((r['boundsMm']['min'][2], r['boundsMm']['max'][2], r['triangles']) for r in obj['components']) == [(0, 20, 12), (27, 47, 12)]
    assert _inventory(app) == original and request(client, 'GET', url) == project
    error = request(client, 'POST', url + '/operations/apply', expected=404,
                    json={'previewId': queued['id'], 'expectedRevision': 2})
    assert error['code'] == 'PREVIEW_NOT_FOUND'
    assert _post(client, project, expected=409, expectedRevision=1)['code'] == 'STALE_PROJECT_REVISION'

    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('other', 'Other fixture', utcnow()))
        password_hash = conn.execute('SELECT password_hash FROM owners').fetchone()[0]
        conn.execute('INSERT INTO owners VALUES (?,?,?,?)', ('other', 'other', password_hash, utcnow()))
    other = TestClient(app, cookies={COOKIE: app.state.auth.issue('other')})
    assert _post(other, project, expected=404)['code'] == 'PROJECT_NOT_FOUND'
    assert request(other, 'GET', '/jobs/' + queued['id'], expected=404)['code'] == 'JOB_NOT_FOUND'


def _crossing_mesh():
    first = trimesh.creation.box(extents=(20, 20, 20), transform=trimesh.transformations.translation_matrix((128, 128, 10)))
    second = first.copy()
    second.apply_translation((7, 6, 5))
    return trimesh.util.concatenate((first, second)).export(file_type='stl')


@pytest.mark.parametrize('elapsed_budget', [False, True])
def test_mesh_detail_confirms_crossing_or_keeps_only_inventory_after_soft_deadline(studio, monkeypatch, elapsed_budget):
    app, client = studio
    pid = _import(app, client, _crossing_mesh())['projectId']
    endpoint = '/projects/' + pid
    project = request(client, 'GET', endpoint)
    mesh, = project['scene']['objects']
    assert mesh['geometryReport']['watertight']  # Not evidence of no crossing.
    assert mesh['geometryReport']['selfIntersections'] == 'notTested'
    if elapsed_budget:
        monkeypatch.setattr(printability, 'monotonic', lambda: -100.)
    before = _inventory(app)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'completed', job
    result = job['result']['objects'][0]
    assert result['componentCount'] == 2 and len(result['components']) == 2
    finding = result['surfaceCrossing']
    assert finding['geometryRevision'] == mesh['geometryRevision']
    if elapsed_budget:
        assert finding == {'state': 'incomplete', 'reason': 'deadline', 'testedPairs': 0, 'geometryRevision': mesh['geometryRevision']}
    else:
        assert finding['state'] == 'crossing' and finding['testedPairs'] > 0
        left, right = finding['faceIndices']
        assert 0 <= left < 12 <= right < 24  # Witness crosses the two closed, separately ordered shells.
    assert _inventory(app) == before and request(client, 'GET', endpoint) == project


def test_dense_mesh_at_plate_cap_keeps_inventory_when_crossing_search_is_incomplete(studio):
    app, client = studio
    # Duplicate facets force inclusive AABB candidates but cannot be strict transverse witnesses.
    dense = trimesh.Trimesh(vertices=[(118, 118, 0), (138, 118, 0), (118, 138, 0)],
                          faces=np.tile([0, 1, 2], (MAX_TRIANGLES, 1)), process=False)
    pid = _import(app, client, dense.export(file_type='stl'))['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    assert project['scene']['objects'][0]['geometryReport']['triangles'] == MAX_TRIANGLES
    inventory = _inventory(app)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'completed', job
    report, = job['result']['objects']
    assert report['componentCount'] == 1 and report['components'][0]['triangles'] == MAX_TRIANGLES
    finding = report['surfaceCrossing']
    assert finding['state'] == 'incomplete' and finding['reason'] in ('exact-budget', 'deadline')
    assert 0 <= finding['testedPairs'] <= MAX_CROSSING_TESTS and 'faceIndices' not in finding
    assert _inventory(app) == inventory


def test_out_of_range_crossing_face_is_not_published(studio, monkeypatch):
    app, client = studio
    pid = _import(app, client, _crossing_mesh())['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    inventory = _inventory(app)
    compute = printability.compute

    def forged(*args, **limits):
        result, out = compute(*args, **limits)
        result['objects'][0]['surfaceCrossing']['faceIndices'] = [0, 24]
        return result, out

    monkeypatch.setattr(printability, 'compute', forged)
    job = _execute(app, client, _post(client, project))
    assert job['state'] == 'failed' and job['result'] is None and job['error']['code'] == 'INVALID_OUTPUT'
    assert _inventory(app) == inventory


def test_review_of_old_placement_is_stale_after_real_move(studio):
    app, client = studio
    pid = _import(app, client, box())['projectId']
    url = '/projects/' + pid
    project = request(client, 'GET', url)
    draft = _execute(app, client, preview(client, project, 'move', {'offset': [6, 0, 2]}))['result']
    review = _post(client, project)
    applied = request(client, 'POST', url + '/operations/apply', json={'previewId': draft['previewId'], 'expectedRevision': 1})
    assert applied['currentRevision'] == 2
    stale = _execute(app, client, review)['result']
    assert stale['stale'] is True and stale['binding']['revision'] == 1
    assert stale['objects'][0]['components'][0]['boundsMm']['min'] == [118, 118, 0]
    current = _execute(app, client, _post(client, applied))['result']
    assert not current['stale'] and current['binding']['revision'] == 2
    assert current['objects'][0]['components'][0]['boundsMm']['min'] == [124, 118, 2]


@pytest.mark.parametrize('failure', ['tampered', 'cancelled', 'timeout'])
def test_review_failure_never_publishes_report(studio, failure, monkeypatch):
    app, client = studio
    pid = _import(app, client, box())['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    job = _post(client, project)
    before = _inventory(app)
    real_compute = printability.compute
    if failure == 'tampered':
        obj = project['scene']['objects'][0]
        stored = app.state.assets.blob(obj['geometryRevision'])
        data = stored.read_bytes()
        stored.write_bytes(data[:81] + bytes([data[81] ^ 1]) + data[82:])
    else:
        def interrupted(data, work, checkpoint, **limits):
            assert limits == {'timeout': 15, 'max_memory': 512 * 1024**2}
            if failure == 'timeout':
                return real_compute(data, work, checkpoint, **(limits | {'timeout': 0}))
            requested = False

            def cancel_during_worker():
                nonlocal requested
                if not requested:
                    requested = True
                    result = request(client, 'POST', '/jobs/' + job['id'] + '/cancel')
                    assert result['cancelRequested']
                checkpoint()

            return real_compute(data, work, cancel_during_worker, **limits)

        monkeypatch.setattr(printability, 'compute', interrupted)
    result = _execute(app, client, job)
    assert result['result'] is None
    if failure == 'cancelled':
        assert result['state'] == 'cancelled'
    else:
        assert result['state'] == 'failed' and result['error']['code'] == ('WORKER_TIMEOUT' if failure == 'timeout' else 'GEOMETRY_INVALID')
        if failure == 'tampered':
            assert 'does not match geometry revision' in result['error']['message']
    assert _inventory(app) == before


def test_nearby_unapproved_profile_cannot_supply_heuristic_settings(studio, monkeypatch):
    app, client = studio
    pid = _import(app, client, box())['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    selection = {'engine': 'bambu', 'id': 'fixture', 'profileHash': '1' * 64}
    assert _post(client, project, expected=422, profile={**selection, 'outerWallWidthMm': 0.3})['code'] == 'INVALID_REQUEST'
    assert _post(client, project, expected=422, bedReference={'min': [0, 0, 0], 'max': [256, 256, 256]})['code'] == 'INVALID_REQUEST'
    assert _post(client, project, expected=409, profile=selection)['code'] == 'PRINTABILITY_PROFILE_CHANGED'

    def verified_projection(_config, ref):
        assert ref == selection
        return 'PLA', {'outerWallWidthMm': 0.42, 'firstLayerHeightMm': 0.2, 'supportsEnabled': False}, None

    monkeypatch.setattr(printability, 'printability_profile', verified_projection)
    job = _post(client, project, profile=selection)
    report = _execute(app, client, job)['result']
    assert report['hints']['outerWallWidthMm'] == 0.42 and report['hints']['supportsEnabled'] is False
    assert report['binding']['profile'] == selection
    assert report['objects'][0]['aboveFirstLayerCount'] == 0
    assert report['objects'][0]['sectionReview']['state'] == 'sampled'
    assert report['objects'][0]['sectionReview']['narrowIslands'] == 0


@pytest.mark.parametrize('object_fields,filaments', [
    ({'annotations': {'support': {'f:0': 'enforce'}}}, []),
    ({'filamentId': 'logical'}, [{'id': 'logical', 'material': 'PETG'}]),
    ({'vendorPartRole': 'modifier_part'}, []),
])
def test_profile_hints_are_not_used_for_incompatible_plate(monkeypatch, object_fields, filaments):
    item = {'objectId': 'obj', **object_fields}
    scene = {'objects': [item], 'plates': [{'id': '1', 'objectIds': ['obj']}], 'filaments': filaments}
    bed = {'min': [0, 0, 0], 'max': [256, 256, 256]}
    monkeypatch.setattr(printability, 'printability_profile', lambda *_: ('PLA', {'outerWallWidthMm': 0.42}, bed))
    assert printability._trusted_hints(SimpleNamespace(slicers={}), scene, '1', [item], {}) == (None, 'plate_incompatible', bed)


@pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1', reason='opt in to read the verified installed presets')
def test_pinned_pla_mesh_detail_job_reports_narrow_sampled_islands(studio):
    app, client = studio
    stock = next(p for p in request(client, 'GET', '/profiles') if p['material'] == 'PLA')
    shape = trimesh.creation.box(extents=(0.30, 4, 8), transform=trimesh.transformations.translation_matrix((128, 128, 4)))
    pid = _import(app, client, shape.export(file_type='stl'))['projectId']
    project = request(client, 'GET', '/projects/' + pid)
    before = _inventory(app)
    profile = {key: stock[key] for key in ('id', 'engine', 'profileHash')}
    job = _execute(app, client, _post(client, project, profile=profile))
    assert job['state'] == 'completed', job
    report = job['result']
    assert report['binding']['profile'] == profile and report['profileNote'] is None
    assert report['hints'] == {'outerWallWidthMm': 0.42, 'firstLayerHeightMm': 0.2, 'supportsEnabled': False}
    obj, = report['objects']
    assert obj['aboveFirstLayerCount'] == 0
    assert obj['sectionReview'] == {'state': 'sampled', 'planes': 7, 'examinedIslands': 7, 'narrowIslands': 7}
    assert _inventory(app) == before
