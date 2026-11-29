"""§17.1: explicit recovery of a failed local slice, not a replay of any print action."""

import errno
import json
import socket
import subprocess
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from threading import Barrier, Event, get_ident, local

import pytest
from fastapi.testclient import TestClient

from services.api import core
from services.api.adapters import slicers
from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.domain import slice_integration
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.settings import Settings
from test_slice_publication import PROFILE, WORKER_FILES, assert_unpublished, enqueue, rig as rig
from test_studio import AUTH, H, request, slice_profile_ref, wait_job


@pytest.fixture(autouse=True)
def offline(monkeypatch):
    attempts = []
    pairing = local()
    socketpair = socket.socketpair

    def forbid(operation):
        def denied(*_args, **_kwargs):
            # Don't retain any arguments (hosts, commands, connection details).
            attempts.append(operation)
            raise AssertionError(f'Unexpected {operation} in local slice retry test')
        return denied

    def pair(*args, **kwargs):
        # Windows asyncio uses a loopback socketpair for its own wakeup pipe.
        pairing.active = True
        try:
            return socketpair(*args, **kwargs)
        finally:
            pairing.active = False

    def guard(operation):
        original = getattr(socket.socket, operation)
        denied = forbid(f'socket.{operation}')

        def checked(sock, *args, **kwargs):
            if sock.family in (socket.AF_INET, socket.AF_INET6) and not getattr(pairing, 'active', False):
                denied()
            return original(sock, *args, **kwargs)
        return checked

    monkeypatch.setattr(socket, 'socketpair', pair)
    monkeypatch.setattr(socket, 'getaddrinfo', forbid('DNS lookup'))
    for operation in ('connect', 'connect_ex', 'sendto'):
        monkeypatch.setattr(socket.socket, operation, guard(operation))
    yield forbid
    assert attempts == []  # A worker or adapter might have caught the guard's exception.


@pytest.fixture
def local_slice(rig, monkeypatch, offline):
    # The shared rig has already imported the fixture mesh in a Python child.
    # Slice attempts must use its synthetic output, never launch another process.
    monkeypatch.setattr(subprocess, 'Popen', offline('subprocess launch'))
    return rig


def _retry_path(job_id):
    return f'/jobs/{job_id}/retry-slice'


def _retry(client, job_id, *, expected=202, **kwargs):
    return request(client, 'POST', _retry_path(job_id), expected=expected, **kwargs)


def _linked_failure(failed, retry_id):
    action = 'Free space on Studio’s state volume and review the existing retry in History. Do not submit another retry for this failure.'
    return failed | {'sliceRetryId': retry_id, 'error': failed['error'] | {'nextAction': action}}


def _disk_failed(rig, monkeypatch, *, body=None):
    app, client, project = rig
    copy = core.shutil.copyfileobj

    def fail_preview(source, target, length):
        if Path(source.name).name == 'fixture.preview.json':
            target.write(source.read(4))
            raise OSError(errno.ENOSPC, 'synthetic preview volume full')
        return copy(source, target, length)

    with monkeypatch.context() as patch:
        patch.setattr(core.shutil, 'copyfileobj', fail_preview)
        queued = (enqueue(client, project) if body is None else
                  request(client, 'POST', f'/projects/{project}/slices', expected=202, json=body))
        failed = wait_job(client, queued, status='failed')
    assert failed['attempts'] == 1 and not failed['cancelRequested']
    assert failed['error']['code'] == 'INSUFFICIENT_DISK' and failed['error']['retryable'] is True
    assert_unpublished(app, failed)
    assert failed.get('sliceRetryId') is None
    assert not list(app.state.assets.root.rglob('.incoming-*'))
    return failed


def _snapshot(app):
    # Compare durable effects, including jobs, events, bindings, and external/print journals.
    with app.state.db.read() as conn:
        return core.digest(list(conn.iterdump()))


def _jobs(app, *job_ids):
    with app.state.db.read() as conn:
        return [dict(conn.execute('SELECT * FROM jobs WHERE id=?', (job_id,)).fetchone()) for job_id in job_ids]


def _assert_refused(app, client, job_id, status, code, **kwargs):
    before = _snapshot(app)
    assert _retry(client, job_id, expected=status, **kwargs)['code'] == code
    assert _snapshot(app) == before


def _scene(conn, project, revision):
    return json.loads(conn.execute('SELECT scene FROM revisions WHERE project_id=? AND number=?',
                                   (project, revision)).fetchone()[0])


def _compact_history(app, client, workspace, monkeypatch):
    read = app.state.db.read
    reads, caller = [], get_ident()

    def count_select(statement):
        if statement.lstrip().upper().startswith(('SELECT', 'WITH')):
            reads.append(1)  # Keep only the count, not expanded SQL or parameters.

    @contextmanager
    def trace():
        with read() as conn:
            if get_ident() == caller:
                conn.set_trace_callback(count_select)
            yield conn

    with monkeypatch.context() as patch:
        patch.setattr(app.state.db, 'read', trace)
        history = app.state.studio.jobs.history(workspace)
    assert reads == [1], 'The retry link must not add a query per History row'
    assert request(client, 'GET', '/jobs?view=history') == history
    return {job['id']: job for job in history}


def test_concurrent_retry_binds_one_new_job_and_publishes_one_pair(local_slice, monkeypatch):
    app, client, project = local_slice
    project_path = f'/projects/{project}'
    plate = 'fixture-edited-plate'
    with app.state.db.tx() as conn:
        workspace, = conn.execute('SELECT workspace_id FROM owners').fetchone()
        scene = _scene(conn, project, 1)
        scene['plates'][0]['id'] = plate
        scene['objects'][0]['matrix'][12] += 4.0
        scene['objects'][0]['displayColor'] = '#123456'
        studio = app.state.studio
        studio.append(conn, studio.row(conn, workspace, project), scene, {'source': 'user', 'operation': 'fixture'}, 'fixture')
    body = {'expectedRevision': 2, 'plate': plate, 'options': {'acknowledgeGeometryOnly': True}, **slice_profile_ref(PROFILE)}
    failed = _disk_failed(local_slice, monkeypatch, body=body)
    failed_id = failed['id']
    original, = _jobs(app, failed_id)
    compact_before = {job['id']: job for job in request(client, 'GET', '/jobs?view=history')}
    assert compact_before[failed_id] == failed
    assert {job['id'] for job in compact_before.values() if job['kind'] == 'slice'} == {failed_id}

    stage, compute = app.state.assets.stage, slice_integration.compute
    staged, resume = Event(), Event()
    writes, inputs = [], []

    def observe(data, *args, **kwargs):
        inputs.append((data['scene'], data['plate'], set(data['assets'])))
        return compute(data, *args, **kwargs)

    def track_stage(path, filename, mime, kind, provenance):
        item = stage(path, filename, mime, kind, provenance)
        writes.append((provenance['jobId'], kind))
        if kind == 'toolpath':
            staged.set()
            assert resume.wait(20), 'Test did not release slice publication'
        return item

    monkeypatch.setattr(app.state.assets, 'stage', track_stage)
    monkeypatch.setattr(slice_integration, 'compute', observe)
    barrier = Barrier(4, timeout=10)

    def admit():
        barrier.wait()
        return _retry(client, failed_id)

    try:
        with ThreadPoolExecutor(max_workers=4) as pool:
            calls = [pool.submit(admit) for _ in range(4)]
            jobs = [call.result(timeout=18) for call in calls]
        retry_id = jobs[0]['id']
        assert retry_id != failed_id
        assert {job['id'] for job in jobs} == {retry_id}
        for job in jobs:
            assert job.keys() == failed.keys()
            assert job['kind'] == 'slice' and job['state'] in ('queued', 'running')
            assert job['error'] is None and job['result'] is None and not job['cancelRequested']
        assert staged.wait(10), 'Retry did not stage both fixture outputs'
        assert_unpublished(app, request(client, 'GET', f'/jobs/{retry_id}'))
        assert _retry(client, failed_id)['id'] == retry_id
        _assert_refused(app, client, retry_id, 409, 'SLICE_RETRY_UNAVAILABLE')  # Still running.

        linked = _linked_failure(failed, retry_id)
        assert request(client, 'GET', f'/jobs/{failed_id}') == linked
        assert _compact_history(app, client, workspace, monkeypatch)[failed_id] == linked
        saved_original, saved_retry = _jobs(app, failed_id, retry_id)
        assert saved_original == original
        assert json.loads(saved_retry['payload']) == json.loads(original['payload']) == {
            **body, 'projectId': project, 'profileSnapshot': PROFILE,
        }
        with app.state.db.read() as conn:
            assert [tuple(row) for row in conn.execute('SELECT failed_job_id,retry_job_id FROM local_slice_retries')] == [
                (failed_id, retry_id),
            ]
    finally:
        resume.set()

    completed = wait_job(client, jobs[0])
    assert completed['attempts'] == 1
    result = completed['result']
    assert (result['id'], result['projectId'], result['revision'], result['projectPlate']) == (retry_id, project, 2, plate)
    assert result['provenance']['profile'] == PROFILE
    (actual_scene, actual_plate, input_assets), = inputs
    assert (actual_scene, actual_plate) == (scene, plate)
    assert scene['objects'][0]['meshAssetId'] in input_assets
    assert input_assets.isdisjoint(scene['originalAssetIds'])
    _assert_refused(app, client, retry_id, 409, 'SLICE_RETRY_UNAVAILABLE')  # Already completed.

    monkeypatch.setattr(slicers, 'profiles', lambda _: [PROFILE | {'profileHash': 'c' * 64}])
    before = _snapshot(app)
    assert _retry(client, failed_id) == completed  # Later profile drift doesn't invalidate the receipt.
    assert _snapshot(app) == before
    restored = request(client, 'POST', f'{project_path}/history/restore', json={'revision': 1, 'expectedRevision': 2})
    assert restored['currentRevision'] == 3
    before = _snapshot(app)
    assert _retry(client, failed_id) == request(client, 'GET', f'/jobs/{retry_id}') == completed
    assert _snapshot(app) == before
    assert request(client, 'GET', f'/jobs/{failed_id}') == linked
    assert _jobs(app, failed_id) == [original]
    assert writes == [(retry_id, 'slice'), (retry_id, 'toolpath')]

    with app.state.db.read() as conn:
        receipt, = conn.execute('SELECT * FROM slice_artifacts').fetchall()
        assert receipt['id'] == retry_id and json.loads(receipt['payload']) == result
        assets = {row['kind']: row['id'] for row in conn.execute("SELECT kind,id FROM assets WHERE kind IN ('slice','toolpath')")}
        assert conn.execute("SELECT COUNT(*) FROM assets WHERE kind IN ('slice','toolpath')").fetchone()[0] == 2
        assert assets == {'slice': result['assetId'], 'toolpath': result['previewAssetId']}
        events = conn.execute('SELECT entity_id,type FROM events WHERE entity_id IN (?,?)', (failed_id, retry_id))
        queued = [(job_id, kind) for job_id, kind in events if kind == 'job.queued']
        assert {job_id for job_id, _ in queued} == {failed_id, retry_id} and len(queued) == 2
        assert {row[0] for row in conn.execute('SELECT kind FROM jobs')} == {'import', 'slice'}
        assert conn.execute("SELECT COUNT(*) FROM jobs WHERE kind='slice'").fetchone()[0] == 2
        for table in ('print_intents', 'print_attempts', 'printer_job_actions', 'generation_jobs', 'conversation_transfers'):
            assert conn.execute(f'SELECT 1 FROM {table}').fetchone() is None
    for asset_id, content in zip((result['assetId'], result['previewAssetId']), WORKER_FILES.values(), strict=True):
        response = client.get(f'/api/v1/assets/{asset_id}')
        assert response.status_code == 200 and response.content == content


def test_retry_recovers_link_committed_during_failed_profile_lookup(local_slice, monkeypatch):
    app, client, _ = local_slice
    failed_id = _disk_failed(local_slice, monkeypatch)['id']
    profiles = slicers.profiles
    looking_up, release = Event(), Event()

    def fail_first_lookup(config):
        if looking_up.is_set():
            return profiles(config)
        looking_up.set()
        if not release.wait(45):
            pytest.fail('Request B did not finish while request A was stalled')
        raise slicers.SliceError('capability_invalid', 'synthetic capability read failure')

    monkeypatch.setattr(slicers, 'profiles', fail_first_lookup)
    with ThreadPoolExecutor(max_workers=1) as pool:
        late = pool.submit(_retry, client, failed_id)
        try:
            # A has read the real eligible source without a link and reached _slice_profile.
            assert looking_up.wait(10), 'Request A did not reach profile discovery'
            admitted = _retry(client, failed_id)
            retry_id = admitted['id']
            assert retry_id != failed_id
            assert request(client, 'GET', f'/jobs/{failed_id}')['sliceRetryId'] == retry_id
            completed = wait_job(client, admitted)
        finally:
            release.set()
        assert late.result(timeout=10) == completed

    result = completed['result']
    with app.state.db.read() as conn:
        assert {row['id'] for row in conn.execute("SELECT id FROM jobs WHERE kind='slice'")} == {failed_id, retry_id}
        receipt, = conn.execute('SELECT id,payload FROM slice_artifacts').fetchall()
        assert receipt['id'] == retry_id and json.loads(receipt['payload']) == result
        assets = conn.execute("SELECT kind,id FROM assets WHERE kind IN ('slice','toolpath') ORDER BY kind")
        assert [tuple(row) for row in assets] == [('slice', result['assetId']), ('toolpath', result['previewAssetId'])]


def test_retry_profile_lookup_failure_without_link_does_not_write(local_slice, monkeypatch):
    app, client, _ = local_slice
    failed_id = _disk_failed(local_slice, monkeypatch)['id']

    def fail_lookup(_):
        raise slicers.SliceError('capability_invalid', 'synthetic capability read failure')

    monkeypatch.setattr(slicers, 'profiles', fail_lookup)
    _assert_refused(app, client, failed_id, 500, 'INTERNAL_ERROR')


@pytest.mark.parametrize('change', [
    pytest.param("kind='export'", id='non-slice-with-same-error'),
    pytest.param("state='cancelled'", id='cancelled-state'),
    pytest.param('cancel_requested=1', id='cancel-flag-on-failure'),
    pytest.param("result='{}'", id='pending-result'),
    pytest.param('attempts=0', id='never-attempted'),
    pytest.param("lease_owner='fixture-worker',lease_until=unixepoch()+300", id='live-lease-on-failure'),
    pytest.param("error=json_set(error,'$.code','WORKER_CRASH')", id='other-retryable-error'),
    pytest.param("error=json_set(error,'$.retryable',json('false'))", id='not-retryable'),
    pytest.param("error=json_set(error,'$.retryable',1)", id='retryable-not-boolean'),
    pytest.param("error=json_set(error,'$.correlationId','r.fixture-mismatch')", id='wrong-error-correlation'),
    pytest.param("payload='{'", id='malformed-saved-json'),
    pytest.param("payload=json_remove(payload,'$.engine','$.variant','$.profileHash')", id='legacy-unbound-request'),
    pytest.param("payload=json_remove(payload,'$.profileSnapshot')", id='missing-profile-snapshot'),
    pytest.param("payload=json_set(payload,'$.profileSnapshot',json('[]'))", id='bad-profile-snapshot'),
    pytest.param("payload=json_remove(payload,'$.profileSnapshot.material')", id='missing-snapshot-material'),
    pytest.param("payload=json_set(payload,'$.engine','orca')", id='request-snapshot-engine-mismatch'),
    pytest.param("payload=json_set(payload,'$.assetId',(SELECT id FROM assets WHERE kind='original'))",
                 id='source-file-override'),
])
def test_retry_refuses_unsafe_saved_jobs_without_writing(local_slice, monkeypatch, change):
    app, client, _ = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    with app.state.db.tx() as conn:
        conn.execute(f'UPDATE jobs SET {change} WHERE id=?', (failed['id'],))
    _assert_refused(app, client, failed['id'], 409, 'SLICE_RETRY_UNAVAILABLE')


def test_retry_refuses_failed_job_with_published_slice_row_even_without_result(local_slice, monkeypatch):
    app, client, project = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    published = wait_job(client, enqueue(client, project))
    with app.state.db.tx() as conn:
        # Keep this row otherwise eligible, including its own error correlation.
        conn.execute("UPDATE jobs SET state='failed', result=NULL, error=json_set(?, '$.correlationId', correlation_id) "
                     'WHERE id=?', (core.json_text(failed['error']), published['id']))
    _assert_refused(app, client, published['id'], 409, 'SLICE_RETRY_UNAVAILABLE')


@pytest.mark.parametrize(('field', 'value'), [
    pytest.param('profileHash', 'c' * 64, id='effective-hash'),
    pytest.param('variant', 'updated-fixture', id='engine-variant'),
])
def test_first_retry_rechecks_installed_profile(local_slice, monkeypatch, field, value):
    app, client, _ = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    monkeypatch.setattr(slicers, 'profiles', lambda _: [PROFILE | {field: value}])
    _assert_refused(app, client, failed['id'], 409, 'SLICE_PROFILE_CHANGED')


def test_first_retry_rechecks_revision_and_cannot_be_retargeted(local_slice, monkeypatch):
    app, client, project = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    newer = request(client, 'POST', f'/projects/{project}/history/restore', json={'revision': 1, 'expectedRevision': 1})
    assert newer['currentRevision'] == 2
    _assert_refused(app, client, failed['id'], 409, 'STALE_PROJECT_REVISION')

    # This is not an alternate admission API. A supplied body may be rejected
    # or ignored, but must not override the saved revision and admit a retry.
    before = _snapshot(app)
    response = client.post('/api/v1' + _retry_path(failed['id']), headers=H,
                           json={'expectedRevision': 2, 'plate': '1', **slice_profile_ref(PROFILE)})
    assert response.status_code in (400, 409, 422), response.text
    assert _snapshot(app) == before


@pytest.mark.parametrize('code', ['EMPTY_PLATE', 'PROFILE_MATERIAL_MISMATCH', 'PRESERVATION_REVIEW_REQUIRED'])
def test_first_retry_rechecks_current_plate_material_and_acknowledgement(local_slice, monkeypatch, code):
    app, client, project = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    # Keep the revision current to exercise the selection gate independently of the stale check.
    with app.state.db.tx() as conn:
        scene = _scene(conn, project, 1)
        if code == 'EMPTY_PLATE':
            scene['plates'][0]['objectIds'] = []
        elif code == 'PROFILE_MATERIAL_MISMATCH':
            scene['objects'][0]['filamentId'] = 'fixture-petg'
            scene['filaments'].append({'id': 'fixture-petg', 'material': 'PETG', 'color': '#123456'})
        else:
            scene['objects'][0]['displayColor'] = '#123456'
        conn.execute('UPDATE revisions SET scene=? WHERE project_id=? AND number=1', (core.json_text(scene), project))
    _assert_refused(app, client, failed['id'], 422, code)


def test_unknown_or_foreign_failed_job_is_not_found_even_after_binding(local_slice, monkeypatch):
    app, client, _ = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    _assert_refused(app, client, core.new_id(), 404, 'JOB_NOT_FOUND')
    foreign_owner, foreign_workspace, now = 'other-fixture-owner', core.new_id(), core.utcnow()
    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (foreign_workspace, 'Other fixture workspace', now))
        conn.execute('INSERT INTO owners VALUES (?,?,?,?)', (foreign_owner, foreign_workspace, 'unused fixture hash', now))
    foreign_headers = {'Cookie': f'{COOKIE}={app.state.auth.issue(foreign_owner)}'}
    assert request(client, 'GET', '/auth/session', headers=foreign_headers)['owner'] == foreign_owner
    _assert_refused(app, client, failed['id'], 404, 'JOB_NOT_FOUND', headers=foreign_headers)
    retry = wait_job(client, _retry(client, failed['id']))
    _assert_refused(app, client, failed['id'], 404, 'JOB_NOT_FOUND', headers=foreign_headers)
    assert request(client, 'GET', '/jobs?view=history', headers=foreign_headers) == []
    assert request(client, 'GET', f'/jobs/{failed["id"]}')['sliceRetryId'] == retry['id']


def test_failed_binding_write_rolls_back_new_job_and_queue_event(local_slice, monkeypatch):
    app, client, _ = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    with app.state.db.tx() as conn:
        assert conn.execute('SELECT 1 FROM schema_migrations WHERE name=?', ('050_local_slice_retries.sql',)).fetchone()
        conn.execute("""CREATE TRIGGER reject_fixture_binding BEFORE INSERT ON local_slice_retries
                        BEGIN SELECT RAISE(ABORT, 'synthetic retry binding write failure'); END;""")
    before = _snapshot(app)
    try:
        response = client.post('/api/v1' + _retry_path(failed['id']), headers=H)
        assert response.status_code >= 400, response.text
        assert _snapshot(app) == before
        assert request(client, 'GET', f'/jobs/{failed["id"]}') == failed
        assert_unpublished(app, failed)
    finally:
        with app.state.db.tx() as conn:
            conn.execute('DROP TRIGGER reject_fixture_binding')
    retry = wait_job(client, _retry(client, failed['id']))
    assert request(client, 'GET', f'/jobs/{failed["id"]}')['sliceRetryId'] == retry['id']


def test_backup_restore_keeps_retry_binding_but_not_owner_session(local_slice, monkeypatch, tmp_path):
    app, client, _ = local_slice
    failed = _disk_failed(local_slice, monkeypatch)
    retry = wait_job(client, _retry(client, failed['id']))
    archive, scratch = tmp_path / 'fixture.zip', tmp_path / 'scratch'
    scratch.mkdir()
    backup_snapshot(app.state.db, archive, scratch)
    restored = restore_backup(archive, tmp_path / 'restored')
    monkeypatch.setattr(slicers, 'profiles', lambda _: [])

    restored_app = create_app(Settings(restored), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(restored_app, cookies={COOKIE: client.cookies.get(COOKIE)}) as reopened:
        assert _retry(reopened, failed['id'], expected=401)['code'] == 'SIGNIN_REQUIRED'
        assert request(reopened, 'POST', '/auth/login', json=AUTH)['owner'] == AUTH['username']
        before = _snapshot(restored_app)
        assert _retry(reopened, failed['id']) == retry
        linked = _linked_failure(failed, retry['id'])
        assert request(reopened, 'GET', f'/jobs/{failed["id"]}') == linked
        assert linked in request(reopened, 'GET', '/jobs?view=history')
        assert _snapshot(restored_app) == before
    assert (restored / 'restore-hold').is_file()
