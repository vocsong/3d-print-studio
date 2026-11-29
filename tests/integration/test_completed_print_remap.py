"""Simulator-only completed-print reuse with a seeded journal and no device commands."""

import asyncio
import json
import os
import selectors
import socket
import subprocess
from dataclasses import dataclass, replace
from datetime import datetime, timedelta
from threading import Event
from types import SimpleNamespace
from unittest.mock import Mock

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from services.api import app as api
from services.api import core
from services.api.adapters.printers.simulator import Simulator
from services.api.auth import COOKIE, MemorySecrets
from services.api.settings import Settings
from test_completed_print_slice import (
    COMPLETED, COMPLETED_AT, SERIAL, Submission, _insert_consumed_intent, _observe, _seed_submission,
)
from test_printer_workflows import CID
from test_queued_slice import FILAMENT, _expect_error, _publish_slice, _snapshot

POST = '/api/v1/print-intents'
READ_BINDING = ('jobId', 'attemptId', 'intentId', 'intentFingerprint')
SEALED_TABLES = ('projects', 'revisions', 'jobs', 'slice_artifacts', 'assets', 'print_attempts',
                 'printer_job_history', 'printer_job_actions', 'printer_preflights')


class _EventSelector(selectors.SelectSelector):
    # Windows asyncio's default wakeup socketpair opens loopback TCP. The
    # in-process ASGI client needs only cross-thread wakes, no descriptors.
    def __init__(self):
        super().__init__()
        self.wake = Event()

    def select(self, timeout=None):
        assert not self.get_map(), 'The ASGI test is not allowed to register I/O'
        self.wake.wait(timeout)
        self.wake.clear()
        return []


class _OfflineLoop(asyncio.SelectorEventLoop):
    def __init__(self):
        super().__init__(_EventSelector())

    def _make_self_pipe(self):
        pass

    def _close_self_pipe(self):
        pass

    def _write_to_self(self):
        if (selector := self._selector) is not None:
            selector.wake.set()


@dataclass(frozen=True)
class Remap:
    app: FastAPI
    client: TestClient
    workspace: str
    old: Submission
    samples: list[str]

    @property
    def state(self):
        return self.app.state

    @property
    def printer_url(self):
        return f'/api/v1/printers/{self.old.printer_id}'


@pytest.fixture
def remap(tmp_path, monkeypatch):
    forbidden = Mock(side_effect=AssertionError('Remap fixture allowed a device, worker, secret or network operation'))
    monkeypatch.setattr(socket.socket, '__init__', forbidden)
    for name in ('socketpair', 'create_connection', 'getaddrinfo'):
        monkeypatch.setattr(socket, name, forbidden)
    monkeypatch.setattr(subprocess, 'Popen', forbidden)
    for name in ('poll', 'upload', 'request_start', 'request_control', 'camera_frame'):
        monkeypatch.setattr(Simulator, name, forbidden)
    secrets = MemorySecrets()
    for name in ('get', 'put', 'delete'):
        monkeypatch.setattr(secrets, name, forbidden)

    load = api._module
    monkeypatch.setattr(api, '_module', lambda name: None if name in {
        'services.api.routes.discovery', 'services.api.routes.ai',
    } else load(name))
    monkeypatch.setattr(api, '_slicer_config', lambda _: {})
    app = api.create_app(Settings(tmp_path / 'state', web=tmp_path / 'no-web', simulator=True),
                         secret_store=secrets, start_workers=False)
    state = app.state
    monkeypatch.setattr(state.studio.jobs, 'start', forbidden)
    snapshot = Simulator.request_snapshot
    samples = []

    def sample(sim):
        samples.append(sim.state.serial)
        return snapshot(sim)

    monkeypatch.setattr(Simulator, 'request_snapshot', sample)
    with TestClient(app, headers={'Origin': state.settings.origin},
                    backend_options={'loop_factory': _OfflineLoop}, follow_redirects=False) as client:
        service = state.printer
        for name in ('start', 'preflight', 'submit', 'submit_action', 'dispatch_once', 'observe_once',
                     '_run_start', '_run_action'):
            monkeypatch.setattr(service, name, forbidden)
        monkeypatch.setattr(service, '_device_lock_dir', tmp_path / 'never-device-locks')
        monkeypatch.setattr(service, 'clock', lambda: COMPLETED_AT + 30)

        def simulator_only(row):
            assert row['adapter'] == 'simulator' and row['serial'].startswith('fixture-')
            return Simulator(row['serial'], service.clock)

        monkeypatch.setattr(service, '_factory', simulator_only)
        workspace, principal = core.new_id(), 'completed-remap-fixture'
        with state.db.tx() as conn:
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (workspace, 'Synthetic workspace', core.utcnow()))
            conn.execute('INSERT INTO owners VALUES (?,?,?,?)',
                         (principal, workspace, 'unused fixture verifier', core.utcnow()))
        # Use the real session middleware, with an ephemeral cookie from SQLite.
        # No password, real owner account, or external credential store.
        client.cookies.set(COOKIE, state.auth.issue(principal))
        seed = SimpleNamespace(app=app)
        old = _seed_submission(seed, tmp_path, workspace)
        _observe(seed, old, 'PRINTING')
        _observe(seed, old, COMPLETED)

        # Claim only the fixture's real transport lock. Do not start runtime
        # workers or run recovery; the seeded ledger represents settled history.
        with service._gate:
            assert not service.owns_transport and service._lock.acquire()
            service._owner, service._pid = core.new_id(), os.getpid()
            assert service.owns_transport and service.simulator_enabled
            service._observe_under_gate(workspace, old.printer_id)
        assert samples == [SERIAL]
        yield Remap(app, client, workspace, old, samples)
        forbidden.assert_not_called()
        assert not service._threads and not service._device_locks
        assert not (tmp_path / 'never-device-locks').exists()
        assert all(not sim.starts and not sim.controls and not sim._uploads for _, sim in service._adapters.values())


def _get(remap, path):
    response = remap.client.get(path)
    assert response.status_code == 200, response.json()
    return response.json()


def _inventory(remap, printer_url):
    view = _get(remap, printer_url)
    assert view['adapter'] == 'simulator' and view['identity']['verified'] and view['status']['fresh']
    inventory = view['inventory']
    assert inventory['complete']
    return inventory


def _body(remap):
    before, sampled = _snapshot(remap.state.db), list(remap.samples)
    review = _get(remap, remap.old.url)
    assert review['observedExecution'] == COMPLETED and review['slice'] == remap.old.receipt
    assert review['printerId'] == remap.old.printer_id and review['simulatorRemapEnabled'] is True
    assert tuple(review[k] for k in READ_BINDING) == (
        remap.old.job_id, remap.old.attempt_id, remap.old.intent_id, remap.old.fingerprint,
    )
    inventory = _inventory(remap, remap.printer_url)
    tray = next(tray for tray in inventory['trays'] if tray['trayId'] == 'tray-A')
    assert tray['material'] == 'PLA'  # Different tray from the historical tray-B intent.
    assert _snapshot(remap.state.db) == before and remap.samples == sampled
    return {'printerId': review['printerId'], 'sliceArtifactId': review['slice']['id'],
            'mapping': [{'projectFilamentId': FILAMENT, 'material': tray['material'], 'amsUnitId': tray['amsUnitId'],
                         'trayId': tray['trayId'], 'inventoryRevision': inventory['revision']}],
            'options': {'useAms': True}, 'fromCompletedReview': {
                **{key: review[key] for key in READ_BINDING}, 'previewAssetId': review['slice']['previewAssetId'],
                'previewSha256': review['slice']['provenance']['previewSha256'],
            }}


def _effects(remap):
    # A refused mapping may persist a fresh observation, but never an enqueue,
    # an edit/reslice, an approval, an attempt, or a change to completion evidence.
    with remap.state.db.read() as conn:
        versions = dict(conn.execute('SELECT id,queue_version FROM printers'))
        intents = {row['id']: dict(row) for row in conn.execute('SELECT * FROM print_intents')}
        sealed = core.digest({table: [dict(row) for row in conn.execute(f'SELECT * FROM {table} ORDER BY rowid')]
                              for table in SEALED_TABLES})
    return versions, intents, sealed


def _reject(remap, body, expected, *, read_only=False):
    effects = _effects(remap)
    before, sampled = _snapshot(remap.state.db), list(remap.samples)
    response = remap.client.post(POST, json=body)
    assert _effects(remap) == effects
    if read_only:
        assert _snapshot(remap.state.db) == before and remap.samples == sampled
    assert (response.status_code, response.json()['code']) in expected, response.json()
    assert 'slice' not in response.json()


def _advance(remap, tmp_path):
    saved, studio, ws = remap.old.receipt, remap.state.studio, remap.workspace
    with studio.db.tx() as conn:
        project = studio.row(conn, ws, saved['projectId'])
        r1 = studio.revision(conn, project, 1)
        studio.append(conn, project, json.loads(r1['scene']),
                      {'source': 'user', 'operation': 'restore', 'restoredRevision': 1}, CID)
    current = studio.get(ws, saved['projectId'])['currentRevision']
    assert (saved['revision'], current) == (1, 2)
    newer = _publish_slice(studio, tmp_path, ws, saved['projectId'], current)
    assert all(newer[key] != saved[key] for key in ('id', 'assetId', 'previewAssetId', 'artifactSha256'))
    return newer


def _exclude_from_recents(remap, newer):
    ws, old = remap.workspace, remap.old
    assets, studio = remap.state.assets, remap.state.studio
    attempt, job = core.new_id(), core.new_id()
    with studio.db.tx() as conn:
        template = studio.jobs.get(ws, newer['id'], conn)
        later = (datetime.fromisoformat(template['created_at']) + timedelta(seconds=1)).isoformat()
        conn.executemany('''INSERT INTO jobs(id,workspace_id,kind,state,payload,result,correlation_id,created_at,updated_at)
                            VALUES (?,?,'slice','completed',?,?,?,?,?)''',
                         [(ident, ws, template['payload'], core.json_text({**newer, 'id': ident}), CID, later, later)
                          for ident in (core.new_id() for _ in range(100))])
        decoy, _ = _insert_consumed_intent(conn, assets, ws, old.printer_id, newer)
        conn.execute('''INSERT INTO print_attempts(id,workspace_id,printer_id,intent_id,state,idempotency_key,
                        request_hash,start_binding,dispatch_deadline,expected_job_id,correlation_id,created_at,updated_at)
                        VALUES (?,?,?,?,'ABORTED',?,?,?,?,?,?,?,?)''',
                     (attempt, ws, old.printer_id, decoy, 'fixture-newer-attempt', core.digest(attempt), '{}', COMPLETED_AT,
                      job, CID, later, later))
        conn.execute('''INSERT INTO printer_job_history(printer_id,job_id,execution,first_seen,updated_at)
                        VALUES (?,?,'FAILED',?,?)''', (old.printer_id, job, later, later))
    history = _get(remap, remap.printer_url + '/history?limit=1')
    assert [item['jobId'] for item in history['items']] == [job] and old.job_id != job
    assert [item['id'] for item in history['attempts']] == [attempt] and old.attempt_id != attempt
    recent = _get(remap, '/api/v1/jobs?view=history')
    assert len(recent) == 100 and old.receipt['id'] not in {row['id'] for row in recent}


def _seed_queue_item(remap, receipt):
    state, old = remap.state, remap.old
    with state.db.tx() as conn:
        ident, _ = _insert_consumed_intent(conn, state.assets, remap.workspace, old.printer_id, receipt)
        pos = state.printer._append_queue(conn, old.printer_id)
        conn.execute('UPDATE print_intents SET queue_position=? WHERE id=?', (pos, ident))
    return ident


def test_completed_remap_appends_exact_r1_outside_recent_lists(remap, tmp_path):
    old, state = remap.old, remap.state
    newer = _advance(remap, tmp_path)
    _exclude_from_recents(remap, newer)
    queued_id = _seed_queue_item(remap, newer)
    saved = old.receipt
    blobs = [state.assets.path(remap.workspace, saved[key]) for key in ('assetId', 'previewAssetId')]
    hashes = (saved['artifactSha256'], saved['provenance']['previewSha256'])
    assert tuple(core.file_hash(blob) for blob in blobs) == hashes
    original_bytes = [blob.read_bytes() for blob in blobs]
    body = _body(remap)
    queue_before = _get(remap, remap.printer_url + '/queue')
    assert [item['id'] for item in queue_before['items']] == [queued_id]
    assert _effects(remap)[1][old.intent_id]['queue_position'] is None
    before = versions, prior, sealed = _effects(remap)
    sampled = list(remap.samples)

    response = remap.client.post(POST, json=body)
    after = new_versions, intents, new_sealed = _effects(remap)
    if response.status_code != 201:
        assert after == before  # Useful on the unsupported CI21 baseline as well.
    assert response.status_code == 201, response.json()
    fresh = response.json()
    assert set(intents) - set(prior) == {fresh['id']} and all(intents[key] == prior[key] for key in prior)
    assert new_versions == {**versions, old.printer_id: versions[old.printer_id] + 1}
    assert new_sealed == sealed
    assert remap.samples[len(sampled):] and set(remap.samples[len(sampled):]) == {SERIAL}

    prepared = fresh['prepared']
    historical = json.loads(prior[old.intent_id]['prepared'])
    # Only the freshly reviewed tray mapping may differ, not even the start options.
    assert prepared == {**historical, 'mapping': body['mapping']}
    with state.db.read() as conn:
        (audit,) = conn.execute("SELECT payload FROM events WHERE entity_id=? AND type='print_intent.prepared'", (fresh['id'],))
    assert json.loads(audit['payload']) == {'printerId': old.printer_id, 'fromCompletedReview': body['fromCompletedReview']}
    assert prepared['projectRevision'] == 1 and prepared['sliceArtifactId'] == saved['id']
    assert fresh['fingerprint'] == core.digest(prepared) != old.fingerprint
    assert all(key not in fresh for key in ('preflightToken', 'attemptId', 'ready'))
    queue_after = _get(remap, remap.printer_url + '/queue')
    assert queue_after['version'] == queue_before['version'] + 1 and queue_after['autoStart'] is False
    assert queue_after['items'] == queue_before['items'] + [fresh]
    reopened = _get(remap, f"{POST}/{fresh['id']}/slice")
    assert reopened['slice'] == saved and reopened['intentFingerprint'] == fresh['fingerprint']
    assert [blob.read_bytes() for blob in blobs] == original_bytes
    assert state.studio.get(remap.workspace, saved['projectId'])['currentRevision'] == 2


UNAVAILABLE = (409, 'COMPLETED_SLICE_UNAVAILABLE')
NOT_FOUND = (404, 'NOT_FOUND')


@pytest.mark.parametrize('field', [*READ_BINDING, 'previewAssetId', 'previewSha256', 'sliceArtifactId'])
def test_refuses_each_altered_exact_binding(remap, tmp_path, field):
    body = _body(remap)
    binding = body['fromCompletedReview']
    if field == 'sliceArtifactId':
        body[field] = _advance(remap, tmp_path)['id']
    elif field == 'previewAssetId':
        saved = remap.old.receipt
        sibling = _publish_slice(remap.state.studio, tmp_path, remap.workspace, saved['projectId'], 1)
        assert sibling['provenance']['previewSha256'] == binding['previewSha256']
        assert sibling['previewAssetId'] != binding[field]
        binding[field] = sibling['previewAssetId']  # Same bytes, unbound registered identity.
    elif field in ('intentFingerprint', 'previewSha256'):
        binding[field] = ('b' if binding[field][0] == 'a' else 'a') + binding[field][1:]
    else:
        binding[field] = core.new_id()
    _reject(remap, body, {NOT_FOUND if field == 'jobId' else UNAVAILABLE}, read_only=True)


def test_refuses_another_enabled_simulator(remap):
    body, service = _body(remap), remap.state.printer
    other, serial = core.new_id(), 'fixture-other-printer'
    with service.db.tx() as conn:
        conn.execute('''INSERT INTO printers(id,workspace_id,name,adapter,serial,created_at)
                        VALUES (?,?,?,'simulator',?,?)''', (other, remap.workspace, 'Other simulator', serial, core.utcnow()))
    with service._gate:
        service._observe_under_gate(remap.workspace, other)
    inventory = _inventory(remap, f'/api/v1/printers/{other}')
    assert any(tray['trayId'] == 'tray-A' and tray['material'] == 'PLA' for tray in inventory['trays'])
    body['printerId'] = other
    body['mapping'][0]['inventoryRevision'] = inventory['revision']
    _reject(remap, body, {NOT_FOUND}, read_only=True)


def test_refuses_external_completion_with_same_saved_slice(remap):
    body = _body(remap)
    external = replace(remap.old, job_id=core.new_id())
    _observe(remap, external, COMPLETED, external=True)
    history = _get(remap, remap.printer_url + '/history')
    item = next(r for r in history['items'] if r['jobId'] == external.job_id)
    assert item['external'] and item['observedExecution'] == COMPLETED and not item['matchedCompletion']
    body['fromCompletedReview']['jobId'] = external.job_id
    _reject(remap, body, {UNAVAILABLE})


def test_reverifies_journal_even_when_history_still_hints_matched(remap):
    body = _body(remap)
    with remap.state.db.tx() as conn:
        conn.execute("UPDATE print_attempts SET upload_receipt=json_set(upload_receipt, '$.size', 1) WHERE id=?",
                     (remap.old.attempt_id,))
    (item,) = _get(remap, remap.printer_url + '/history')['items']
    assert item['matchedCompletion'] is True
    _expect_error(remap.client.get(remap.old.url), *UNAVAILABLE)
    _reject(remap, body, {UNAVAILABLE})


@pytest.mark.parametrize('asset_key', ['assetId', 'previewAssetId'], ids=['archive', 'preview'])
def test_reverifies_same_size_blob_after_review(remap, asset_key):
    body = _body(remap)
    asset_id = remap.old.receipt[asset_key]
    asset = remap.state.assets.get(remap.workspace, asset_id)
    blob = remap.state.assets.path(remap.workspace, asset_id)
    if asset_key == 'assetId':
        with blob.open('r+b') as stream:
            stream.seek(-1, 2)  # ZIP comment, not executable content.
            stream.write(b'!')
    else:
        preview = json.loads(blob.read_bytes())
        preview['layers'][0]['segments'][0][1] += 1
        blob.write_bytes(core.json_text(preview).encode())
    assert blob.stat().st_size == asset['size'] and core.file_hash(blob) != asset['sha256']
    _reject(remap, body, {(409, 'ARTIFACT_INTEGRITY')})


def test_refuses_later_same_material_spool_swap(remap, monkeypatch):
    body = _body(remap)
    inventory_before = _inventory(remap, remap.printer_url)
    snapshot = Simulator.request_snapshot
    tray_id = body['mapping'][0]['trayId']

    def after_swap(sim):
        # The replacement is visible only on the next sample, and has the
        # same exposed material and colour, not the same inventory identity.
        sim.set_state(trays=tuple(replace(tray, spoolKey='fixture-replacement') if tray.trayId == tray_id else tray
                                  for tray in sim.state.trays))
        return snapshot(sim)

    monkeypatch.setattr(Simulator, 'request_snapshot', after_swap)
    assert _inventory(remap, remap.printer_url) == inventory_before
    _reject(remap, body, {(409, 'INVENTORY_CHANGED')})
    observed = _inventory(remap, remap.printer_url)
    assert observed == {**inventory_before, 'revision': inventory_before['revision'] + 1}


def test_refuses_incompatible_observed_tray(remap):
    body = _body(remap)
    inventory = _inventory(remap, remap.printer_url)
    assert any(tray['trayId'] == 'tray-C' and tray['material'] == 'PETG' for tray in inventory['trays'])
    body['mapping'][0]['trayId'] = 'tray-C'  # Request still claims PLA at a fresh revision.
    _reject(remap, body, {(409, 'MATERIAL_MISMATCH')})


@pytest.mark.parametrize('guard', ['simulator-disabled', 'non-simulator-label', 'coordinator-unowned'])
def test_guard_denial_leaves_read_only_review(remap, monkeypatch, guard):
    body, service = _body(remap), remap.state.printer
    expected = (409, 'PRINTER_CAPABILITY_UNVERIFIED')
    if guard == 'simulator-disabled':
        monkeypatch.setattr(service, 'simulator_enabled', False)
    elif guard == 'non-simulator-label':
        # Inert SQLite metadata only: no host, credential, adapter, or access.
        # Keep the exact historical receipt readable with the configured model.
        with service.db.tx() as conn:
            conn.execute("UPDATE printers SET adapter='p2s_lan' WHERE id=?", (remap.old.printer_id,))
            conn.execute("UPDATE print_attempts SET start_binding=json_set(start_binding, '$.model', 'P2S') WHERE id=?",
                         (remap.old.attempt_id,))
    else:
        service._lock.close()
        monkeypatch.setattr(service, '_owner', None)
        assert not service.owns_transport
        expected = (503, 'PRINTER_TRANSPORT_NOT_OWNED')
    before, sampled = _snapshot(remap.state.db), list(remap.samples)
    reviewed = _get(remap, remap.old.url)
    assert reviewed['slice'] == remap.old.receipt
    assert reviewed['simulatorRemapEnabled'] is (guard == 'coordinator-unowned')  # Config hint, never authority.
    assert _snapshot(remap.state.db) == before and remap.samples == sampled
    _reject(remap, body, {expected}, read_only=True)


def test_review_sources_are_mutually_exclusive(remap):
    body = _body(remap)
    intent_id = _seed_queue_item(remap, remap.old.receipt)
    queued = _get(remap, f'{POST}/{intent_id}/slice')
    assert queued['slice'] == remap.old.receipt
    body['fromQueueReview'] = {key: queued[key] for key in ('intentId', 'intentFingerprint')}
    body['fromQueueReview'].update({key: body['fromCompletedReview'][key] for key in ('previewAssetId', 'previewSha256')})
    _reject(remap, body, {(422, 'INVALID_PRINTER_REQUEST')}, read_only=True)


def test_completed_remap_requires_the_real_session(remap):
    body = _body(remap)
    remap.client.cookies.clear()
    _reject(remap, body, {(401, 'SIGNIN_REQUIRED')}, read_only=True)


def test_completed_remap_is_scoped_to_its_workspace(remap):
    body, principal, other = _body(remap), 'foreign-fixture', core.new_id()
    with remap.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (other, 'Foreign workspace', core.utcnow()))
        conn.execute('INSERT INTO owners VALUES (?,?,?,?)', (principal, other, 'unused fixture verifier', core.utcnow()))
    remap.client.cookies.set(COOKIE, remap.state.auth.issue(principal))
    _reject(remap, body, {NOT_FOUND}, read_only=True)


def test_completed_remap_rechecks_the_source_after_hashing_outside_the_gate(remap, monkeypatch):
    body, service = _body(remap), remap.state.printer
    verify, effects = service._verify_completed_files, []

    def verify_then_change(workspace, prepared, artifact):
        assert not service._gate._is_owned()
        verify(workspace, prepared, artifact)
        with service.db.tx() as conn:
            conn.execute("UPDATE print_attempts SET resolution=json_set(resolution, '$.jobId', ?) WHERE id=?",
                         (core.new_id(), remap.old.attempt_id))
        effects.append(_effects(remap))

    monkeypatch.setattr(service, '_verify_completed_files', verify_then_change)
    response = remap.client.post(POST, json=body)
    _expect_error(response, *UNAVAILABLE)
    assert effects == [_effects(remap)]


def test_completed_remap_refuses_a_different_plate_or_material(remap):
    reviewed = _body(remap)
    _reject(remap, {**reviewed, 'plate': 2}, {(409, 'ARTIFACT_PLATE_MISMATCH')}, read_only=True)
    _reject(remap, {**reviewed, 'mapping': [{**reviewed['mapping'][0], 'material': 'PETG'}]},
            {(409, 'MATERIAL_INCOMPATIBLE')}, read_only=True)


def test_refused_remap_samples_inventory_without_reconciling_history(remap):
    body, service = _body(remap), remap.state.printer
    _, sim = service._adapters[remap.old.printer_id]
    sim.external_job(core.new_id())  # Not yet observed by the coordinator.
    body['mapping'][0]['trayId'] = 'tray-C'
    _reject(remap, body, {(409, 'MATERIAL_MISMATCH')})
    # The normal observer still reconciles this report; the remap did not consume it.
    with service._gate:
        service._observe_under_gate(remap.workspace, remap.old.printer_id)
    assert len(_get(remap, remap.printer_url + '/history')['items']) == 2


def test_completed_remap_refuses_ambiguous_trays_even_at_current_revision(remap):
    body, service = _body(remap), remap.state.printer
    _, sim = service._adapters[remap.old.printer_id]
    sim.set_state(trays=(*sim.state.trays, replace(sim.state.trays[0], spoolKey='also-claims-tray-A')))
    with service._gate:
        service._observe_under_gate(remap.workspace, remap.old.printer_id)
    revision = _inventory(remap, remap.printer_url)['revision']
    assert revision > body['mapping'][0]['inventoryRevision']
    body['mapping'][0]['inventoryRevision'] = revision
    _reject(remap, body, {(409, 'INVENTORY_UNAVAILABLE')})
