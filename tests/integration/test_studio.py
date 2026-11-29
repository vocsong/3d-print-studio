"""Cross-boundary requirements over actual persisted API state and the bounded worker."""
from __future__ import annotations

import io
import json
import os
import time
import zipfile
from pathlib import Path
from threading import Event

import pytest
import trimesh
from fastapi.testclient import TestClient

from services.api.app import create_app, prune_events
from services.api.auth import MemorySecrets
from services.api.core import ApiError
from services.api.domain.jobs import Jobs
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.settings import Settings

ORIGIN = 'http://127.0.0.1:8000'
H = {'Origin': ORIGIN}
AUTH = {'username': 'owner-fixture', 'password': 'synthetic test password only'}


def request(client, method, path, *, expected=200, **kwargs):
    response = client.request(method, '/api/v1' + path, headers={**H, **kwargs.pop('headers', {})}, **kwargs)
    assert response.status_code == expected, (path, response.status_code, response.text[:1000])
    return response.json() if response.status_code != 204 else None


def wait_job(client, job, status='completed', timeout=35):
    end = time.monotonic() + timeout
    while time.monotonic() < end and job['state'] in ('running', 'queued'):
        time.sleep(.15)
        job = request(client, 'GET', '/jobs/' + job['id'])
    assert job['state'] == status, job
    return job


def box(size=20, *, open_mesh=False):
    mesh = trimesh.creation.box(extents=(size, size, size))
    mesh.apply_translation((128, 128, size / 2))
    if open_mesh:
        mesh.update_faces(list(range(1, len(mesh.faces))))
    return mesh.export(file_type='stl')


def imported(client, name='reference.stl', data=None, **kw):
    contents = data if data is not None else box()
    payload = request(client, 'POST', '/imports', files={'file': (name, contents, 'application/octet-stream')}, data=kw, expected=202)
    return wait_job(client, payload)['result']


def preview(client, project, op, parameters, command_id='cmd-test', source='user', expected=202):
    obj = project['scene']['objects'][0]
    return request(client, 'POST', f"/projects/{project['id']}/operations/preview", expected=expected, json={
        'commandId': command_id, 'projectId': project['id'], 'expectedRevision': project['currentRevision'], 'source': source, 'operation': op,
        'selections': [{'objectId': obj['objectId'], 'geometryRevision': obj['geometryRevision'], 'kind': 'object'}], 'parameters': parameters})


@pytest.fixture
def studio(tmp_path):
    app = create_app(Settings(tmp_path / 'state', simulator=True), secret_store=MemorySecrets())
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        yield app, client


def test_auth_csrf_reports_no_password_and_owner_scope(tmp_path):
    with TestClient(create_app(Settings(tmp_path), secret_store=MemorySecrets())) as client:
        assert client.get('/api/v1/projects').status_code == 401
        assert client.post('/api/v1/auth/setup', json=AUTH, headers={'Origin': 'http://other.invalid'}).status_code == 403
        bad = client.post('/api/v1/auth/setup', headers=H, json={**AUTH, 'password': 'short-or-secret', 'extra': 'never echo this'})
        assert bad.status_code == 422
        assert 'short-or-secret' not in bad.text and 'never echo this' not in bad.text
        made = client.post('/api/v1/auth/setup', json=AUTH, headers=H)
        assert made.status_code == 201 and 'HttpOnly' in made.headers['Set-Cookie'] and 'SameSite=strict' in made.headers['Set-Cookie']
        assert client.post('/api/v1/projects', json={'title': 'not allowed'}, headers={'Origin': 'http://localhost:5173'}).status_code == 403
        request(client, 'POST', '/auth/logout', expected=204)
        assert client.get('/api/v1/projects').status_code == 401
        wrong = client.post('/api/v1/auth/login', headers=H, json={**AUTH, 'password': 'bad password fixture'}).json()
        assert wrong['code'] == 'INVALID_CREDENTIALS' and 'bad password fixture' not in json.dumps(wrong)
        assert client.post('/api/v1/auth/login', headers=H, json=AUTH).status_code == 429


def test_correlation_is_server_owned_in_errors_logs_and_events(studio, monkeypatch, caplog):
    app, client = studio
    header_canary = 'SyntheticCredentialInRequestID_0123456789'
    error_canary = 'Synthetic exception detail: do not persist'
    headers = {'Origin': ORIGIN, 'X-Request-ID': header_canary}
    created = client.post('/api/v1/projects', headers=headers, json={'title': 'Correlation fixture'})
    assert created.status_code == 201
    correlation = created.headers['X-Request-ID']
    assert correlation and correlation != header_canary, 'A caller value became the persisted request ID'
    with app.state.db.read() as conn:
        values = conn.execute('SELECT correlation_id FROM events WHERE entity_id=?', (created.json()['id'],)).fetchall()
        assert [row[0] for row in values] == [correlation]

    def failed_read(_):
        raise RuntimeError(error_canary)

    monkeypatch.setattr(app.state.auth, 'lookup', failed_read)
    response = client.get('/api/v1/projects', headers=headers)
    assert response.status_code == 500
    server_id = response.headers['X-Request-ID']
    assert server_id and server_id not in (header_canary, correlation)
    assert response.json()['correlationId'] == server_id
    assert header_canary not in response.text and error_canary not in response.text
    assert server_id in caplog.text
    assert header_canary not in caplog.text and error_canary not in caplog.text


def test_import_preview_apply_immutable_restore_export(studio):
    app, client = studio
    supplied = box()
    source = request(client, 'POST', '/bookmarks', json={'url': 'https://www.printables.com/model/123-fixture', 'license': 'Test-only fixture'})
    data = imported(client, data=supplied, sourceId=source['id'])
    endpoint = '/projects/' + data['projectId']
    original = request(client, 'GET', endpoint)
    assert original['scene']['objects'][0]['dimensions'] == [20., 20., 20.]
    assert original['source']['canonicalUrl'] == 'https://www.printables.com/model/123'
    assert original['source']['fileSha256']
    before = preview(client, original, 'scale', {'factors': [1.2, 1.1, 1.3]})
    again = preview(client, original, 'scale', {'factors': [1.2, 1.1, 1.3]})
    assert again['id'] == before['id']
    assert preview(client, original, 'scale', {'factors': [1, 1, 1]}, expected=409)['code'] == 'IDEMPOTENCY_CONFLICT'
    edit = wait_job(client, before)['result']
    assert edit['changes'][0]['dimensions'] == pytest.approx([24, 22, 26])
    # Represents a second tab with an independently ready proposal on the old revision.
    ai = wait_job(client, preview(client, original, 'move', {'offset': [1, 0, 0]}, command_id='fixture-ai', source='ai'))['result']
    applied = request(client, 'POST', endpoint + '/operations/apply', json={'previewId': edit['previewId'], 'expectedRevision': 1})
    assert applied['currentRevision'] == 2
    conflict = request(client, 'POST', endpoint + '/operations/apply', expected=409, json={'previewId': ai['previewId'], 'expectedRevision': 1})
    assert conflict['code'] == 'STALE_PROJECT_REVISION'
    fresh_ai = wait_job(client, preview(client, applied, 'move', {'offset': [1, 0, 0]}, command_id='fixture-ai-rebased', source='ai'))['result']
    request(client, 'POST', endpoint + '/operations/apply', json={'previewId': fresh_ai['previewId'], 'expectedRevision': 2})
    restored = request(client, 'POST', endpoint + '/history/restore', json={'revision': 1, 'expectedRevision': 3})
    assert restored['scene'] == original['scene'] and restored['currentRevision'] == 4
    events = request(client, 'GET', endpoint + '/history')
    assert [v['operation']['source'] for v in events] == ['user', 'ai', 'user', 'user']
    output = wait_job(client, request(client, 'POST', '/exports', json={'projectId': original['id'], 'format': 'project'}, expected=202))['result']
    archive = client.get('/api/v1/assets/' + output['assetId']).content
    with zipfile.ZipFile(io.BytesIO(archive)) as zf:
        m = json.loads(zf.read('manifest.json'))
        assert len(m['revisions']) == 4 and m['project']['source']['license'] == 'Test-only fixture'
        source_member = next(a['path'] for a in m['assets'] if a['id'] == data['originalAssetId'])
        assert zf.read(source_member) == supplied
        assert AUTH['password'].encode() not in zf.read('manifest.json')
    assert client.get('/api/v1/assets/' + data['originalAssetId']).content == supplied
    with app.state.db.read() as conn:
        principal = conn.execute('SELECT id FROM workspaces LIMIT 1').fetchone()['id']
        with pytest.raises(ApiError, match='not found'):
            app.state.assets.get(principal[::-1], data['originalAssetId'])


def test_restore_keeps_projects_but_never_sessions_or_local_work(tmp_path, studio):
    app, client = studio
    data = imported(client)
    snapshot = tmp_path / 'backup.zip'
    work = tmp_path / 'staging'
    work.mkdir()
    app.state.studio.jobs.close()
    with app.state.db.tx() as conn:
        owner = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        testid = 'fixture-running-never-replay'
        conn.execute("INSERT INTO jobs (id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at) VALUES (?,?,?,'running','{}','x','x','x')", (testid, owner, 'import'))
        conn.execute("UPDATE jobs SET lease_owner='stale',lease_until=0 WHERE id=?", (testid,))

    backup_snapshot(app.state.db, snapshot, work)
    assert (tmp_path / 'state').exists()
    restored = restore_backup(snapshot, tmp_path / 'restored')
    new_app = create_app(Settings(restored, simulator=True), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(new_app) as new_client:
        new_client.cookies.update(client.cookies)
        assert new_client.get(f"/api/v1/projects/{data['projectId']}").status_code == 401
        request(new_client, 'POST', '/auth/login', json=AUTH)
        assert request(new_client, 'GET', '/projects/' + data['projectId'])['currentRevision'] == 1
        assert new_client.get('/api/v1/assets/' + data['originalAssetId']).content == box()
        assert (restored / 'restore-hold').is_file()
        assert request(new_client, 'GET', '/jobs/' + testid)['state'] == 'cancelled'
    with pytest.raises(ApiError, match='new directory'):
        restore_backup(snapshot, restored)


def test_cancellation_never_finalizes_partial_worker_result(tmp_path):
    from services.api.core import Db, utcnow

    db = Db(tmp_path)
    with db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('local', 'Fixture', utcnow()))
    promoted = []
    running, proceed = Event(), Event()

    def run(*args):
        _, scratch, checkpoint = args
        (scratch / 'partial').write_bytes(b'partial')
        running.set()
        proceed.wait(3)
        checkpoint(True)
        return {'artifact': 'partial'}

    jobs = Jobs(db, run, lambda *args: promoted.append(args) or {})
    try:
        with db.tx() as conn:
            task = jobs.enqueue(conn, 'local', 'slice', {}, 'test-cancel')
        jobs.start()
        assert running.wait(3)
        assert jobs.cancel('local', task['id'])['cancelRequested']
        proceed.set()
        end = time.monotonic() + 3
        while time.monotonic() < end and jobs.get('local', task['id'])['state'] != 'cancelled':
            time.sleep(0.03)
        assert jobs.get('local', task['id'])['state'] == 'cancelled' and not promoted
    finally:
        jobs.close()


def test_sse_old_cursor_requests_resync(studio):
    app, client = studio
    with app.state.db.tx() as conn:
        owner = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        item = app.state.db.event(conn, owner, 'job', 'foo', 'job.queued', 'fixture', {})
        conn.execute("UPDATE events SET occurred_at='2000-01-01T00:00:00.000Z' WHERE id=?", (item,))
    prune_events(app.state.db, 30)
    error = request(client, 'GET', '/events', headers={'Last-Event-ID': str(item)}, expected=409)
    assert error['code'] == 'EVENT_RESYNC_REQUIRED' and error['details']['newCursor'] == item


def test_support_bundle_contains_no_model_bytes_or_secrets(studio):
    app, client = studio
    imported(client, name='household-private-fixture.stl')
    app.state.secrets.put('fixture-credential-reference', 'fixture-secret-never-export')
    bundle = wait_job(client, request(client, 'POST', '/diagnostics/bundle', expected=202))['result']
    payload = client.get('/api/v1/assets/' + bundle['assetId']).content
    with zipfile.ZipFile(io.BytesIO(payload)) as archive:
        assert set(archive.namelist()) == {'diagnostics.json', 'manifest.json'}
        diagnostics = archive.read('diagnostics.json')
        for private in [b'fixture-secret-never-export', b'fixture-credential-reference', b'household-private-fixture.stl', AUTH['password'].encode()]:
            assert private not in diagnostics
        assert json.loads(diagnostics)['secretStoreHealth']['state'] == 'development_only'


def test_ingress_checks_format_limit_before_storing(studio, monkeypatch):
    app, client = studio
    from services.workers.geometry import _step

    monkeypatch.setattr(_step, 'STEP_LIMIT', 128)
    caps = request(client, 'GET', '/capabilities')
    assert caps['importLimits']['stp'] == 128 and caps['importLimits']['stl'] > 128
    denied = request(client, 'POST', '/imports', files={'file': ('bounded.stp', b'x' * 129)}, expected=413)
    assert denied['code'] == 'IMPORT_FORMAT_LIMIT' and denied['details'] == {'maxBytes': 128}
    with app.state.db.read() as conn:
        assert conn.execute('SELECT COUNT(*) FROM assets').fetchone()[0] == 0
        assert conn.execute('SELECT COUNT(*) FROM jobs').fetchone()[0] == 0


def test_long_editable_3mf_name_cannot_be_truncated_to_an_archive_role(studio):
    app, client = studio
    data = (Path(__file__).resolve().parents[1] / 'fixtures' / 'slicer-parity-geometry.3mf').read_bytes()
    # The asset filename cap used to land on a suffix inside the stem, not the real end.
    compound = '.gcode.3mf'
    filename = 'x' * (160 - len(compound)) + compound + '-editable.3mf'
    result = imported(client, name=filename, data=data)
    project = request(client, 'GET', f"/projects/{result['projectId']}")
    assert project['scene']['objects'] and project['scene']['originalAssetIds'] == [result['originalAssetId']]
    with app.state.db.read() as conn:
        row = conn.execute('SELECT * FROM assets WHERE id=?', (result['originalAssetId'],)).fetchone()
        assert row['kind'] == 'original' and len(row['filename']) == 160
        assert row['filename'].endswith('.3mf') and not row['filename'].endswith(compound)
        assert conn.execute("SELECT COUNT(*) FROM jobs WHERE kind='import'").fetchone()[0] == 1
    assert request(client, 'GET', '/print-archive') == {'items': [], 'nextBefore': None}


def slice_profile_ref(profile):
    return {'profileId': profile['id'], **{key: profile[key] for key in ('engine', 'variant', 'profileHash')}}


def pinned(available, label):
    if available:
        return next(p for p in available if p['material'] == label)
    if os.environ.get('STUDIO_REQUIRE_NATIVE') == '1':
        pytest.fail('A verified local native slicer was required but not found.')
    pytest.skip('No verified native slicer/profile combination on this host')


@pytest.mark.parametrize('material', ['PLA', 'PETG'])
def test_real_slicer_through_jobs(studio, material):
    _, client = studio
    p = pinned(request(client, 'GET', '/profiles'), material)
    assert p['buildEnvelopeMm'] == {'min': [0, 0, 0], 'max': [256, 256, 256]}
    model = imported(client)
    job = request(client, 'POST', f"/projects/{model['projectId']}/slices", expected=202,
                  json={'expectedRevision': 1, 'plate': '1', **slice_profile_ref(p)})
    data = wait_job(client, job, timeout=150)['result']
    display_fields = {'buildEnvelopeMm', 'processReview', 'advancedReview'}
    canonical = {key: value for key, value in p.items() if key not in display_fields}
    assert data['provenance']['profile'] == canonical
    assert data['profile'] == canonical | {'plateType': 'textured_plate'}
    paths = request(client, 'GET', '/assets/' + data['previewAssetId'])
    assert len(paths['layers']) == data['summary']['layerCount'] and paths['layers'][0]['segments']
    assert data['filaments'][0]['material'] == material and data['plate'] == 1
    with zipfile.ZipFile(io.BytesIO(client.get('/api/v1/assets/' + data['assetId']).content)) as zf:
        assert len(zf.read(data['internalPath'])) > 1000


def test_open_mesh_never_creates_ready_slice(studio):
    app, client = studio
    p = pinned(request(client, 'GET', '/profiles'), 'PLA')
    model = imported(client, data=box(open_mesh=True))
    job = request(client, 'POST', f"/projects/{model['projectId']}/slices", expected=202,
                  json={'expectedRevision': 1, 'plate': '1', **slice_profile_ref(p)})
    failure = wait_job(client, job, status='failed')
    assert failure['error']['code'] in ('invalid_geometry', 'INVALID_GEOMETRY')
    with app.state.db.read() as conn:
        assert not conn.execute('SELECT 1 FROM slice_artifacts WHERE id=?', (job['id'],)).fetchone()


def test_generated_dimension_review_is_invalidated_by_resize(studio, tmp_path):
    app, client = studio
    mesh = trimesh.creation.box(extents=(.02, .02, .02))
    mesh.apply_translation((.128, .01, -.128))
    path = tmp_path / 'generated-fixture.glb'
    path.write_bytes(mesh.export(file_type='glb'))
    with app.state.db.read() as conn:
        workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
    original = app.state.assets.put(workspace, path, path.name, 'model/gltf-binary', kind='generated')
    imported_job = app.state.studio.enqueue_import(workspace, original['id'], source={'provider': 'meshy', 'requiresDimensionReview': True})
    endpoint = '/projects/' + wait_job(client, imported_job)['result']['projectId']
    project = request(client, 'GET', endpoint)
    assert project['dimensionReviewPending']
    profile = request(client, 'GET', '/profiles')
    if profile:
        refusal = request(client, 'POST', endpoint + '/slices', expected=409,
                          json={'expectedRevision': 1, 'plate': '1', **slice_profile_ref(profile[0])})
        assert refusal['code'] == 'GENERATED_DIMENSIONS_UNREVIEWED'
    reviewed = request(client, 'POST', endpoint + '/readiness/dimensions', json={'expectedRevision': 1, 'reviewedDimensions': True})
    assert reviewed['dimensionReviewPending'] is False and reviewed['currentRevision'] == 2
    resized = wait_job(client, preview(client, reviewed, 'scale', {'factors': [2, 1, 1]}))['result']
    updated = request(client, 'POST', endpoint + '/operations/apply', json={'previewId': resized['previewId'], 'expectedRevision': 2})
    assert updated['dimensionReviewPending'] and updated['scene']['objects'][0]['dimensions'] == pytest.approx([40, 20, 20])


def test_parametric_template_step_export(studio):
    _, client = studio
    project = request(client, 'POST', '/projects', expected=201, json={'title': 'Editable bracket fixture'})
    endpoint = '/projects/' + project['id']
    result = wait_job(client, request(client, 'POST', endpoint + '/operations/preview', expected=202, json={
        'commandId': 'template-fixture', 'projectId': project['id'], 'expectedRevision': 1, 'source': 'user',
        'operation': 'createTemplate', 'parameters': {'template': 'bracket', 'parameters': {'width': 35}}, 'selections': [],
    }))['result']
    updated = request(client, 'POST', endpoint + '/operations/apply', json={'previewId': result['previewId'], 'expectedRevision': 1})
    part = updated['scene']['objects'][0]
    assert part['kind'] == 'parametric' and part['featureGraph']['parameters']['width'] == 35
    output = wait_job(client, request(client, 'POST', '/exports', expected=202, json={
        'projectId': project['id'], 'format': 'step', 'objectId': part['objectId'],
    }))['result']
    blob = client.get('/api/v1/assets/' + output['assetId']).content
    assert blob.startswith(b'ISO-10303-21;')
    roundtrip = imported(client, name='bracket.step', data=blob)
    modified = request(client, 'GET', '/projects/' + roundtrip['projectId'])['scene']['objects'][0]
    assert modified['kind'] == 'imported_solid' and modified['dimensions'] == pytest.approx(part['dimensions'], abs=.02)


def test_fit_coupon_exports_both_pieces_from_the_applied_revision(studio):
    app, client = studio
    project = request(client, 'POST', '/projects', expected=201, json={'title': 'Fit coupon fixture'})
    endpoint = '/projects/' + project['id']
    draft = wait_job(client, request(client, 'POST', endpoint + '/operations/preview', expected=202, json={
        'commandId': 'coupon-fixture', 'projectId': project['id'], 'expectedRevision': 1, 'source': 'user',
        'operation': 'createFitCoupon', 'parameters': {'pegDiameter': 8, 'diametralClearance': .30, 'origin': [24, 32, 0]},
    }))['result']
    assert request(client, 'GET', endpoint)['scene']['objects'] == []
    saved = request(client, 'POST', endpoint + '/operations/apply', json={'previewId': draft['previewId'], 'expectedRevision': 1})
    assert saved['currentRevision'] == 2
    part, = saved['scene']['objects']
    assert part == draft['scene']['objects'][0]
    assert part['geometryReport']['fitCoupon'] == {'pegDiameterMm': 8, 'holeDiameterMm': 8.3,
                                                  'diametralClearanceMm': .3, 'centerSpacingMm': 20}
    output = wait_job(client, request(client, 'POST', '/exports', expected=202, json={
        'projectId': project['id'], 'revision': 2, 'format': 'step', 'objectId': part['objectId'],
    }))['result']
    asset = client.get('/api/v1/assets/' + output['assetId'])
    assert asset.status_code == 200 and asset.content.startswith(b'ISO-10303-21;')
    restored = imported(client, name='coupon.step', data=asset.content)
    scene = request(client, 'GET', '/projects/' + restored['projectId'])['scene']
    pieces = sorted(scene['objects'], key=lambda item: item['bounds'][0][0])
    assert len(pieces) == 2 and set(scene['plates'][0]['objectIds']) == {p['objectId'] for p in pieces}
    for piece, wanted in zip(pieces, ([[24, 32, 0], [40, 48, 8]], [[44, 32, 0], [60, 48, 3]])):
        assert piece['kind'] == 'imported_solid' and 'featureGraph' not in piece
        assert 'fitCoupon' not in piece['geometryReport']
        for bound, nominal in zip(piece['bounds'], wanted):
            assert bound == pytest.approx(nominal, abs=.025)
    assert request(client, 'GET', endpoint)['scene']['objects'] == [part]
    with app.state.db.read() as conn:
        assert conn.execute('SELECT count(*) FROM slice_artifacts').fetchone()[0] == 0
