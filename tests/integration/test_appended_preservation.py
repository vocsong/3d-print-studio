"""E06 / C04: source reports survive Add files and gate the local slicer offline."""

import io
import json
import zipfile

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, box, preview, request, slice_profile_ref

from services.api.adapters import slicers
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import ApiError, digest
from services.api.domain import slice_integration
from services.api.domain.studio import merge_import
from services.api.settings import Settings
from services.workers import runner
from tests.fixtures.appended_preservation import ORIGINAL_ONLY, SOURCE_NAME, fixture_3mf

PROFILE = {'id': 'fixture-pla', 'engine': 'bambu', 'variant': 'fixture', 'material': 'PLA', 'profileHash': 'c' * 64}


@pytest.fixture
def studio(tmp_path, monkeypatch):
    # No automatic execution, and the adapter cannot launch even in the in-process boundary check.
    def no_native(*_):
        pytest.fail('This regression never runs a native slicer')

    monkeypatch.setattr(slicers, 'profiles', lambda _: [PROFILE])
    monkeypatch.setattr(slicers, 'run_slice', no_native)
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        yield app, client


def _execute(app, client, queued):
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row and row['id'] == queued['id']
    jobs._execute(row)
    return request(client, 'GET', '/jobs/' + queued['id'])


def _complete(app, client, queued):
    assert queued['kind'] != 'slice'
    finished = _execute(app, client, queued)
    assert finished['state'] == 'completed', finished
    return finished['result']


def _import(app, client, name, contents, **form):
    return _complete(app, client, request(client, 'POST', '/imports', expected=202,
                     files={'file': (name, contents, 'application/octet-stream')}, data=form))


def _slice_request(project, plate, options):
    return {'expectedRevision': project['currentRevision'], 'plate': plate, **slice_profile_ref(PROFILE), 'options': options}


def test_add_files_requires_review_and_preserves_settings_without_feeding_them_to_the_engine(studio, monkeypatch):
    app, client = studio
    project = _import(app, client, 'clean-base.stl', box())['projectId']
    endpoint = '/projects/' + project
    base = request(client, 'GET', endpoint)
    source = fixture_3mf()
    added = _import(app, client, SOURCE_NAME, source, projectId=project)
    merged = request(client, 'GET', endpoint)
    assert added['projectId'] == project and merged['currentRevision'] == base['currentRevision'] + 1
    assert len(merged['scene']['objects']) == 2
    existing_plate, imported_plate = [plate['id'] for plate in merged['scene']['plates']]
    assert existing_plate == '1' and imported_plate != existing_plate

    # The appended report is project-wide until source provenance can be bound to exact plates.
    for plate, options in ((existing_plate, {}), (imported_plate, {'acknowledgeGeometryOnly': False})):
        refusal = request(client, 'POST', endpoint + '/slices', expected=422, json=_slice_request(merged, plate, options))
        assert refusal['code'] == 'PRESERVATION_REVIEW_REQUIRED' and 'project-wide' in refusal['message']
    for options in ({'acknowledgeGeometryOnly': 'true'}, {'acknowledgeGeometryOnly': True, 'wall_loops': 9}):
        refusal = request(client, 'POST', endpoint + '/slices', expected=422,
                          json=_slice_request(merged, imported_plate, options))
        assert refusal['code'] == 'UNSUPPORTED_SLICE_SETTINGS'
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))

    scene = merged['scene']
    report, = scene['additionalPreservation']
    assert report['originalFilename'] == SOURCE_NAME
    assert report['importedSettings'] == {'layer_height': 0.28, 'wall_loops': 3}
    assert {f['feature'] for f in report['features'] if f['status'] == 'unsupported'} == {
        'machineAndExecutableSettings', 'additionalParts',
    }
    assert scene['preservation'] == base['scene']['preservation']
    assert 'importedSettings' not in scene and ORIGINAL_ONLY not in json.dumps(scene)
    asset_id = added['originalAssetId']
    assert scene['originalAssetIds'][-1] == asset_id
    assert client.get('/api/v1/assets/' + asset_id).raise_for_status().content == source

    draft = _complete(app, client, preview(client, merged, 'move', {'offset': [1, 0, 0]}))
    assert draft['scene']['additionalPreservation'] == [report]
    revised = request(client, 'POST', endpoint + '/operations/apply', json={
        'previewId': draft['previewId'], 'expectedRevision': merged['currentRevision'],
    })
    assert revised['scene']['additionalPreservation'] == [report]
    ack = {'acknowledgeGeometryOnly': True}
    stale = request(client, 'POST', endpoint + '/slices', expected=409, json=_slice_request(merged, imported_plate, ack))
    assert stale['code'] == 'STALE_PROJECT_REVISION'

    # The Studio project export preserves the per-source report and immutable upload bytes.
    exported = _complete(app, client, request(client, 'POST', '/exports', expected=202,
                         json={'projectId': project, 'format': 'project', 'revision': revised['currentRevision']}))
    archive = client.get('/api/v1/assets/' + exported['assetId']).raise_for_status().content
    with zipfile.ZipFile(io.BytesIO(archive)) as z:
        manifest = json.loads(z.read('manifest.json'))
        assert manifest['revisions'][-1]['scene']['additionalPreservation'] == [report]
        assert z.read(next(a['path'] for a in manifest['assets'] if a['id'] == asset_id)) == source

    # Editable 3MF v1 has one top-level settings map, not per-source provenance.
    # Appended settings and raw vendor data must not be promoted into that map.
    editable = _complete(app, client, request(client, 'POST', '/exports', expected=202,
                         json={'projectId': project, 'format': '3mf', 'revision': revised['currentRevision']}))
    archive = client.get('/api/v1/assets/' + editable['assetId']).raise_for_status().content
    with zipfile.ZipFile(io.BytesIO(archive)) as z:
        meta = json.loads(z.read('Metadata/vocs.geometry.v1.json'))
        assert meta['importedSettings'] == {}
        assert 'Metadata/project_settings.config' not in z.namelist()

    # A literal acknowledgment for the current selection reaches the data-only encoder. Run that
    # encoder via the real runner entry point in-process, and halt exactly at its native boundary.
    calls = []

    def stop_before_native(path, _work, options):
        calls.append(options)
        with zipfile.ZipFile(path) as z:
            assert set(z.namelist()) == {'[Content_Types].xml', '_rels/.rels', '3D/3dmodel.model'}
            assert b'Fixture spacer' in z.read('3D/3dmodel.model')
            assert all(ORIGINAL_ONLY.encode() not in z.read(name) for name in z.namelist())
        raise ApiError('FIXTURE_NATIVE_STOP', 'Fixture stopped at the native boundary.', 422)

    monkeypatch.setattr(slicers, 'run_slice', stop_before_native)
    monkeypatch.setattr(slice_integration, 'compute', lambda data, work, _checkpoint, **_: runner.run(data, work))
    approved = request(client, 'POST', endpoint + '/slices', expected=202, json=_slice_request(revised, imported_plate, ack))
    result = _execute(app, client, approved)
    assert result['state'] == 'failed' and result['error']['code'] == 'FIXTURE_NATIVE_STOP', result
    assert calls == [{'config': app.state.studio.slicers, **slice_profile_ref(PROFILE),
                      'profileSnapshotHash': digest(PROFILE), 'plate': 1, 'usedFilaments': [1]}]


def test_append_with_vendor_paint_still_refuses_even_with_acknowledgment(studio):
    app, client = studio
    project = _import(app, client, 'clean-base.stl', box())['projectId']
    endpoint = '/projects/' + project
    _import(app, client, SOURCE_NAME, fixture_3mf(paint=True), projectId=project)
    merged = request(client, 'GET', endpoint)
    obj = merged['scene']['objects'][-1]
    assert obj['annotations']['vendor'] == {'f:0': {'paint_seam': 'A1'}}
    plate = merged['scene']['plates'][-1]['id']
    refusal = request(client, 'POST', endpoint + '/slices', expected=422,
                      json=_slice_request(merged, plate, {'acknowledgeGeometryOnly': True}))
    assert refusal['code'] == 'UNSUPPORTED_PRINT_ANNOTATIONS'
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))


def test_inert_settings_remain_separate_when_a_project_is_repopulated_after_deletion():
    def source(name, height):
        return {'objects': [{'objectId': name}], 'plates': [{'id': '1', 'objectIds': [name]}], 'filaments': [],
                'preservation': {'originalFilename': name}, 'originalAssetIds': [name],
                'importedSettings': {'layer_height': height}}

    first, second, third = source('one.3mf', 0.16), source('two.3mf', 0.28), source('three.3mf', 0.20)
    merged = merge_import(first, second)
    assert merged['importedSettings'] == {'layer_height': 0.16}
    assert merged['additionalPreservation'] == [second['preservation'] | {'importedSettings': second['importedSettings']}]
    cleared = {**merged, 'objects': [], 'plates': [{'id': '1', 'objectIds': []}]}
    repopulated = merge_import(cleared, third)
    assert repopulated['originalAssetIds'] == ['one.3mf', 'two.3mf', 'three.3mf']
    assert repopulated['importedSettings'] == {'layer_height': 0.20}
    assert repopulated['additionalPreservation'] == [
        first['preservation'] | {'importedSettings': first['importedSettings']},
        *merged['additionalPreservation'],
    ]


@pytest.mark.parametrize('report', [
    {'originalFilename': 'older.3mf', 'features': [{'feature': 'additionalParts', 'status': 'unsupported'}]},
    {'features': [{'feature': 'faceAnnotations', 'disposition': 'invalidated'}]},
    {'importedSettings': {'layer_height': 0.28}},
])
def test_existing_report_or_inspection_only_values_require_review(report):
    scene = {'objects': [{'objectId': 'clean'}], 'plates': [{'id': '1', 'objectIds': ['clean']}], 'filaments': [],
             'additionalPreservation': [None, report]}
    with pytest.raises(ApiError) as refused:
        slice_integration.validate_selection(scene, '1', PROFILE, {})
    assert refused.value.code == 'PRESERVATION_REVIEW_REQUIRED'
    assert slice_integration.validate_selection(scene, '1', PROFILE, {'acknowledgeGeometryOnly': True})['material'] == 'PLA'
