"""Completed print readback requires the saved receipt for a verified local observation."""

from contextlib import nullcontext
from dataclasses import asdict, dataclass
from datetime import datetime, timedelta
from unittest.mock import MagicMock, Mock, patch

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from services.api.adapters.printers import Job, Observation, UploadReceipt
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import digest, file_hash, json_text, new_id, utcnow
from services.api.domain.printer_dispatch import START_TTL
from services.api.domain.printer_types import IntentInput, iso, obj, prepare
from services.api.settings import Settings
from test_printer_workflows import CID
from test_queued_slice import FILAMENT, _expect_error, _project, _publish_slice, _snapshot

COMPLETED = 'COMPLETED_REPORTED'
SERIAL, MODEL = 'fixture-completed-printer', 'P2S Simulator'
APPROVED_AT = 1_700_000_000.0
MARKER = APPROVED_AT + 1
# A print can finish after the deadline for sending its start command.
COMPLETED_AT = APPROVED_AT + START_TTL + 120


def _slice_url(printer_id, job_id):
    return f'/api/v1/printers/{printer_id}/history/{job_id}/slice'


@dataclass(frozen=True)
class Ledger:
    app: FastAPI
    client: TestClient
    workspace: str
    foreign_workspace: str

    def get(self, path, *, signed_in=True):
        # Stub principal lookup only: keep the real auth middleware and workspace scoping.
        # The anonymous case runs with the real lookup and no cookie.
        principal = {'username': 'synthetic-owner', 'workspace_id': self.workspace}
        lookup = patch.object(self.app.state.auth, 'lookup', return_value=principal) if signed_in else nullcontext()
        before = _snapshot(self.app.state.db)
        with lookup:
            response = self.client.get(path)
        assert _snapshot(self.app.state.db) == before
        return response


@dataclass(frozen=True)
class Submission:
    workspace: str
    printer_id: str
    job_id: str
    attempt_id: str
    intent_id: str
    fingerprint: str
    receipt: dict

    @property
    def url(self):
        return _slice_url(self.printer_id, self.job_id)


@pytest.fixture
def ledger(tmp_path, monkeypatch):
    app = create_app(Settings(tmp_path / 'state', web=tmp_path / 'no-web'),
                     secret_store=MemorySecrets(), start_workers=False)
    workspace, foreign = new_id(), new_id()
    with TestClient(app) as client:
        db, service = app.state.db, app.state.printer
        with db.tx() as conn:
            conn.executemany('INSERT INTO workspaces VALUES (?,?,?)',
                             [(workspace, 'Local fixture', utcnow()), (foreign, 'Foreign fixture', utcnow())])
        assert not service.owns_transport
        forbidden = Mock(side_effect=AssertionError('Readback must not coordinate, observe or start a printer'))
        guard = MagicMock()
        guard.__enter__.side_effect = guard.acquire.side_effect = forbidden
        # Restore the real locks before the app's workerless lifespan closes the coordinator.
        with monkeypatch.context() as offline:
            for name in ('_gate', '_observer_guard', '_dispatch_guard'):
                offline.setattr(service, name, guard)
            for name in ('_adapter', '_need_owner', '_observe_under_gate', 'observe_once', 'start',
                         'preflight', 'submit', 'dispatch_once', 'create_intent', 'set_queue'):
                offline.setattr(service, name, forbidden)
            offline.setattr(service._lock, 'acquire', forbidden)
            yield Ledger(app, client, workspace, foreign)
            forbidden.assert_not_called()
            assert not service.owns_transport and not service._lock.path.exists()


def _insert_consumed_intent(conn, assets, workspace, printer_id, receipt, tray='tray-B'):
    """Use the real preparation contract without ever adding an item to the printer queue."""
    request = IntentInput(printerId=printer_id, sliceArtifactId=receipt['id'], mapping=[
        {'projectFilamentId': FILAMENT, 'material': 'PLA', 'amsUnitId': 'sim-ams', 'trayId': tray,
         'inventoryRevision': 1},
    ])
    artifact = conn.execute('SELECT * FROM slice_artifacts WHERE id=?', (receipt['id'],)).fetchone()
    archive = assets.get(workspace, receipt['assetId'], conn)
    prepared = prepare(artifact, archive, request)
    ident, fingerprint = new_id(), digest(prepared)
    conn.execute('''INSERT INTO print_intents(id,workspace_id,printer_id,slice_artifact_id,prepared,fingerprint,created_at)
                    VALUES (?,?,?,?,?,?,?)''',
                 (ident, workspace, printer_id, receipt['id'], json_text(prepared), fingerprint, iso(APPROVED_AT)))
    return ident, fingerprint


def _seed_submission(ledger, tmp_path, workspace):
    db, studio, service, assets = (ledger.app.state.db, ledger.app.state.studio, ledger.app.state.printer,
                                   ledger.app.state.assets)
    project = _project(studio, workspace)
    receipt = _publish_slice(studio, tmp_path, workspace, project['id'], project['currentRevision'])
    printer_id, attempt_id, job_id = new_id(), new_id(), new_id()
    prior = Observation('READY', sampled_at=APPROVED_AT, serial=SERIAL, model=MODEL,
                        identity_verified=True, execution='IDLE', inventory_complete=True)
    with db.tx() as conn:
        # The saved approval had an observation owner, but this app never owns the transport.
        conn.execute('''INSERT INTO printers(id,workspace_id,name,adapter,serial,inventory_revision,
                        observation,observation_owner,created_at) VALUES (?,?,?,'simulator',?,1,?,?,?)''',
                     (printer_id, workspace, 'Synthetic printer', SERIAL, json_text(asdict(prior)),
                      'synthetic-historical-coordinator', iso(APPROVED_AT)))
        intent_id, fingerprint = _insert_consumed_intent(conn, assets, workspace, printer_id, receipt)
        row = service._row(conn, workspace, printer_id)
        binding = {**service._binding(row), 'intentFingerprint': fingerprint}
        archive = assets.get(workspace, receipt['assetId'], conn)
        upload = UploadReceipt(attempt_id, archive['sha256'], archive['size'])
        # Resume at the durable journal boundary after a lost start reply. In particular, no
        # preflight row, approval token, adapter, dispatch loop or simulated command is needed.
        conn.execute('''INSERT INTO print_attempts(id,workspace_id,printer_id,intent_id,state,idempotency_key,
                        request_hash,start_binding,dispatch_deadline,expected_job_id,upload_receipt,start_marker_at,
                        command_outcome,issue,correlation_id,created_at,updated_at)
                        VALUES (?,?,?,?,'START_UNKNOWN',?,?,?,?,?,?,?,'UNKNOWN','START_REPLY_MISSING',?,?,?)''',
                     (attempt_id, workspace, printer_id, intent_id, 'synthetic-submission', digest(attempt_id),
                      json_text(binding), APPROVED_AT + START_TTL, job_id, json_text(asdict(upload)), MARKER,
                      CID, iso(APPROVED_AT), iso(MARKER)))
    return Submission(workspace, printer_id, job_id, attempt_id, intent_id, fingerprint, receipt)


def _observe(ledger, submission, execution, *, serial=SERIAL, external=False):
    db, service = ledger.app.state.db, ledger.app.state.printer
    receipt = submission.receipt
    job = Job(submission.job_id, execution, attemptId=None if external else submission.attempt_id,
              artifactSha256=receipt['artifactSha256'], plate=receipt['plate'], internalPath=receipt['internalPath'])
    sample = Observation('READY', sampled_at=MARKER + 1 if execution == 'PRINTING' else COMPLETED_AT,
                         serial=serial, model=MODEL, identity_verified=True, execution=execution, job=job)
    with db.tx() as conn:
        service._apply_observed_jobs(conn, service._row(conn, submission.workspace, submission.printer_id),
                                     asdict(sample))


@pytest.fixture
def submitted(ledger, tmp_path):
    return _seed_submission(ledger, tmp_path, ledger.workspace)


@pytest.fixture
def completed(ledger, submitted):
    _observe(ledger, submitted, 'PRINTING')
    _observe(ledger, submitted, COMPLETED)
    return submitted


def test_reads_exact_completed_r1_outside_recent_jobs(ledger, completed, tmp_path):
    db, studio = ledger.app.state.db, ledger.app.state.studio
    saved = completed.receipt
    with db.tx() as conn:
        project = studio.row(conn, ledger.workspace, saved['projectId'])
        r1 = studio.revision(conn, project, saved['revision'])
        studio.append(conn, project, obj(r1['scene']),
                      {'source': 'user', 'operation': 'restore', 'restoredRevision': 1}, CID)
    r2 = studio.get(ledger.workspace, saved['projectId'])['currentRevision']
    assert saved['revision'] == 1 and r2 == 2
    newer = _publish_slice(studio, tmp_path, ledger.workspace, saved['projectId'], r2)
    assert newer['assetId'] != saved['assetId'] and newer['previewAssetId'] != saved['previewAssetId']
    with db.tx() as conn:
        template = studio.jobs.get(ledger.workspace, newer['id'], conn)
        later = (datetime.fromisoformat(template['created_at']) + timedelta(seconds=1)).isoformat()
        conn.executemany('''INSERT INTO jobs(id,workspace_id,kind,state,payload,result,correlation_id,created_at,updated_at)
                            VALUES (?,?,'slice','completed',?,?,?,?,?)''',
                         [(ident, ledger.workspace, template['payload'], json_text({**newer, 'id': ident}), CID,
                           later, later) for ident in (new_id() for _ in range(100))])
        newer_intent, _ = _insert_consumed_intent(conn, ledger.app.state.assets, ledger.workspace, completed.printer_id, newer)
        decoy_attempt = new_id()
        conn.execute('''INSERT INTO print_attempts(id,workspace_id,printer_id,intent_id,state,idempotency_key,
                        request_hash,start_binding,dispatch_deadline,expected_job_id,correlation_id,created_at,updated_at)
                        VALUES (?,?,?,?,'ABORTED',?,?,?,?,?,?,?,?)''',
                     (decoy_attempt, ledger.workspace, completed.printer_id, newer_intent, 'synthetic-next-attempt',
                      digest(decoy_attempt), '{}', COMPLETED_AT, new_id(), CID, later, later))
    capped = ledger.get(f'/api/v1/printers/{completed.printer_id}/history?limit=1')
    assert capped.status_code == 200
    (listed,), (later_attempt,) = capped.json()['items'], capped.json()['attempts']
    assert later_attempt['id'] == decoy_attempt and listed['jobId'] == completed.job_id
    assert listed.get('matchedCompletion') is True
    recent = ledger.get('/api/v1/jobs?view=history')
    assert recent.status_code == 200
    assert len(recent.json()) == 100 and saved['id'] not in {job['id'] for job in recent.json()}

    item, attempt = _history_entry(ledger, completed)
    assert (item['attemptId'], item['observedExecution']) == (completed.attempt_id, COMPLETED)
    assert item.get('matchedCompletion') is True
    assert (attempt['state'], attempt['commandOutcome'], attempt['observedExecution']) == (
        'START_ACCEPTED', 'UNKNOWN', COMPLETED,
    )
    assert attempt['resolution'] == {
        'kind': 'matchingObservation', 'jobId': completed.job_id,
        'observedAt': iso(COMPLETED_AT), 'execution': COMPLETED,
    }

    response = ledger.get(completed.url)
    assert response.status_code == 200, response.json()
    # Exact allowlist: the queued-style receipt, not mappings, device identity, approval or upload journals.
    assert response.json() == {
        'printerId': completed.printer_id, 'jobId': completed.job_id, 'attemptId': completed.attempt_id,
        'intentId': completed.intent_id, 'intentFingerprint': completed.fingerprint,
        'observedExecution': COMPLETED, 'simulatorRemapEnabled': False, 'slice': saved,
    }


def test_completed_intent_is_still_refused_by_queued_reader(ledger, completed):
    response = ledger.get(f'/api/v1/print-intents/{completed.intent_id}/slice')
    _expect_error(response, 409, 'INTENT_ALREADY_SUBMITTED')


def test_completed_slice_requires_sign_in(ledger, completed):
    _expect_error(ledger.get(completed.url, signed_in=False), 401, 'SIGNIN_REQUIRED')


@pytest.mark.parametrize('target', ['missing-printer', 'missing-job', 'foreign-printer', 'foreign-job'])
def test_completed_slice_scope_is_not_found(ledger, completed, tmp_path, target):
    printer_id, job_id = completed.printer_id, completed.job_id
    if target == 'missing-printer':
        printer_id = new_id()
    elif target == 'missing-job':
        job_id = new_id()
    else:
        foreign = _seed_submission(ledger, tmp_path, ledger.foreign_workspace)
        _observe(ledger, foreign, COMPLETED)
        job_id = foreign.job_id
        if target == 'foreign-printer':
            printer_id = foreign.printer_id
    _expect_error(ledger.get(_slice_url(printer_id, job_id)), 404, 'NOT_FOUND')


def _history_entry(ledger, submission):
    response = ledger.get(f'/api/v1/printers/{submission.printer_id}/history')
    assert response.status_code == 200
    history = response.json()
    return (next(item for item in history['items'] if item['jobId'] == submission.job_id),
            next(attempt for attempt in history['attempts'] if attempt['id'] == submission.attempt_id))


def test_same_file_external_completion_is_not_reviewable(ledger, submitted):
    # Same job ID, digest, plate and path still do not match without the unique attempt ID.
    _observe(ledger, submitted, COMPLETED, external=True)
    item, attempt = _history_entry(ledger, submitted)
    assert (item['observedExecution'], item['attemptId'], item['external']) == (COMPLETED, None, True)
    assert attempt['observedExecution'] is None
    _expect_error(ledger.get(submitted.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


def test_wrong_transport_completion_cannot_reuse_matched_printing_link(ledger, submitted):
    _observe(ledger, submitted, 'PRINTING')
    _observe(ledger, submitted, COMPLETED, serial='unrelated-synthetic-printer')
    item, attempt = _history_entry(ledger, submitted)
    # History preserves its previous link, but the attempt's matching evidence is only PRINTING.
    assert (item['observedExecution'], item['attemptId']) == (COMPLETED, submitted.attempt_id)
    assert item.get('matchedCompletion') is False
    assert (attempt['observedExecution'], attempt['resolution']['execution']) == ('PRINTING', 'PRINTING')
    _expect_error(ledger.get(submitted.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


def test_history_must_itself_report_completion(ledger, completed):
    _observe(ledger, completed, 'FAILED', serial='unrelated-synthetic-printer')
    item, attempt = _history_entry(ledger, completed)
    assert (item['attemptId'], item['observedExecution']) == (completed.attempt_id, 'FAILED')
    assert attempt['observedExecution'] == COMPLETED
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize(('update', 'values'), [
    pytest.param('start_marker_at=?', (None,), id='missing-marker'),
    pytest.param('start_marker_at=?', ('not-an-epoch',), id='malformed-marker'),
    pytest.param('start_marker_at=?', (0,), id='nonpositive-marker'),
    pytest.param('dispatch_deadline=start_marker_at', (), id='marker-at-deadline'),
    pytest.param("resolution=json_set(resolution, '$.observedAt', ?)",
                 (iso(MARKER - 1),), id='observation-before-marker'),
    pytest.param("resolution=json_set(resolution, '$.observedAt', ?)",
                 (iso(COMPLETED_AT).replace('Z', '+00:00'),), id='noncanonical-observed-at'),
    pytest.param('resolution=?', (None,), id='missing-resolution'),
    pytest.param('resolution=?', ('{',), id='malformed-resolution'),
    pytest.param("resolution=json_set(resolution, '$.kind', ?)", ('ownerConfirmedNotFound',), id='wrong-evidence-kind'),
    pytest.param("resolution=json_set(resolution, '$.jobId', ?)", ('other-job',), id='wrong-evidence-job'),
    pytest.param("resolution=json_set(resolution, '$.execution', ?)", ('PRINTING',), id='wrong-evidence-execution'),
    pytest.param('start_binding=?', ('{',), id='malformed-start-binding'),
    pytest.param("start_binding=json_remove(start_binding, '$.serial')", (), id='missing-binding-serial'),
    pytest.param("start_binding=json_set(start_binding, '$.serial', ?)", ('other-printer',), id='wrong-binding-serial'),
    pytest.param("start_binding=json_set(start_binding, '$.model', ?)", ('P2S',), id='wrong-binding-model'),
    pytest.param('state=?', ('ABORTED',), id='attempt-not-accepted'),
    pytest.param('command_outcome=?', ('NOT_SENT',), id='never-sent'),
    pytest.param('upload_receipt=?', (None,), id='missing-upload'),
    pytest.param('upload_receipt=?', ('{',), id='malformed-upload'),
    pytest.param("upload_receipt=json_set(upload_receipt, '$.size', json_extract(upload_receipt, '$.size')+1)",
                 (), id='wrong-upload-size'),
    pytest.param("upload_receipt=json_set(upload_receipt, '$.size', 0.0+json_extract(upload_receipt, '$.size'))",
                 (), id='noninteger-upload-size'),
    pytest.param("upload_receipt=json_set(upload_receipt, '$.uploadKey', ?)", ('other-attempt',), id='wrong-upload-key'),
    pytest.param("upload_receipt=json_set(upload_receipt, '$.sha256', ?)", ('0' * 64,), id='wrong-upload-digest'),
])
def test_inconsistent_submission_journal_is_unavailable(ledger, completed, update, values):
    with ledger.app.state.db.tx() as conn:
        conn.execute(f'UPDATE print_attempts SET {update} WHERE id=?', (*values, completed.attempt_id))
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


def test_cannot_rebind_to_another_consumed_intent_for_same_slice(ledger, completed):
    state = ledger.app.state
    with state.db.tx() as conn:
        intent_id, fingerprint = _insert_consumed_intent(conn, state.assets, ledger.workspace, completed.printer_id,
                                                         completed.receipt, tray='tray-C')
        assert fingerprint != completed.fingerprint
        conn.execute('UPDATE print_attempts SET intent_id=? WHERE id=?', (intent_id, completed.attempt_id))
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize(('table', 'id_field'), [
    pytest.param('print_attempts', 'attempt_id', id='attempt'),
    pytest.param('print_intents', 'intent_id', id='intent'),
])
def test_existing_completion_with_cross_workspace_link_is_unavailable(ledger, completed, table, id_field):
    with ledger.app.state.db.tx() as conn:
        conn.execute(f'UPDATE {table} SET workspace_id=? WHERE id=?',
                     (ledger.foreign_workspace, getattr(completed, id_field)))
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize('asset_key', ['assetId', 'previewAssetId'], ids=['archive', 'preview'])
def test_registered_lineage_must_match_the_saved_slice(ledger, completed, asset_key):
    with ledger.app.state.db.tx() as conn:
        conn.execute("UPDATE assets SET provenance=json_set(provenance, '$.jobId', ?) WHERE id=?",
                     (new_id(), completed.receipt[asset_key]))
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


def test_missing_completed_slice_job_join_is_unavailable(ledger, completed):
    with ledger.app.state.db.tx() as conn:
        conn.execute("UPDATE jobs SET state='failed' WHERE id=?", (completed.receipt['id'],))
    _expect_error(ledger.get(completed.url), 409, 'COMPLETED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize('asset_key', ['assetId', 'previewAssetId'], ids=['archive', 'preview'])
@pytest.mark.parametrize('damage', ['same-size-mutation', 'missing-blob'])
def test_completed_slice_verifies_both_blobs(ledger, completed, asset_key, damage):
    registry = ledger.app.state.assets
    asset_id = completed.receipt[asset_key]
    asset = registry.get(ledger.workspace, asset_id)
    blob = registry.path(ledger.workspace, asset_id)
    if damage == 'missing-blob':
        blob.unlink()
    else:
        # Keep both formats parseable so size or parsing alone cannot establish integrity.
        if asset_key == 'assetId':
            with blob.open('r+b') as stream:
                stream.seek(-1, 2)  # Change only the ZIP comment.
                stream.write(b'!')
        else:
            preview = obj(blob.read_text(encoding='utf-8'))
            preview['layers'][0]['segments'][0][1] += 1  # Move a single Y coordinate by 1 mm.
            blob.write_text(json_text(preview), encoding='utf-8')
        assert blob.stat().st_size == asset['size'] and file_hash(blob) != asset['sha256']
    _expect_error(ledger.get(completed.url), 409, 'ARTIFACT_INTEGRITY')
