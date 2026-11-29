"""Direct simulator fixtures using the production SQLite migration. Never contact a device."""

import subprocess
import sys
import threading
import time
import zipfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace

import pytest

from services.api.adapters.printers import AdapterError, Job
from services.api.adapters.printers.simulator import Simulator
from services.api.auth import MemorySecrets
from services.api.core import ApiError, AssetStore, Db, json_text, new_id, utcnow
from services.api.domain.printer import PrinterService
from services.api.domain.printer_types import (
    ActionInput, Confirmations, IntentInput, MaintenanceInput, MaintenanceStep, QueueInput,
    ReadinessInput, ReconcileInput, RestoreRelease, ResultInput, Setup, SubmitInput,
)

WS, CID = 'owner', 'fixture-request'
READY = Confirmations(plateClear=True, materialsChecked=True)
INTERNAL_PATH = 'Metadata/plate_1.gcode'


def insert_slice(db, assets, tmp_path, rows=None, *, workspace=WS):
    """Same validated-output boundary as Studio.finalize(kind='slice'); synthetic G-code bytes."""
    ident = new_id()
    local = tmp_path / (ident + '.gcode.3mf')
    with zipfile.ZipFile(local, 'w') as archive:
        archive.writestr(INTERNAL_PATH, '; test artifact - not executable on a physical printer\n')
    asset = assets.put(workspace, local, local.name, 'model/3mf', 'slice')
    payload = {
        'assetId': asset['id'], 'previewAssetId': asset['id'], 'artifactSha256': asset['sha256'],
        'internalPath': INTERNAL_PATH, 'plate': 1, 'projectPlate': 'logical-plate-A',
        'engine': {'id': 'synthetic-fixture', 'version': '1'},
        'profile': {'id': 'fixture', 'nozzleMm': 0.4, 'plateType': 'textured_plate'},
        'filaments': [{'index': pos, 'projectFilamentId': name, 'material': material, 'used': used}
                      for pos, (name, material, used) in enumerate(rows or [('project-PLA', 'PLA', True)])],
    }
    with db.tx() as conn:
        conn.execute('INSERT OR IGNORE INTO projects(id,workspace_id,title,current_revision,created_at,updated_at) VALUES (?,?,?,?,?,?)',
                     ('project', workspace, 'Fixture', 1, utcnow(), utcnow()))
        conn.execute('INSERT INTO jobs(id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?)',
                     (ident, workspace, 'slice', 'completed', '{}', CID, utcnow(), utcnow()))
        conn.execute('INSERT INTO slice_artifacts VALUES (?,?,?,?,?,?,?,?)',
                     (ident, workspace, 'project', 1, asset['id'], asset['id'], json_text(payload), utcnow()))
    return ident, asset['id']


class Rig:
    def __init__(self, tmp_path):
        self.now = 1_800_000_000.0
        self.db = Db(tmp_path / 'db')
        self.assets = AssetStore(self.db)
        self.secrets = MemorySecrets()
        self.slice, self.asset = insert_slice_with_workspace(self.db, self.assets, tmp_path)
        self.adapters = {}
        self.restart()
        self.id = self.service.setup(WS, Setup(name='Synthetic printer', adapter='simulator', serial='fixture-sim'), CID)['id']
        self.sim = self.adapters['fixture-sim']

    def clock(self):
        return self.now

    def factory(self, row):
        if row['serial'] not in self.adapters:
            self.adapters[row['serial']] = Simulator(row['serial'], self.clock)
        return self.adapters[row['serial']]

    def restart(self):
        if hasattr(self, 'service'):
            self.service.close()
        self.service = PrinterService(self.db, self.assets, self.secrets, clock=self.clock, adapter_factory=self.factory, background=False)
        assert self.service.start() is True

    def view(self):
        return self.service.get_printer(WS, self.id)

    def intent(self, selections=(('project-PLA', 'PLA', 'tray-B'),), slice_id=None):
        inv = self.view()['inventory']['revision']
        return self.service.create_intent(WS, IntentInput(printerId=self.id, sliceArtifactId=slice_id or self.slice, mapping=[
            {'projectFilamentId': material_id, 'material': material, 'amsUnitId': 'sim-ams', 'trayId': tray, 'inventoryRevision': inv}
            for material_id, material, tray in selections
        ]), CID)['id']

    def approval(self, ident):
        pre = self.service.preflight(WS, ident, READY, CID)
        assert pre['ready'] is True, pre
        return SubmitInput(preflightToken=pre['preflightToken'], explicitStart=True)

    def submit(self, ident, key='first'):
        return self.service.submit(WS, ident, self.approval(ident), key, CID)['id']


def insert_slice_with_workspace(db, assets, tmp_path):
    with db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (WS, 'Owner', utcnow()))
    return insert_slice(db, assets, tmp_path)


@pytest.fixture
def rig(tmp_path):
    runtime = Rig(tmp_path)
    yield runtime
    runtime.service.close()


def code(expected, func, *args):
    with pytest.raises(ApiError) as err:
        func(*args)
    assert err.value.code == expected


def finding(rig, intent, expected):
    failed = rig.service.preflight(WS, intent, READY, CID)
    assert not failed['ready'] and failed['preflightToken'] is None
    assert failed['findings'][0]['code'] == expected
    return failed['findings'][0]


@pytest.mark.parametrize('multiple', [False, True], ids=['non-first-tray', 'unused-between-used'])
def test_t11_project_order_uses_opaque_trays(rig, tmp_path, multiple):
    if multiple:
        slice_id, _ = insert_slice(rig.db, rig.assets, tmp_path,
                                   [('left', 'PLA', True), ('unused', 'PLA', False), ('right', 'PETG', True)])
        ident = rig.intent((('right', 'PETG', 'tray-C'), ('left', 'PLA', 'tray-B')), slice_id)
        expected = (('sim-ams', 'tray-B'), None, ('sim-ams', 'tray-C'))
    else:
        ident, expected = rig.intent(), (('sim-ams', 'tray-B'),)
    attempt = rig.submit(ident)
    assert rig.service.dispatch_once()
    assert rig.sim.starts[0].mapping == expected
    assert rig.sim.starts[0].plate == 1 and rig.sim.starts[0].internal_path == INTERNAL_PATH
    assert rig.service.get_intent(WS, ident)['prepared']['projectPlate'] == 'logical-plate-A'
    rig.service.observe_once()
    state = rig.service.get_attempt(WS, attempt)
    assert state['uploadReceipt']['uploadKey'] == attempt
    assert state['observedExecution'] == 'PRINTING' and state['commandOutcome'] == 'ACKNOWLEDGED'


def test_t12_stale_inventory_and_changed_after_upload(rig, monkeypatch):
    intent = rig.intent()
    token = rig.approval(intent)
    rig.sim.frozen = True
    rig.now += 13
    finding(rig, intent, 'PRINTER_STATUS_STALE')
    code('PRINTER_STATUS_STALE', rig.service.submit, WS, intent, token, 'first', CID)
    rig.sim.frozen = False
    rig.service.observe_once()
    code('PREFLIGHT_CHANGED', rig.service.submit, WS, intent, token, 'first', CID)
    attempt = rig.submit(intent)
    upload = rig.sim.upload

    def swap(source, key):
        receipt = upload(source, key)
        trays = rig.sim.state.trays
        rig.sim.set_state(trays=(*trays[:1], replace(trays[1], spoolKey='another-PLA-same-color'), *trays[2:]))
        return receipt

    monkeypatch.setattr(rig.sim, 'upload', swap)
    assert rig.service.dispatch_once()
    ledger = rig.service.get_attempt(WS, attempt)
    assert (ledger['state'], ledger['issue'], ledger['startMayHaveBeenSentAt']) == ('ABORTED', 'INVENTORY_CHANGED', None)
    assert rig.sim.starts == [] and rig.view()['inventory']['revision'] == 2


def test_preflight_expiry_and_progress_do_not_invalidate_otherwise(rig):
    intent = rig.intent()
    token = rig.approval(intent)
    rig.now += 61
    rig.service.observe_once()
    code('PREFLIGHT_EXPIRED', rig.service.submit, WS, intent, token, 'first', CID)
    again = rig.approval(intent)
    rig.sim.set_state(progress=19)
    assert rig.service.submit(WS, intent, again, 'second', CID)['state'] == 'UPLOADING'


def test_t13_duplicate_submission_is_durable_and_payload_conflicts(rig):
    intent = rig.intent()
    token = rig.approval(intent)
    second_token = rig.approval(intent)
    barrier = threading.Barrier(2)

    def send():
        barrier.wait(timeout=5)
        return rig.service.submit(WS, intent, token, 'same', CID)['id']

    with ThreadPoolExecutor(max_workers=2) as pool:
        futures = [pool.submit(send) for _ in range(2)]
        first, duplicate = [future.result(timeout=10) for future in futures]
    assert duplicate == first
    code('IDEMPOTENCY_KEY_CONFLICT', rig.service.submit, WS, intent, second_token, 'same', CID)
    code('INTENT_ALREADY_SUBMITTED', rig.service.submit, WS, intent, second_token, 'new-key', CID)
    assert rig.service.dispatch_once()
    assert not rig.service.dispatch_once()
    assert len(rig.sim.starts) == 1
    rig.restart()
    assert rig.service.submit(WS, intent, token, 'same', CID)['id'] == first


class Interrupted(BaseException):
    pass


@pytest.mark.parametrize('write_happened', [False, True], ids=['before-write', 'after-write'])
def test_t14_marker_before_write_and_no_start_replay(rig, monkeypatch, write_happened):
    intent = rig.intent()
    enqueued = rig.intent()
    attempt = rig.submit(intent)
    start = rig.sim.request_start

    def crash(cmd):
        journal = rig.service.get_attempt(WS, attempt)
        assert journal['state'] == 'START_PENDING' and journal['startMayHaveBeenSentAt'] is not None
        if write_happened:
            start(cmd)
        raise Interrupted()

    monkeypatch.setattr(rig.sim, 'request_start', crash)
    with pytest.raises(Interrupted):
        rig.service.dispatch_once()
    rig.restart()
    assert rig.service.get_attempt(WS, attempt)['state'] == 'START_UNKNOWN'
    assert rig.service.dispatch_once() is False
    assert len(rig.sim.starts) == int(write_happened)
    if write_happened:
        rig.service.observe_once()
        row = rig.service.get_attempt(WS, attempt)
        assert (row['state'], row['commandOutcome'], row['observedExecution']) == ('START_ACCEPTED', 'UNKNOWN', 'PRINTING')
    else:
        denied = finding(rig, enqueued, 'PRINTER_START_UNRESOLVED')
        assert denied['nextAction'] == ('Check the saved attempt in Printer and inspect the printer and plate. '
                                        'Reconcile the outcome before requesting another start.')
        assert rig.sim.starts == []
        reconcile = rig.service.reconcile_start(WS, attempt, ReconcileInput(decision='prepareRetry', confirmedPrinterAndPlateChecked=True), CID)
        assert reconcile['retryIntent']['retryOf'] == attempt and reconcile['attempt']['state'] == 'RESOLVED_NO_MATCH'
        assert not rig.service.dispatch_once() and rig.sim.starts == []


def test_t15_unrelated_job_even_same_file_is_external(rig, monkeypatch):
    def reply_lost(_):
        raise AdapterError('SIMULATED_NO_REPLY')

    monkeypatch.setattr(rig.sim, 'request_start', reply_lost)
    attempt = rig.submit(rig.intent())
    assert rig.service.dispatch_once()
    sha = rig.assets.get(WS, rig.asset)['sha256']
    rig.sim.set_state(execution='PRINTING', job=Job('external', 'PRINTING', artifactSha256=sha, plate=1, internalPath=INTERNAL_PATH))
    rig.service.observe_once()
    entry = rig.service.history(WS, rig.id, 10)['items'][0]
    assert entry['external'] and entry['attemptId'] is None
    assert rig.service.get_attempt(WS, attempt)['state'] == 'START_UNKNOWN'
    code('PRINTER_BUSY', rig.service.reconcile_start, WS, attempt, ReconcileInput(decision='confirmNotStarted', confirmedPrinterAndPlateChecked=True), CID)


def test_t16_control_is_targeted_and_ack_is_not_observed_execution(rig):
    rig.sim.external_job('external-one')
    for action, expected, observed, waiting in [
        ('pause', 'PRINTING', 'PAUSED', 'OBSERVATION_PENDING'), ('resume', 'PAUSED', 'PRINTING', 'OBSERVATION_PENDING'),
        ('stop', 'PRINTING', 'CANCELLED', 'STOP_PENDING'),
    ]:
        body = ActionInput(action=action, jobId='external-one', expectedExecution=expected)
        queued = rig.service.submit_action(WS, rig.id, body, action, CID)
        assert queued['commandOutcome'] == 'REQUESTED' and queued['dispatchDeadline'] and queued['expectedExecution'] == expected
        assert rig.service.dispatch_once()
        ack = rig.service.get_action(WS, queued['id'])
        assert ack['commandOutcome'] == 'ACKNOWLEDGED' and ack['phase'] == waiting and ack['observedEffect'] is None
        rig.service.observe_once()
        assert rig.service.get_action(WS, queued['id'])['observedEffect'] == observed
    annotated = rig.service.record_result(WS, rig.id, 'external-one', ResultInput(result='needs_improvement'), CID)
    assert annotated['observedExecution'] == 'CANCELLED' and annotated['userResult'] == 'needs_improvement'


def test_t16_same_job_state_change_before_admission_queues_nothing(rig):
    rig.sim.external_job('reviewed')
    rig.service.observe_once()
    assert rig.view()['status']['execution'] == 'PRINTING'
    old = ActionInput(action='stop', jobId='reviewed', expectedExecution='PRINTING')
    rig.sim.set_state(execution='PAUSED', job=Job('reviewed', 'PAUSED'))
    code('PRINTER_TARGET_CHANGED', rig.service.submit_action, WS, rig.id, old, 'stale-stop', CID)
    assert not rig.service.history(WS, rig.id, 10)['actions']
    assert not rig.service.dispatch_once() and rig.sim.controls == []
    assert rig.view()['status']['execution'] == 'PAUSED'

    reviewed = ActionInput(action='stop', jobId='reviewed', expectedExecution='PAUSED')
    queued = rig.service.submit_action(WS, rig.id, reviewed, 'fresh-stop', CID)
    assert queued['expectedExecution'] == 'PAUSED'
    assert rig.service.dispatch_once()
    rig.service.observe_once()
    assert rig.service.get_action(WS, queued['id'])['observedEffect'] == 'CANCELLED'
    assert [cmd.expected_execution for cmd in rig.sim.controls] == ['PAUSED']


def test_t16_same_job_state_change_before_dispatch_keeps_only_original_receipt(rig):
    rig.sim.external_job('reviewed')
    reviewed = ActionInput(action='stop', jobId='reviewed', expectedExecution='PRINTING')
    queued = rig.service.submit_action(WS, rig.id, reviewed, 'stop-receipt', CID)
    rig.sim.set_state(execution='PAUSED', job=Job('reviewed', 'PAUSED'))
    assert rig.service.dispatch_once() and rig.sim.controls == []
    stopped = rig.service.get_action(WS, queued['id'])
    assert (stopped['commandOutcome'], stopped['issue'], stopped['commandMayHaveBeenSentAt'], stopped['observedEffect']) == (
        'NOT_SENT', 'PRINTER_TARGET_CHANGED', None, None)
    assert rig.service.submit_action(WS, rig.id, reviewed, 'stop-receipt', CID) == stopped
    updated = ActionInput(action='stop', jobId='reviewed', expectedExecution='PAUSED')
    code('IDEMPOTENCY_KEY_CONFLICT', rig.service.submit_action, WS, rig.id, updated, 'stop-receipt', CID)
    assert not rig.service.dispatch_once() and rig.sim.controls == []


def _steps_to_verify(rig, session):
    for step in ('cloudSwitchConfirmed', 'officialMaintenanceComplete', 'lanReturnConfirmed'):
        session = rig.service.maintenance_step(WS, session['id'], MaintenanceStep(step=step, expectedVersion=session['version']), CID)
    return session


def test_t17_maintenance_restart_and_explicit_release(rig):
    first, second = rig.intent(), rig.intent()
    queue = rig.service.get_queue(WS, rig.id)
    rig.service.set_queue(WS, rig.id, QueueInput(expectedVersion=queue['version'], intentIds=[second, first]), CID)
    token = rig.approval(first)
    session = rig.service.begin_maintenance(WS, rig.id, MaintenanceInput(), CID)
    rig.sim.set_state(connection='UNREACHABLE')
    rig.restart()
    assert rig.service.get_maintenance(WS, session['id'])['state'] == 'AWAITING_CLOUD_SWITCH'
    code('PRINTER_MAINTENANCE_HOLD', rig.service.submit, WS, first, token, 'first', CID)
    session = _steps_to_verify(rig, session)
    session = rig.service.maintenance_step(WS, session['id'], MaintenanceStep(step='verify', expectedVersion=session['version']), CID)
    assert session['state'] == 'ACTION_REQUIRED' and session['verification']['code'] == 'PRINTER_STATUS_STALE'
    rig.sim.set_state(connection='READY')
    for step in ('verify', 'release'):
        session = rig.service.maintenance_step(WS, session['id'], MaintenanceStep(step=step, expectedVersion=session['version']), CID)
    assert session['state'] == 'NORMAL' and session['verification']['serial'] == 'fixture-sim'
    assert [item['id'] for item in rig.service.get_queue(WS, rig.id)['items']] == [second, first]
    code('PREFLIGHT_EXPIRED', rig.service.submit, WS, first, token, 'first', CID)
    assert rig.sim.starts == []


def test_t18_unfamiliar_firmware_keeps_physical_capability_unverified(rig):
    intent = rig.intent()
    session = _steps_to_verify(rig, rig.service.begin_maintenance(WS, rig.id, MaintenanceInput(), CID))
    rig.sim.set_state(firmware='sim-unfamiliar')
    session = rig.service.maintenance_step(WS, session['id'], MaintenanceStep(step='verify', expectedVersion=session['version']), CID)
    assert session['verification']['code'] == 'FIRMWARE_CAPABILITY_UNVERIFIED' and session['hold']
    assert rig.view()['capabilities']['features']['start']['state'] == 'unverified'
    finding(rig, intent, 'PRINTER_MAINTENANCE_HOLD')
    assert not rig.service.dispatch_once()


def test_t19_many_camera_snapshot_viewers_camera_loss_independent(rig):
    a, b = [rig.service.camera_session(WS, rig.id) for _ in range(2)]
    assert a['id'] != b['id']
    assert rig.service.camera_frame(WS, rig.id, a['id']) == rig.service.camera_frame(WS, rig.id, b['id'])
    code('CAMERA_SESSION_UNAVAILABLE', rig.service.camera_frame, 'another-workspace', rig.id, a['id'])
    rig.sim.set_state(camera='unreachable')
    code('CAMERA_UNAVAILABLE', rig.service.camera_frame, WS, rig.id, b['id'])
    assert rig.service.dispatch_once() is False
    rig.submit(rig.intent())
    assert rig.service.dispatch_once() and len(rig.sim.starts) == 1


def test_t29_os_lifetime_lock_outlasts_stalled_owner_and_deadline(rig, monkeypatch):
    attempt = rig.submit(rig.intent())
    stalled, resume = threading.Event(), threading.Event()
    underlying = rig.sim.request_start

    def wait_before_publication(cmd):
        stalled.set()
        assert resume.wait(15)
        return underlying(cmd)

    monkeypatch.setattr(rig.sim, 'request_start', wait_before_publication)
    with ThreadPoolExecutor(max_workers=1) as pool:
        owner = pool.submit(rig.service.dispatch_once)
        try:
            assert stalled.wait(5)
            rig.now += 601  # An expired approval is not an expired OS transport lease.
            proc = subprocess.run([sys.executable, '-B', '-c', '''
import sys
from pathlib import Path
from services.api.core import Db, AssetStore
from services.api.auth import MemorySecrets
from services.api.domain.printer import PrinterService
root = Db(Path(sys.argv[1]))
p = PrinterService(root, AssetStore(root), MemorySecrets(), background=False)
print(p.start(), p.dispatch_once())
p.close()
''', str(rig.db.root)], check=True, timeout=10, capture_output=True, text=True)
            assert proc.stdout.strip() == 'False False'
            assert rig.service.get_attempt(WS, attempt)['state'] == 'START_PENDING'
        finally:
            resume.set()
        assert owner.result(timeout=5)
    assert rig.sim.starts == []
    rig.restart()
    assert rig.service.get_attempt(WS, attempt)['state'] == 'START_UNKNOWN'
    assert not rig.service.dispatch_once()


@pytest.mark.parametrize('submit_wins', [False, True], ids=['hold-wins', 'submit-wins'])
def test_t30_maintenance_and_submit_same_gate(rig, monkeypatch, submit_wins):
    intent = rig.intent()
    token = rig.approval(intent)
    if submit_wins:
        upload_entered, allow_upload = threading.Event(), threading.Event()
        transfer = rig.sim.upload

        def slow_upload(source, key):
            upload_entered.set()
            assert allow_upload.wait(5)
            return transfer(source, key)

        monkeypatch.setattr(rig.sim, 'upload', slow_upload)
        rig.service.submit(WS, intent, token, 'first', CID)
        with ThreadPoolExecutor(max_workers=1) as pool:
            dispatch = pool.submit(rig.service.dispatch_once)
            try:
                assert upload_entered.wait(5)
                code('PRINTER_SUBMISSION_BUSY', rig.service.begin_maintenance, WS, rig.id, MaintenanceInput(), CID)
            finally:
                allow_upload.set()
            assert dispatch.result(timeout=5)
        assert len(rig.sim.starts) == 1 and rig.view()['maintenance'] is None
    else:
        with ThreadPoolExecutor(max_workers=1) as pool:
            sent = threading.Event()

            def submit():
                sent.set()
                code('PRINTER_MAINTENANCE_HOLD', rig.service.submit, WS, intent, token, 'first', CID)

            # Force overlap: the submit call starts while the winner holds the coordinator.
            with rig.service._gate:
                outsider = pool.submit(submit)
                assert sent.wait(5)
                assert rig.service.begin_maintenance(WS, rig.id, MaintenanceInput(), CID)['hold']
            outsider.result(timeout=5)
        assert not rig.service.dispatch_once() and rig.sim.starts == []


def test_t31_unknown_control_is_not_replayed_against_replacement(rig):
    rig.sim.external_job('old')
    body = ActionInput(action='stop', jobId='old', expectedExecution='PRINTING')
    action = rig.service.submit_action(WS, rig.id, body, 'stop-key', CID)
    rig.sim.control_reply_lost = True
    assert rig.service.dispatch_once()
    assert rig.service.get_action(WS, action['id'])['phase'] == 'OUTCOME_UNKNOWN'
    rig.restart()
    rig.sim.external_job('replacement')
    rig.service.observe_once()
    ledger = rig.service.get_action(WS, action['id'])
    assert ledger['commandOutcome'] == 'UNKNOWN' and ledger['observedEffect'] == 'TARGET_REPLACED'
    code('PRINTER_TARGET_CHANGED', rig.service.submit_action, WS, rig.id, body, 'new-stop', CID)
    assert not rig.service.dispatch_once() and [cmd.job_id for cmd in rig.sim.controls] == ['old']


def test_t32_manual_always_requires_fresh_identity_and_artifact(rig):
    intent = rig.intent()
    missing = rig.service.preflight(WS, intent, Confirmations(), CID)
    assert missing['findings'][0]['details']['required'] == ['plateClear', 'materialsChecked']
    rig.sim.set_state(serial='different-printer')
    finding(rig, intent, 'PRINTER_IDENTITY_MISMATCH')
    rig.sim.set_state(serial='fixture-sim')
    rig.assets.path(WS, rig.asset).write_bytes(b'changed bytes')
    finding(rig, intent, 'ARTIFACT_INTEGRITY')
    assert not rig.service.dispatch_once()


def test_manual_facts_revision_and_observed_conflict(rig):
    code('REPORTED_CONFIGURATION_MISMATCH', rig.service.record_readiness, WS, rig.id,
         ReadinessInput(expectedRevision=1, inventoryRevision=1, physicallyChecked=True, nozzleMm=0.6), CID)
    rig.sim.set_state(nozzle_mm=None)
    result = rig.service.record_readiness(WS, rig.id, ReadinessInput(expectedRevision=1, inventoryRevision=1, physicallyChecked=True,
        nozzleMm=0.4, spools=[{'amsUnitId': 'sim-ams', 'trayId': 'tray-D', 'material': 'PLA', 'remainingGramsEstimate': 100}]), CID)
    assert result['inventory']['revision'] == 2 and result['readiness']['nozzleSource'] == 'manual'
    intent = rig.intent((('project-PLA', 'PLA', 'tray-D'),))
    assert rig.approval(intent)
    trays = rig.sim.state.trays
    rig.sim.set_state(trays=(*trays[:-1], replace(trays[-1], spoolKey='swap')))
    finding(rig, intent, 'INVENTORY_CHANGED')


def test_restore_holds_per_printer_void_unsent_work_and_require_fresh_exact_release(rig):
    other = rig.service.setup(WS, Setup(name='Other fixture', adapter='simulator', serial='other-sim'), CID)['id']
    enqueued, unsent = rig.intent(), rig.intent()
    attempt = rig.submit(unsent)
    marker = rig.db.root / 'restore-hold'
    marker.write_text('fixture-restore', encoding='utf-8')
    rig.restart()
    hold = rig.view()['restoreHold']
    assert hold['active'] and marker.is_file()
    assert rig.service.get_attempt(WS, attempt)['state'] == 'ABORTED' and not rig.service.dispatch_once()
    assert rig.service.get_printer(WS, other)['restoreHold']['id'] != hold['id']
    finding(rig, enqueued, 'PRINTER_RESTORE_HOLD')
    code('RESTORE_HOLD_CHANGED', rig.service.release_restore_hold, WS, rig.id,
         RestoreRelease(holdId='bad', confirmedPrinterAndPlateChecked=True), CID)
    exact = RestoreRelease(holdId=hold['id'], confirmedPrinterAndPlateChecked=True)
    rig.sim.set_state(connection='UNREACHABLE')
    code('PRINTER_STATUS_STALE', rig.service.release_restore_hold, WS, rig.id, exact, CID)
    rig.sim.set_state(connection='READY')
    released = rig.service.release_restore_hold(WS, rig.id, exact, CID)
    assert not released['active'] and released['releaseEvidence']['serial'] == 'fixture-sim'
    rig.restart()
    assert rig.view()['restoreHold'] == released and marker.is_file()
    assert rig.service.get_printer(WS, other)['restoreHold']['active']
    assert rig.approval(enqueued) and not rig.service.dispatch_once()


def test_restore_does_not_clear_an_unknown_start_hold(rig, monkeypatch):
    def unknown(_):
        raise AdapterError('SIMULATED_NO_REPLY')

    monkeypatch.setattr(rig.sim, 'request_start', unknown)
    attempt = rig.submit(rig.intent())
    assert rig.service.dispatch_once()
    (rig.db.root / 'restore-hold').write_text('fixture-restore', encoding='utf-8')
    rig.restart()
    exact = RestoreRelease(holdId=rig.view()['restoreHold']['id'], confirmedPrinterAndPlateChecked=True)
    code('PRINTER_START_UNRESOLVED', rig.service.release_restore_hold, WS, rig.id, exact, CID)
    rig.service.reconcile_start(WS, attempt, ReconcileInput(decision='confirmNotStarted', confirmedPrinterAndPlateChecked=True), CID)
    assert rig.service.release_restore_hold(WS, rig.id, exact, CID)['active'] is False
    assert rig.sim.starts == []


def test_http_authenticated_slice_to_simulated_print(tmp_path):
    from fastapi.testclient import TestClient

    from services.api.app import create_app
    from services.api.settings import Settings

    config = Settings(state=tmp_path / 'db', simulator=True)
    app = create_app(config, secret_store=MemorySecrets())
    with TestClient(app, headers={'Origin': config.origin}) as client:
        prefix = '/api/v1'
        assert client.get(prefix + '/printers').status_code == 401
        assert client.post(prefix + '/auth/setup', json={'username': 'test-owner', 'password': 'test-fixture-password'}).status_code == 201
        with app.state.db.read() as conn:
            workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        sid, _ = insert_slice(app.state.db, app.state.assets, tmp_path, workspace=workspace)
        printer = client.post(prefix + '/printers', json={'adapter': 'simulator', 'name': 'HTTP test only'})
        assert printer.status_code == 201, printer.text
        d = printer.json()
        ident = client.post(prefix + '/print-intents', json={
            'printerId': d['id'], 'sliceArtifactId': sid,
            'mapping': [{'projectFilamentId': 'project-PLA', 'material': 'PLA', 'amsUnitId': 'sim-ams',
                         'trayId': 'tray-B', 'inventoryRevision': d['inventory']['revision']}],
        })
        assert ident.status_code == 201, ident.text
        path = f'{prefix}/print-intents/{ident.json()["id"]}'
        preflight = client.post(path + '/preflight', json={'plateClear': True, 'materialsChecked': True}).json()
        assert preflight['ready']
        secret = preflight['preflightToken']
        bad = client.post(path + '/submit', json={'explicitStart': 1, 'preflightToken': secret})
        assert bad.status_code == 422 and secret not in bad.text
        assert bad.headers['X-Request-ID'] == bad.json()['correlationId']
        kwargs = {'json': {'explicitStart': True, 'preflightToken': secret}, 'headers': {'Idempotency-Key': 'http-key'}}
        submitted = client.post(path + '/submit', **kwargs)
        assert submitted.status_code == 202, submitted.text
        attempt = submitted.json()['id']
        assert client.post(path + '/submit', **kwargs).json()['id'] == attempt
        until = time.monotonic() + 3
        while True:
            current = client.get(f'{prefix}/attempts/{attempt}').json()
            if current['observedExecution'] == 'PRINTING' or time.monotonic() >= until:
                break
            time.sleep(0.05)
        assert current['observedExecution'] == 'PRINTING', current
        assert client.get(f'{prefix}/printers/{d["id"]}/queue').json()['items'] == []
        ledger = f'{prefix}/printers/{d["id"]}/history'
        assert client.get(ledger).json()['items'][0]['attemptId'] == attempt
        action = {'action': 'stop', 'jobId': current['observedJobId']}
        endpoint = f'{prefix}/printers/{d["id"]}/job-actions'
        headers = {'Idempotency-Key': 'http-review-fixture'}
        legacy = client.post(endpoint, json=action, headers=headers)
        assert legacy.status_code == 422 and legacy.json()['code'] == 'INVALID_PRINTER_REQUEST'
        stale = client.post(endpoint, json={**action, 'expectedExecution': 'PAUSED'}, headers=headers)
        assert stale.status_code == 409 and stale.json()['code'] == 'PRINTER_TARGET_CHANGED'
        assert client.get(ledger).json()['actions'] == []
        reviewed = client.post(endpoint, json={**action, 'expectedExecution': 'PRINTING'}, headers=headers)
        assert reviewed.status_code == 202 and reviewed.json()['expectedExecution'] == 'PRINTING'
