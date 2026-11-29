"""A reviewed local profile must not silently change before queueing or execution."""

import json
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, box, request

from services.api.adapters import slicers
from services.api.adapters.slicers import bambu, catalog
from services.api.adapters.slicers.toolpath import Envelope
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import ApiError, digest, file_hash
from services.api.domain import slice_integration
from services.api.settings import Settings

PROFILE = {'id': 'fixture-pla', 'engine': 'bambu', 'variant': 'fixture-v1', 'profileHash': 'a' * 64, 'material': 'PLA'}
REFERENCE = {'engine': PROFILE['engine'], 'variant': PROFILE['variant'], 'profileId': PROFILE['id'], 'profileHash': PROFILE['profileHash']}


@pytest.fixture
def reviewed(tmp_path, monkeypatch):
    current = [PROFILE.copy()]
    monkeypatch.setattr(slicers, 'profiles', lambda _: current)
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        queued = request(client, 'POST', '/imports', expected=202, files={'file': ('fixture.stl', box())})
        jobs = app.state.studio.jobs
        row = jobs._claim()
        assert row['id'] == queued['id']
        jobs._execute(row)
        job = request(client, 'GET', '/jobs/' + queued['id'])
        assert job['state'] == 'completed', job
        endpoint = f"/projects/{job['result']['projectId']}/slices"
        yield app, client, endpoint, current


def test_an_unbound_client_cannot_queue_a_slice(reviewed):
    _, client, endpoint, _ = reviewed
    error = request(client, 'POST', endpoint, expected=422, json={'expectedRevision': 1, 'profileId': PROFILE['id']})
    assert error['code'] == 'INVALID_REQUEST'
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))


@pytest.mark.parametrize('changed,value', [('profileHash', 'b' * 64), ('variant', 'fixture-v2')])
def test_slice_refuses_changed_settings_or_engine_build_even_with_acknowledgement(reviewed, changed, value):
    app, client, endpoint, current = reviewed
    current[0] = PROFILE | {changed: value}
    body = {'expectedRevision': 1, 'plate': '1', **REFERENCE, 'options': {'acknowledgeGeometryOnly': True}}
    refusal = request(client, 'POST', endpoint, expected=409, json=body)
    assert refusal['code'] == 'SLICE_PROFILE_CHANGED'
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))

    accepted = request(client, 'POST', endpoint, expected=202, json=body | {changed: value})
    with app.state.db.read() as conn:
        row = conn.execute('SELECT payload FROM jobs WHERE id=?', (accepted['id'],)).fetchone()
        assert json.loads(row['payload'])['profileSnapshot'] == current[0]
        assert not conn.execute('SELECT 1 FROM slice_artifacts').fetchone()


@pytest.mark.parametrize('changed,value', [('profileHash', 'b' * 64), ('variant', 'fixture-v2')])
def test_worker_refuses_profile_drift_before_native_execution(tmp_path, monkeypatch, changed, value):
    installed = catalog.Profile(PROFILE | {changed: value}, {}, Envelope((256, 256, 256)))
    monkeypatch.setattr(catalog, 'records', lambda: [{'id': 'bambu', 'platform': slicers.sys.platform, 'recipe': bambu.PROTOCOL}])
    monkeypatch.setattr(catalog, 'verify', lambda *_: Path('fixture-only'))
    monkeypatch.setattr(catalog, 'profile', lambda *_: installed)

    def never_run(*_):
        pytest.fail('A changed native profile must not start any slicing work')

    monkeypatch.setattr(slicers, '_slice', never_run)
    out = tmp_path / 'not-created'
    with pytest.raises(slicers.SliceError) as error:
        slicers.run_slice(tmp_path / 'not-opened.3mf', out, REFERENCE | {'plate': 1, 'usedFilaments': [1]})
    assert error.value.code == 'profile_changed' and not out.exists()


@pytest.mark.parametrize('nested', [False, True])
def test_the_complete_worker_snapshot_digest_is_not_a_client_option(reviewed, nested):
    _, client, endpoint, _ = reviewed
    hint = {'profileSnapshotHash': digest(PROFILE)}
    body = {'expectedRevision': 1, 'plate': '1', **REFERENCE, **({'options': hint} if nested else hint)}
    refusal = request(client, 'POST', endpoint, json=body, expected=422)
    assert refusal['code'] == ('UNSUPPORTED_SLICE_SETTINGS' if nested else 'INVALID_REQUEST')
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))


def test_queued_source_only_drift_cannot_reach_native_slice(reviewed, monkeypatch):
    app, client, endpoint, current = reviewed
    saved = PROFILE | {'sourceHashes': {'fixture/calibration-receipt': '1' * 64}}
    current[0] = saved
    queued = request(client, 'POST', endpoint, expected=202, json={'expectedRevision': 1, 'plate': '1', **REFERENCE})
    changed = saved | {'sourceHashes': {'fixture/calibration-receipt': '2' * 64}}
    assert changed['profileHash'] == saved['profileHash'] and changed['variant'] == saved['variant']
    monkeypatch.setattr(catalog, 'records', lambda: [{'id': 'bambu', 'platform': slicers.sys.platform, 'recipe': bambu.PROTOCOL}])
    monkeypatch.setattr(catalog, 'verify', lambda *_: Path('fixture-only'))
    monkeypatch.setattr(catalog, 'profile', lambda *_: catalog.Profile(changed, {}, Envelope((256, 256, 256))))
    sent, would_launch = [], []

    def native_sentinel(*_):
        would_launch.append(True)
        raise slicers.SliceError('fixture_reached_native', 'Synthetic pre-launch sentinel.')

    def run_adapter(data, work, _checkpoint, **_limits):
        sent.append(data['options'])
        try:
            slicers.run_slice(work / 'never-opened.3mf', work, data['options'])
        except slicers.SliceError as exc:
            raise ApiError(exc.code, str(exc), 422) from exc
        pytest.fail('Unexpected successful sentinel invocation.')

    monkeypatch.setattr(slicers, '_slice', native_sentinel)
    monkeypatch.setattr(slice_integration, 'compute', run_adapter)
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row['id'] == queued['id'] and json.loads(row['payload'])['profileSnapshot'] == saved
    jobs._execute(row)
    result = request(client, 'GET', '/jobs/' + row['id'])
    assert would_launch == [], 'Provenance-only drift reached the native launch boundary.'
    assert result['state'] == 'failed' and result['error']['code'] == 'profile_changed' and result['result'] is None
    assert len(sent) == 1 and sent[0]['profileSnapshotHash'] == digest(saved)
    with app.state.db.read() as conn:
        assert not conn.execute('SELECT 1 FROM slice_artifacts').fetchone()


@pytest.mark.parametrize('location,value', [
    ('profile', [True]), ('plate', True), ('plate', 1.0), ('usedFilaments', [True]), ('usedFilaments', [1.0]),
], ids=['profile', 'plate-bool', 'plate-float', 'filament-bool', 'filament-float'])
def test_publication_requires_exact_json_types_not_python_value_coercion(reviewed, monkeypatch, location, value):
    app, client, endpoint, current = reviewed
    saved = PROFILE | {'usedFilaments': [1]}
    forged = saved | {'usedFilaments': value} if location == 'profile' else saved
    summary = {'usedFilaments': [1], 'plate': 1}
    if location != 'profile':
        assert value == summary[location] and digest(value) != digest(summary[location])
        summary[location] = value
    else:
        assert saved == forged and digest(saved) != digest(forged)
    current[0] = saved
    queued = request(client, 'POST', endpoint, expected=202, json={'expectedRevision': 1, 'plate': '1', **REFERENCE})

    def forged_compute(_data, work, _checkpoint, **_limits):
        artifact, preview = work / 'fixture.3mf', work / 'fixture.json'
        artifact.write_bytes(b'fixture archive sentinel')
        preview.write_bytes(b'{}')
        return {'artifact': artifact.name, 'preview': preview.name, 'summary': summary,
                'provenance': {'profile': forged, 'artifactSha256': file_hash(artifact),
                               'previewSha256': file_hash(preview), 'engine': {}, 'inputSha256': 'a' * 64},
                'internalPath': 'fixture', 'diagnostics': {}}, work

    monkeypatch.setattr(slice_integration, 'compute', forged_compute)
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row['id'] == queued['id']
    jobs._execute(row)
    result = request(client, 'GET', '/jobs/' + row['id'])
    assert result['state'] == 'failed' and result['error']['code'] == 'SLICE_INTEGRITY' and result['result'] is None
    with app.state.db.read() as conn:
        assert not conn.execute('SELECT 1 FROM slice_artifacts').fetchone()
