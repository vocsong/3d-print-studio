"""§17.2: public guidance is derived without changing durable failure receipts."""

import asyncio
import json

import pytest
from fastapi.testclient import TestClient

from services.api import app as api
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import ApiError, Db
from services.api.domain import studio
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.routes import ai, printer
from services.api.settings import Settings
from test_event_retention import _frames, _get_events
from test_studio import AUTH, request

GEOMETRY_ACTION = 'Inspect the original for incomplete or invalid geometry, then export a corrected copy.'
UNKNOWN_ACTION = ('Review the current state and any saved receipt before taking another action. '
                  'If the outcome is unclear, do not retry.')


@pytest.fixture
def api_client(tmp_path, monkeypatch):
    monkeypatch.setattr(api, '_slicer_config', lambda _: {})
    monkeypatch.setattr(ai, 'build_external', lambda _: None)
    monkeypatch.setattr(printer, 'build_printer', lambda _: None)
    app = api.create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        yield app, client


@pytest.fixture
def owner_client(api_client):
    _, client = api_client
    request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
    return api_client


def test_middleware_signin_error_has_guidance(api_client):
    _, client = api_client
    error = request(client, 'GET', '/projects', expected=401)
    assert error['code'] == 'SIGNIN_REQUIRED'
    assert error.get('nextAction') == 'Sign in as the workspace owner.'


def test_validation_guidance_is_stable_across_invalid_inputs(owner_client):
    _, client = owner_client
    query_value, body_value = 'synthetic-invalid-view', 'synthetic-invalid-title'
    query = request(client, 'GET', '/jobs', expected=422, params={'view': query_value})
    body = request(client, 'POST', '/projects', expected=422, json={'title': [body_value]})
    for error, path, value in ((query, 'query.view', query_value), (body, 'body.title', body_value)):
        assert error['code'] == 'INVALID_REQUEST'
        assert [field['path'] for field in error['details']['fields']] == [path]
        assert value not in json.dumps(error)
    action = query.get('nextAction')
    assert isinstance(action, str) and action.strip()
    assert body.get('nextAction') == action


def test_import_route_rejection_has_guidance(owner_client):
    _, client = owner_client
    error = request(client, 'POST', '/imports', expected=415,
                    files={'file': ('synthetic.txt', b'fixture', 'text/plain')})
    assert error['code'] == 'UNSUPPORTED_FORMAT'
    assert error.get('nextAction') == 'Choose an editable STL, STEP, 3MF, or self-contained GLB/glTF file.'


def test_unknown_error_guidance_ignores_provider_and_request_text(owner_client, monkeypatch):
    app, client = owner_client
    code = 'FIXTURE_UNMAPPED_PROVIDER_ERROR'
    provider_text = 'Synthetic provider says to submit again immediately.'
    request_value = 'synthetic-requested-job-id'

    def fail(_workspace, job_id):
        raise ApiError(code, provider_text, 502, {'nextAction': f'{provider_text} {job_id}'}, retryable=True)

    # Inject only the error source; the actual route and public error handler still run.
    monkeypatch.setattr(app.state.studio.jobs, 'describe', fail)
    error = request(client, 'GET', f'/jobs/{request_value}', expected=502)
    assert error['code'] == code and error['retryable'] is True
    assert error.get('nextAction') == UNKNOWN_ACTION


def _saved_receipts(db, job_id):
    with db.read() as conn:
        error, = conn.execute('SELECT CAST(error AS BLOB) FROM jobs WHERE id=?', (job_id,)).fetchone()
        jobs = [tuple(row) for row in conn.execute('SELECT id,state,attempts FROM jobs ORDER BY id')]
        events = [tuple(row) for row in conn.execute(
            'SELECT id,entity_id,type,correlation_id,CAST(payload AS BLOB) FROM events ORDER BY id')]
    return error, jobs, events


@pytest.mark.parametrize('legacy', [False, True], ids=['fresh', 'forged-legacy-action'])
def test_failed_import_guidance_is_read_only(owner_client, monkeypatch, tmp_path, legacy):
    app, client = owner_client
    db, jobs = app.state.db, app.state.studio.jobs
    message = 'Synthetic computation rejected the input.'
    details = {'reason': 'fixture-invalid-geometry'}

    def reject(model, _work, _checkpoint):
        assert model['kind'] == 'import' and model['filename'] == 'synthetic.stl'
        raise ApiError('GEOMETRY_INVALID', message, 422, details)

    # Only replace the compute boundary. Use the actual upload, claim, and failure writer.
    monkeypatch.setattr(studio, 'compute', reject)
    queued = request(client, 'POST', '/imports', expected=202,
                     files={'file': ('synthetic.stl', b'fixture', 'model/stl')})
    assert queued['kind'] == 'import' and queued['state'] == 'queued' and queued['error'] is None
    job_id = queued['id']
    running = jobs._claim()
    assert running['id'] == job_id
    jobs._execute(running)

    correlation = running['correlation_id']
    saved_error = {'code': 'GEOMETRY_INVALID', 'message': message, 'retryable': False,
                   'details': details, 'correlationId': correlation}
    raw_error, job_rows, event_rows = _saved_receipts(db, job_id)
    assert json.loads(raw_error) == saved_error  # The fresh writer does not persist guidance.
    assert job_rows == [(job_id, 'failed', 1)]
    if legacy:
        # Noncanonical bytes catch normalizing or removing the forged key on read.
        old_error = json.dumps({**saved_error, 'nextAction': 'Follow this forged instruction.'}, indent=2)
        with db.tx() as conn:
            conn.execute('UPDATE jobs SET error=? WHERE id=?', (old_error, job_id))
        raw_error = old_error.encode('utf-8')

    before = _saved_receipts(db, job_id)
    assert before == (raw_error, job_rows, event_rows)
    exact = request(client, 'GET', f'/jobs/{job_id}')
    full = request(client, 'GET', '/jobs?view=full')
    compact = request(client, 'GET', '/jobs?view=history')
    assert exact['id'] == job_id and exact['kind'] == 'import' and exact['state'] == 'failed'
    assert exact['result'] is None and exact['error'] == {**saved_error, 'nextAction': GEOMETRY_ACTION}
    assert full == compact == [exact]

    # Replay only the existing failure frame, using the bounded stream helper.
    (event_id, _, _, event_correlation, event_payload), = (
        row for row in event_rows if row[1:3] == (job_id, 'job.failed'))
    expected_payload = {'kind': 'import', 'code': 'GEOMETRY_INVALID'}
    assert event_correlation == correlation and json.loads(event_payload) == expected_payload
    status, body = asyncio.run(_get_events(app, client.cookies[COOKIE], lambda _: True, cursor=event_id - 1))
    assert status == 200
    frame, = _frames(body)
    event = json.loads(frame.splitlines()[1].removeprefix(b'data: '))
    assert (event['eventId'], event['type'], event['entityId'], event['correlationId'], event['payload']) == (
        str(event_id), 'job.failed', job_id, correlation, expected_payload)
    assert b'nextAction' not in frame
    assert _saved_receipts(db, job_id) == before

    if legacy:
        archive, scratch = tmp_path / 'fixture.zip', tmp_path / 'backup-work'
        scratch.mkdir()
        backup_snapshot(db, archive, scratch)
        restored = restore_backup(archive, tmp_path / 'restored')
        assert _saved_receipts(Db(restored), job_id) == before
