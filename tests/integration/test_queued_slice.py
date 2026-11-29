"""Queued slice review uses the sealed receipt, independently of printer readiness."""

import json
import zipfile
from dataclasses import dataclass, replace
from datetime import datetime, timedelta
from unittest.mock import Mock

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from services.api.adapters.printers.simulator import Simulator
from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import ApiError, digest, file_hash, json_text, new_id, utcnow
from services.api.domain.printer_types import IntentInput, QueueInput, Setup
from services.api.domain.studio import Studio, empty_scene
from services.api.settings import Settings
from test_printer_workflows import CID, INTERNAL_PATH, READY, WS, Rig

OWNER = 'queued-slice-fixture'
OTHER = 'other-queued-slice-workspace'
PLATE = 'logical-plate-A'
FILAMENT = 'project-PLA'
PROFILE = {'id': 'fixture-pla', 'engine': 'bambu', 'variant': 'fixture', 'profileHash': 'a' * 64,
           'material': 'PLA', 'nozzleMm': 0.4}
ENGINE = {'id': 'bambu', 'variant': 'fixture', 'version': '1'}
RECEIPT_FIELDS = ('id', 'projectId', 'revision', 'assetId', 'previewAssetId', 'artifactSha256', 'profile', 'engine',
                  'projectPlate', 'plate', 'filaments', 'summary', 'filename')


@dataclass(frozen=True)
class Queued:
    app: FastAPI
    client: TestClient
    workspace: str
    intent: dict
    receipt: dict

    @property
    def url(self):
        return f"/api/v1/print-intents/{self.intent['id']}/slice"


def _project(studio, workspace):
    scene = empty_scene()
    scene['plates'][0]['id'] = PLATE
    scene['filaments'][0]['id'] = FILAMENT
    with studio.db.tx() as conn:
        return studio.create(conn, workspace, 'Receipt fixture', None, [], scene,
                             {'operation': 'create', 'source': 'user'}, None, CID)


def _publish_slice(studio, tmp_path, workspace, project, revision):
    # Seed at the validated-output boundary. No native slicer or executable G-code.
    archive_path, preview_path = tmp_path / 'fixture.gcode.3mf', tmp_path / 'fixture.preview.json'
    with zipfile.ZipFile(archive_path, 'w') as archive_zip:
        archive_zip.writestr(INTERNAL_PATH, f'; inert fixture for revision {revision}\n')
        archive_zip.comment = b'fixture'
    preview_path.write_text(json_text({
        'schemaVersion': 1, 'dialect': 'bambu-p2s-gcode-v1', 'units': 'mm', 'coordinateSpace': 'machine', 'plate': 1,
        'segmentColumns': ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId'],
        'legend': ['Travel', 'Outer wall'], 'segmentCount': 1,
        'layers': [{'index': 0, 'z': 0.2, 'height': 0.2, 'segments': [[10, 10, 0.2, 10 + revision, 10, 0.2, 1, 1, 1]]}],
    }), encoding='utf-8')
    payload = {'projectId': project, 'expectedRevision': revision, 'plate': PLATE, 'engine': PROFILE['engine'],
               'profileId': PROFILE['id'], 'variant': PROFILE['variant'], 'profileHash': PROFILE['profileHash'],
               'profileSnapshot': PROFILE, 'options': {}}
    with studio.db.tx() as conn:
        snapshot = studio.revision(conn, studio.row(conn, workspace, project), revision)
        job = studio.jobs.enqueue(conn, workspace, 'slice', payload, CID)
    scene = json.loads(snapshot['scene'])
    input_sha = digest(scene)
    fingerprint = digest({'scene': scene, 'projectId': project, 'revision': revision, 'plate': PLATE,
                          'options': payload['options'], 'profile': PROFILE, 'engine': ENGINE, 'inputSha256': input_sha})
    lineage = {'jobId': job['id'], 'producer': 'slice', 'sliceFingerprint': fingerprint}
    archive = studio.assets.stage(archive_path, 'reviewed-plate.gcode.3mf', 'model/3mf', 'slice', lineage)
    preview = studio.assets.stage(preview_path, 'toolpaths.json', 'application/json', 'toolpath', lineage)
    review = {
        'artifactSha256': archive.sha256, 'internalPath': INTERNAL_PATH, 'plate': 1, 'projectPlate': PLATE,
        'profile': {**PROFILE, 'plateType': 'textured_plate'}, 'engine': ENGINE,
        'filaments': [{'index': 0, 'projectFilamentId': FILAMENT, 'material': 'PLA', 'used': True,
                       'color': '#d8ddd9', 'assignment': 'project'}],
        'summary': {'plate': 1, 'usedFilaments': [1], 'estimatedSeconds': 41 + revision,
                    'layerCount': 1, 'segmentCount': 1},
        'provenance': {'artifactSha256': archive.sha256, 'previewSha256': preview.sha256,
                       'engine': ENGINE, 'profile': PROFILE, 'inputSha256': input_sha},
        'filename': archive.filename, 'scope': 'local-slice-review', 'sliceFingerprint': fingerprint,
    }
    with studio.db.tx() as conn:
        row = studio.jobs.get(workspace, job['id'], conn)
        receipt = studio.finalize(conn, row, {'archive': archive, 'toolpaths': preview, 'review': review})
        studio.jobs._mark(conn, row, 'completed', result=receipt)
    return receipt


def _queue(service, workspace, receipt):
    printer = service.setup(workspace, Setup(name='Queued slice simulator', adapter='simulator'), CID)
    return service.create_intent(workspace, IntentInput(printerId=printer['id'], sliceArtifactId=receipt['id'], mapping=[
        {'projectFilamentId': FILAMENT, 'material': 'PLA', 'amsUnitId': 'sim-ams', 'trayId': 'tray-B',
         'inventoryRevision': printer['inventory']['revision']},
    ]), CID)


@pytest.fixture
def queued(tmp_path):
    app = create_app(Settings(tmp_path / 'state', simulator=True), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app, headers={'Origin': app.state.settings.origin}) as client:
        workspace = new_id()
        db, studio, service = app.state.db, app.state.studio, app.state.printer
        # Exercise the real session middleware without a login password or a second owner.
        with db.tx() as conn:
            conn.executemany('INSERT INTO workspaces VALUES (?,?,?)',
                             [(workspace, 'Fixture owner', utcnow()), (OTHER, 'Foreign fixture', utcnow())])
            conn.execute('INSERT INTO owners VALUES (?,?,?,?)', (OWNER, workspace, 'unused fixture hash', utcnow()))
        client.cookies.set(COOKIE, app.state.auth.issue(OWNER))
        service.background = False
        assert service.start()
        project = _project(studio, workspace)
        receipt = _publish_slice(studio, tmp_path, workspace, project['id'], project['currentRevision'])
        intent = _queue(service, workspace, receipt)
        with db.tx() as conn:
            studio.append(conn, studio.row(conn, workspace, project['id']), project['scene'],
                          {'source': 'user', 'operation': 'restore', 'restoredRevision': 1}, CID)
        yield Queued(app, client, workspace, intent, receipt)


def _expect_error(response, status, code):
    assert response.status_code == status
    error = response.json()
    assert error['code'] == code
    assert 'slice' not in error


def _snapshot(db):
    # Compare durable state (including observation, queue, preflights, attempts and events) without dumping it.
    with db.read() as conn:
        return digest(list(conn.iterdump()))


def test_opens_exact_queued_slice_outside_recent_jobs_without_observing_or_writing(queued, tmp_path, monkeypatch):
    app, client, ws, saved = queued.app, queued.client, queued.workspace, queued.receipt
    db, studio = app.state.db, app.state.studio
    current_revision = studio.get(ws, saved['projectId'])['currentRevision']
    assert current_revision == 2 and saved['revision'] == 1
    newer = _publish_slice(studio, tmp_path, ws, saved['projectId'], current_revision)
    with db.tx() as conn:
        template = studio.jobs.get(ws, newer['id'], conn)
        later = (datetime.fromisoformat(template['created_at']) + timedelta(seconds=1)).isoformat()
        conn.executemany('''INSERT INTO jobs(id,workspace_id,kind,state,payload,result,correlation_id,created_at,updated_at)
                            VALUES (?,?,'slice','completed',?,?,?,?,?)''',
                         [(ident, ws, template['payload'], json_text({**newer, 'id': ident}), CID, later, later)
                          for ident in (new_id() for _ in range(101))])
    recent = client.get('/api/v1/jobs?view=history')
    assert recent.status_code == 200
    assert saved['id'] not in {job['id'] for job in recent.json()}

    archive = app.state.assets.get(ws, saved['assetId'])
    preview = app.state.assets.get(ws, saved['previewAssetId'])
    assert archive['id'] != preview['id']
    observed = Mock(side_effect=AssertionError('Queued receipt requested a printer observation'))
    approved = Mock(side_effect=AssertionError('Queued receipt requested a preflight'))
    monkeypatch.setattr(Simulator, 'poll', observed)
    monkeypatch.setattr(Simulator, 'request_snapshot', observed)
    monkeypatch.setattr(app.state.printer, 'preflight', approved)
    before = _snapshot(db)
    response = client.get(queued.url)
    assert response.status_code == 200
    body = response.json()
    assert body['intentId'] == queued.intent['id']
    assert body['intentFingerprint'] == queued.intent['fingerprint'] == digest(queued.intent['prepared'])
    assert body['printerId'] == queued.intent['prepared']['printerId']
    assert 'preflightToken' not in body
    receipt = body['slice']
    assert {field: receipt[field] for field in RECEIPT_FIELDS} == {field: saved[field] for field in RECEIPT_FIELDS}
    assert (receipt['assetId'], receipt['artifactSha256']) == (archive['id'], archive['sha256'])
    assert (receipt['previewAssetId'], receipt['provenance']['previewSha256']) == (preview['id'], preview['sha256'])
    assert receipt['provenance']['previewSha256'] == saved['provenance']['previewSha256']
    assert _snapshot(db) == before
    observed.assert_not_called()
    approved.assert_not_called()


@pytest.mark.parametrize(('table', 'receipt_key'), [
    ('jobs', 'id'), ('slice_artifacts', 'id'), ('projects', 'projectId'),
    ('assets', 'assetId'), ('assets', 'previewAssetId'),
], ids=['job', 'artifact', 'revision-project', 'archive', 'preview'])
def test_rejects_cross_workspace_receipt_rows(queued, table, receipt_key):
    with queued.app.state.db.tx() as conn:
        conn.execute(f'UPDATE {table} SET workspace_id=? WHERE id=?', (OTHER, queued.receipt[receipt_key]))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize(('statement', 'params'), [
    pytest.param("UPDATE jobs SET state='failed' WHERE id=?", (), id='job-not-completed'),
    pytest.param("UPDATE jobs SET kind='export' WHERE id=?", (), id='job-not-a-slice'),
    pytest.param("UPDATE jobs SET result=json_set(result, '$.artifactSha256', ?) WHERE id=?",
                 ('0' * 64,), id='job-result-digest'),
    pytest.param('UPDATE print_intents SET fingerprint=? WHERE slice_artifact_id=?', ('0' * 64,), id='intent-fingerprint'),
    pytest.param('UPDATE slice_artifacts SET revision=2 WHERE id=?', (), id='wrong-registered-revision'),
])
def test_rejects_broken_job_or_intent_binding(queued, statement, params):
    with queued.app.state.db.tx() as conn:
        conn.execute(statement, (*params, queued.receipt['id']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


def test_rejects_missing_exact_revision_even_when_current_revision_exists(queued):
    with queued.app.state.db.tx() as conn:
        conn.execute('DELETE FROM revisions WHERE project_id=? AND number=?',
                     (queued.receipt['projectId'], queued.receipt['revision']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


def test_agreeing_job_and_artifact_cannot_rebind_the_prepared_revision(queued):
    receipt = json_text({**queued.receipt, 'revision': 2})
    ident = queued.receipt['id']
    with queued.app.state.db.tx() as conn:
        conn.execute('UPDATE slice_artifacts SET revision=2,payload=? WHERE id=?', (receipt, ident))
        conn.execute("UPDATE jobs SET result=?,payload=json_set(payload, '$.expectedRevision', 2) WHERE id=?",
                     (receipt, ident))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


def test_does_not_replace_intent_slice_with_another_valid_artifact(queued, tmp_path):
    studio = queued.app.state.studio
    other = _publish_slice(studio, tmp_path, queued.workspace, queued.receipt['projectId'], queued.receipt['revision'])
    with studio.db.tx() as conn:
        conn.execute('UPDATE print_intents SET slice_artifact_id=? WHERE id=?', (other['id'], queued.intent['id']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize('field', ['assetId', 'previewAssetId', 'artifactSha256', 'previewSha256'])
def test_agreeing_job_and_artifact_receipts_must_still_match_asset_registry(queued, field):
    receipt = queued.receipt.copy()
    with queued.app.state.db.tx() as conn:
        if field.endswith('Id'):
            # Identical bytes under a different registered ID do not establish receipt identity.
            clone = new_id()
            conn.execute('''INSERT INTO assets SELECT ?,workspace_id,sha256,size,filename,mime,kind,provenance,created_at
                            FROM assets WHERE id=?''', (clone, receipt[field]))
            receipt[field] = clone
        elif field == 'previewSha256':
            receipt['provenance'] = {**receipt['provenance'], field: '0' * 64}
        else:
            receipt[field] = '0' * 64
        conn.execute('UPDATE slice_artifacts SET payload=? WHERE id=?', (json_text(receipt), receipt['id']))
        conn.execute('UPDATE jobs SET result=? WHERE id=?', (json_text(receipt), receipt['id']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize(('field', 'value'), [
    pytest.param('scope', 'unrelated-slice', id='wrong-scope'),
    pytest.param('scope', None, id='missing-scope'),
    pytest.param('sliceFingerprint', 'A' * 64, id='uppercase-fingerprint'),
    pytest.param('sliceFingerprint', 'a' * 63, id='short-fingerprint'),
])
def test_rejects_bad_receipt_markers_even_when_both_copies_agree(queued, field, value):
    receipt = queued.receipt.copy()
    if value is None:
        del receipt[field]
    else:
        receipt[field] = value
    with queued.app.state.db.tx() as conn:
        if field == 'sliceFingerprint':
            # An invalid fingerprint stays invalid even if both assets claim it.
            conn.execute("UPDATE assets SET provenance=json_set(provenance, '$.sliceFingerprint', ?) WHERE id IN (?,?)",
                         (value, receipt['assetId'], receipt['previewAssetId']))
        conn.execute('UPDATE slice_artifacts SET payload=? WHERE id=?', (json_text(receipt), receipt['id']))
        conn.execute('UPDATE jobs SET result=? WHERE id=?', (json_text(receipt), receipt['id']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


@pytest.mark.parametrize('asset_key', ['assetId', 'previewAssetId'], ids=['archive', 'preview'])
def test_rejects_wrong_asset_producer(queued, asset_key):
    with queued.app.state.db.tx() as conn:
        conn.execute("UPDATE assets SET provenance=json_set(provenance, '$.producer', 'export') WHERE id=?",
                     (queued.receipt[asset_key],))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


def test_rejects_sibling_preview_with_same_bytes_and_slice_fingerprint(queued, tmp_path):
    saved = queued.receipt
    studio = queued.app.state.studio
    sibling = _publish_slice(studio, tmp_path, queued.workspace, saved['projectId'], saved['revision'])
    assert saved['previewAssetId'] != sibling['previewAssetId']
    assert saved['provenance']['previewSha256'] == sibling['provenance']['previewSha256']
    assert saved['sliceFingerprint'] == sibling['sliceFingerprint']
    # The artifact column and both JSON copies agree; only the registered producing job differs.
    mislinked = json_text({**saved, 'previewAssetId': sibling['previewAssetId']})
    with studio.db.tx() as conn:
        conn.execute('UPDATE slice_artifacts SET preview_asset_id=?,payload=? WHERE id=?',
                     (sibling['previewAssetId'], mislinked, saved['id']))
        conn.execute('UPDATE jobs SET result=? WHERE id=?', (mislinked, saved['id']))
    _expect_error(queued.client.get(queued.url), 409, 'SAVED_SLICE_UNAVAILABLE')


def test_same_size_archive_byte_mutation_is_an_integrity_error(queued):
    registry = queued.app.state.assets
    archive = registry.get(queued.workspace, queued.receipt['assetId'])
    blob = registry.path(queued.workspace, archive['id'])
    with blob.open('r+b') as stream:
        # Change the last byte of the ZIP comment: size and registered metadata stay intact.
        stream.seek(-1, 2)
        stream.write(b'!')
    assert blob.stat().st_size == archive['size']
    assert file_hash(blob) != archive['sha256']
    _expect_error(queued.client.get(queued.url), 409, 'ARTIFACT_INTEGRITY')


def _remove_from_queue(queued):
    service = queued.app.state.printer
    printer = queued.intent['prepared']['printerId']
    queue = service.get_queue(queued.workspace, printer)
    service.set_queue(queued.workspace, printer, QueueInput(expectedVersion=queue['version'], intentIds=[]), CID)


def test_unqueued_intent_is_not_reviewable(queued):
    _remove_from_queue(queued)
    _expect_error(queued.client.get(queued.url), 409, 'INTENT_NOT_QUEUED')


def test_foreign_and_unknown_intents_are_not_found(queued, tmp_path):
    studio, service = queued.app.state.studio, queued.app.state.printer
    project = _project(studio, OTHER)
    foreign = _queue(service, OTHER, _publish_slice(studio, tmp_path, OTHER, project['id'], 1))
    for ident in (foreign['id'], new_id()):
        _expect_error(queued.client.get(f'/api/v1/print-intents/{ident}/slice'), 404, 'NOT_FOUND')


def test_not_signed_in_cannot_open_queued_slice(queued):
    queued.client.cookies.clear()
    _expect_error(queued.client.get(queued.url), 401, 'SIGNIN_REQUIRED')


def _swap_spool(sim):
    sim.set_state(trays=tuple(replace(tray, spoolKey='replacement-same-PLA') if tray.trayId == 'tray-B' else tray
                              for tray in sim.state.trays))


def _reviewed_intent_body(review, mapping):
    receipt = review['slice']
    return {'printerId': review['printerId'], 'sliceArtifactId': receipt['id'], 'mapping': mapping,
            'fromQueueReview': {'intentId': review['intentId'], 'intentFingerprint': review['intentFingerprint'],
                                'previewAssetId': receipt['previewAssetId'],
                                'previewSha256': receipt['provenance']['previewSha256']}}


@pytest.mark.parametrize(('change', 'code'), [('removed', 'INTENT_NOT_QUEUED'), ('spool-swap', 'INVENTORY_CHANGED')])
def test_review_fence_refuses_to_append_after_queue_or_inventory_changes(queued, monkeypatch, change, code):
    response = queued.client.get(queued.url)
    assert response.status_code == 200
    body = _reviewed_intent_body(response.json(), queued.intent['prepared']['mapping'])
    service, printer = queued.app.state.printer, body['printerId']
    if change == 'removed':
        _remove_from_queue(queued)
    else:
        snapshot = Simulator.request_snapshot

        def after_swap(sim):
            _swap_spool(sim)
            return snapshot(sim)

        # Make the swap visible on the next report, not in the cached observation used to build the request.
        monkeypatch.setattr(Simulator, 'request_snapshot', after_swap)

    queue = service.get_queue(queued.workspace, printer)
    _expect_error(queued.client.post('/api/v1/print-intents', json=body), 409, code)
    if change == 'spool-swap':
        observed = service.get_printer(queued.workspace, printer)['inventory']['revision']
        assert observed == body['mapping'][0]['inventoryRevision'] + 1
    assert service.get_queue(queued.workspace, printer) == queue
    with queued.app.state.db.read() as conn:
        assert [row['id'] for row in conn.execute('SELECT id FROM print_intents WHERE workspace_id=?',
                                                 (queued.workspace,))] == [queued.intent['id']]


@pytest.mark.parametrize('field', ['intentFingerprint', 'previewAssetId', 'previewSha256'])
def test_recovered_enqueue_checks_the_exact_review_binding(queued, field):
    response = queued.client.get(queued.url)
    assert response.status_code == 200
    body = _reviewed_intent_body(response.json(), queued.intent['prepared']['mapping'])
    binding = body['fromQueueReview']
    binding[field] = new_id() if field == 'previewAssetId' else ('b' if binding[field][0] == 'a' else 'a') * 64
    service = queued.app.state.printer
    before = service.get_queue(queued.workspace, body['printerId'])
    _expect_error(queued.client.post('/api/v1/print-intents', json=body), 409, 'SAVED_SLICE_UNAVAILABLE')
    assert service.get_queue(queued.workspace, body['printerId']) == before


def test_recovery_review_is_read_only_when_simulated_mapping_is_disabled(queued, monkeypatch):
    service = queued.app.state.printer
    monkeypatch.setattr(service, 'simulator_enabled', False)
    observe = Mock(side_effect=AssertionError('Disabled recovery requested an observation'))
    monkeypatch.setattr(service, '_observe_under_gate', observe)
    response = queued.client.get(queued.url)
    assert response.status_code == 200
    body = _reviewed_intent_body(response.json(), queued.intent['prepared']['mapping'])
    before = _snapshot(queued.app.state.db)
    _expect_error(queued.client.post('/api/v1/print-intents', json=body), 409, 'PRINTER_CAPABILITY_UNVERIFIED')
    assert _snapshot(queued.app.state.db) == before
    observe.assert_not_called()


def test_same_material_spool_swap_requires_explicit_fresh_intent_for_same_slice(tmp_path):
    rig = Rig(tmp_path)
    try:
        studio, service = Studio(rig.db, rig.assets, {}), rig.service
        project = _project(studio, WS)
        saved = _publish_slice(studio, tmp_path, WS, project['id'], 1)
        old_id = rig.intent(slice_id=saved['id'])
        old = service.get_intent(WS, old_id)
        approval = rig.approval(old_id)
        before = rig.view()['inventory']
        _swap_spool(rig.sim)

        denied = service.preflight(WS, old_id, READY, CID)
        assert denied['ready'] is False and denied['preflightToken'] is None
        assert [finding['code'] for finding in denied['findings']] == ['INVENTORY_CHANGED']
        inventory = rig.view()['inventory']
        assert inventory['trays'] == before['trays'] and inventory['revision'] == before['revision'] + 1
        with pytest.raises(ApiError) as rejected:
            service.submit(WS, old_id, approval, 'old-mapping', CID)
        assert (rejected.value.status, rejected.value.code) == (409, 'INVENTORY_CHANGED')

        reopened = service.get_queued_slice(WS, old_id)
        assert reopened['intentFingerprint'] == old['fingerprint'] and reopened['slice']['id'] == saved['id']
        assert service.get_queue(WS, rig.id)['items'] == [old]
        assert service.history(WS, rig.id, 10)['attempts'] == []

        mapping = [{**old['prepared']['mapping'][0], 'inventoryRevision': inventory['revision']}]
        fresh = service.create_intent(WS, IntentInput(**_reviewed_intent_body(reopened, mapping)), CID)
        assert fresh['id'] != old_id and fresh['fingerprint'] != old['fingerprint']
        assert fresh['prepared']['sliceArtifactId'] == saved['id']
        assert fresh['prepared']['artifactSha256'] == old['prepared']['artifactSha256'] == saved['artifactSha256']
        assert fresh['prepared']['mapping'] == mapping
        assert service.get_queue(WS, rig.id)['items'] == [old, fresh]
        ready = service.preflight(WS, fresh['id'], READY, CID)
        assert ready['ready'] is True and ready['intentFingerprint'] == fresh['fingerprint']
        assert ready['preflightToken'] and ready['preflightToken'] != approval.preflightToken
        assert service.history(WS, rig.id, 10)['attempts'] == [] and rig.sim.starts == []
    finally:
        rig.service.close()
