"""Settings diagnostics use local snapshots; support exports only safe aggregates."""

import json
import zipfile
from contextlib import closing, contextmanager
from datetime import datetime, timezone
from io import BytesIO
from types import SimpleNamespace
from unittest.mock import Mock

import pytest
from fastapi.testclient import TestClient

from services.api.adapters.printers.simulator import Simulator
from services.api.adapters.sources import egress
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import REPO, json_text, utcnow
from services.api.domain.conversation_history import begin_transfer
from services.api.domain.printer_types import ActionInput, Confirmations, IntentInput, SubmitInput
from services.api.settings import Settings
from test_printer_workflows import insert_slice

API = '/api/v1'
DIAGNOSTICS = API + '/diagnostics'
AUTH = {'username': 'synthetic-diagnostics-owner', 'password': 'synthetic diagnostics password only'}
OTHER_WORKSPACE = 'synthetic-foreign-workspace'
CID = 'synthetic-diagnostics-request'
LABEL, SERIAL = 'Synthetic diagnostics printer', 'synthetic-diagnostics-serial'
SAMPLE_TIME = 1_800_000_000.125
CHAT_REF = 'synthetic-diagnostics-chat-ref'
CHAT_CONFIG = {'baseUrl': 'https://synthetic-diagnostics-chat.invalid/v1', 'model': 'synthetic-diagnostics-model'}


@pytest.fixture
def studio(tmp_path):
    settings = Settings(tmp_path / 'synthetic-diagnostics-state', origin='http://localhost:8461', simulator=True)
    app = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app, headers={'Origin': settings.origin, 'X-Request-ID': CID}) as client:
        printer = app.state.printer
        printer.background = False
        printer.clock = Mock(return_value=SAMPLE_TIME)
        simulators = {}

        def simulator_only(row):
            assert row['adapter'] == 'simulator'
            sim = Simulator(row['serial'], printer.clock)
            simulators[row['serial']] = sim
            return sim

        printer._factory = simulator_only
        assert printer.start()
        setup = client.post(API + '/auth/setup', json=AUTH)
        assert setup.status_code == 201, setup.text
        # Foreign rows exercise the workspace filter without creating a second owner.
        with app.state.db.tx() as conn:
            workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (OTHER_WORKSPACE, 'Synthetic foreign workspace', utcnow()))
        yield SimpleNamespace(app=app, client=client, workspace=workspace, printer=printer, simulators=simulators)


@contextmanager
def _local_only(studio, monkeypatch, *, read_only=True):
    app = studio.app
    targets = [(studio.printer, '_adapter'), (egress.PublicTransport, '_request'), (egress, '_resolve')]
    targets += [(app.state.secrets, method) for method in ('get', 'put', 'delete')]
    if read_only:
        targets.append((app.state.db, 'tx'))
    with monkeypatch.context() as scoped:
        guards = []
        for target, method in targets:
            guard = Mock(name=method, side_effect=AssertionError(f'Diagnostics must not call {method}'))
            scoped.setattr(target, method, guard)
            guards.append(guard)
        yield
        for guard in guards:
            guard.assert_not_called()  # Also catch a call whose failure was swallowed by the service.


def _report(studio, monkeypatch, **kwargs):
    with _local_only(studio, monkeypatch):
        response = studio.client.get(DIAGNOSTICS, **kwargs)
    assert response.status_code == 200, response.text
    assert response.headers['Cache-Control'] == 'no-store'
    return response.json()


def _seed_provider(studio, provider, ref=None, *, workspace=None, config=None):
    with studio.app.state.db.tx() as conn:
        conn.execute('''INSERT INTO external_connections(workspace_id,provider,enabled,secret_ref,config,version)
                        VALUES (?,?,1,?,?,?)''',
                     (workspace or studio.workspace, provider, ref, json_text(config or {}), 'synthetic-config-version'))


def _seed_unobserved(studio, workspace, ident, label, serial):
    # Simulator setup immediately observes the device; seed the pre-observation store directly.
    with studio.app.state.db.tx() as conn:
        conn.execute('INSERT INTO printers(id,workspace_id,name,adapter,serial,created_at) VALUES (?,?,?,?,?,?)',
                     (ident, workspace, label, 'simulator', serial, utcnow()))


def _setup_simulator(studio):
    response = studio.client.post(API + '/printers', json={'adapter': 'simulator', 'name': LABEL, 'serial': SERIAL})
    assert response.status_code == 201, response.text
    return response.json()


def test_diagnostics_is_one_typed_owner_report_with_workspace_local_providers_and_printers(studio, monkeypatch):
    spec = studio.app.openapi()
    response_schema = spec['paths'][DIAGNOSTICS]['get']['responses']['200']['content']['application/json']['schema']

    def deref(schema):
        return spec['components']['schemas'][schema['$ref'].rsplit('/', 1)[-1]]

    schema = deref(response_schema)
    assert schema['type'] == 'object'
    for name, required in [('printers', {'id', 'fresh', 'observedAt', 'cameraHealth'}),
                           ('providers', {'id', 'label', 'route', 'state'})]:
        array = schema['properties'][name]
        assert array['type'] == 'array'
        assert required <= set(deref(array['items'])['required'])

    ident = _setup_simulator(studio)['id']
    _seed_unobserved(studio, OTHER_WORKSPACE, 'synthetic-foreign-printer', 'Synthetic foreign printer', 'foreign-serial')
    _seed_provider(studio, 'brave', 'synthetic-foreign-index-ref', workspace=OTHER_WORKSPACE)
    _seed_provider(studio, 'myminifactory', '')
    _seed_provider(studio, 'conversation', CHAT_REF, config=CHAT_CONFIG)  # A dangling ref is not a verified key.
    _seed_provider(studio, 'meshy', 'synthetic-generation-ref')

    with closing(TestClient(studio.app)) as anonymous, _local_only(studio, monkeypatch):
        denied = anonymous.get(DIAGNOSTICS)
    assert denied.status_code == 401
    assert denied.json()['code'] == 'SIGNIN_REQUIRED'

    snapshot = _report(studio, monkeypatch, params={'workspaceId': OTHER_WORKSPACE},
                       headers={'X-Workspace-ID': OTHER_WORKSPACE})
    assert [(row['id'], row['label']) for row in snapshot['printers']] == [(ident, LABEL)]
    providers = {row['id']: row for row in snapshot['providers']}
    assert len(providers) == len(snapshot['providers'])
    assert all(row.keys() == {'id', 'label', 'route', 'state'} for row in providers.values())
    for provider, (route, state) in {
        'makerworld': ('assisted_import', 'assisted_only'),
        'myminifactory': ('native_search', 'key_required'),
        'brave': ('indexed_search', 'disabled'),
        'conversation': ('conversation', 'configured_not_checked'),
        'meshy': ('generation', 'configured_not_checked'),
    }.items():
        assert (providers[provider]['route'], providers[provider]['state']) == (route, state)
    assert providers['conversation']['label'] == 'OpenAI-compatible AI'
    serialized = json.dumps(snapshot)
    for private in (SERIAL, CHAT_REF, *CHAT_CONFIG.values(), OTHER_WORKSPACE):
        assert private not in serialized

    (studio.app.state.db.root / 'restore-hold').write_text('synthetic restore marker', encoding='utf-8')
    held = _report(studio, monkeypatch)
    assert held['restoredInstallation'] is True
    assert next(row for row in held['providers'] if row['id'] == 'meshy')['state'] == 'restore_hold'


def test_diagnostics_distinguishes_unobserved_fresh_camera_loss_and_stale_samples(studio, monkeypatch):
    ident = 'synthetic-unobserved-printer'
    _seed_unobserved(studio, studio.workspace, ident, LABEL, SERIAL)

    def current():
        row, = _report(studio, monkeypatch)['printers']
        return row

    assert current() == {
        'id': ident, 'label': LABEL, 'adapter': 'simulator', 'adapterVersion': 'simulator/1',
        'firmware': None, 'identityVerified': False, 'connection': 'CONNECTING', 'fresh': False,
        'observedAt': None, 'cameraHealth': 'unverified',
        'features': dict.fromkeys(('status', 'inventory', 'upload', 'start', 'pause', 'resume', 'stop', 'camera',
                                   'officialHandoff', 'offlineFirmware'), 'unverified'),
        'unresolvedStart': None, 'unresolvedControl': None, 'restoreHeld': False, 'maintenanceState': None,
    }
    studio.printer.observe_once()
    ready = current()
    assert ready['connection'] == 'READY' and ready['fresh'] is True and ready['identityVerified'] is True
    assert ready['firmware'] == 'sim-1'
    assert ready['features']['camera'] == 'supported' and ready['features']['officialHandoff'] == 'unsupported'
    assert ready['cameraHealth'] == 'ready'
    assert datetime.fromisoformat(ready['observedAt']) == datetime.fromtimestamp(SAMPLE_TIME, timezone.utc)

    studio.printer.clock.return_value += 2
    studio.simulators[SERIAL].set_state(camera='unreachable')
    assert current() == ready  # Neither the timestamp nor the camera reading changes before the observer runs.
    studio.printer.observe_once()
    unavailable = current()
    assert unavailable['connection'] == 'READY' and unavailable['fresh'] is True
    assert unavailable['cameraHealth'] == 'unreachable'
    assert datetime.fromisoformat(unavailable['observedAt']) == datetime.fromtimestamp(SAMPLE_TIME + 2, timezone.utc)

    studio.printer.clock.return_value += 12
    assert current() == unavailable  # The observation window includes its 12-second boundary.
    studio.printer.clock.return_value += 1
    assert current() == {**unavailable, 'connection': 'STALE', 'fresh': False,
                         'identityVerified': False, 'cameraHealth': 'unknown'}


def test_diagnostics_reports_only_unresolved_journal_states(studio, monkeypatch, tmp_path):
    printer, workspace = studio.printer, studio.workspace
    view = _setup_simulator(studio)
    ident = view['id']
    db, assets = studio.app.state.db, studio.app.state.assets
    slice_id, _ = insert_slice(db, assets, tmp_path, workspace=workspace)
    intent = printer.create_intent(workspace, IntentInput(printerId=ident, sliceArtifactId=slice_id, mapping=[
        {'projectFilamentId': 'project-PLA', 'material': 'PLA', 'amsUnitId': 'sim-ams', 'trayId': 'tray-B',
         'inventoryRevision': view['inventory']['revision']},
    ]), CID)['id']
    preflight = printer.preflight(workspace, intent, Confirmations(plateClear=True, materialsChecked=True), CID)
    sim = studio.simulators[SERIAL]
    sim.start_reply_lost = True
    attempt = printer.submit(workspace, intent, SubmitInput(preflightToken=preflight['preflightToken'], explicitStart=True),
                             'synthetic-start-key', CID)
    assert printer.dispatch_once()
    pending = _report(studio, monkeypatch)['printers'][0]
    assert (pending['unresolvedStart'], pending['unresolvedControl']) == ('START_UNKNOWN', None)
    assert attempt['id'] not in json.dumps(pending)

    printer.observe_once()  # The simulator did start; only the observer resolves the start journal.
    simulated_job = sim.state.job.id
    sim.control_reply_lost = True
    action = printer.submit_action(workspace, ident, ActionInput(action='pause', jobId=simulated_job, expectedExecution='PRINTING'),
                                   'synthetic-control-key', CID)
    assert printer.dispatch_once()
    pending = _report(studio, monkeypatch)['printers'][0]
    assert (pending['unresolvedStart'], pending['unresolvedControl']) == (None, 'OUTCOME_UNKNOWN')
    serialized = json.dumps(pending)
    assert simulated_job not in serialized and action['id'] not in serialized


def test_support_bundle_publishes_only_redacted_aggregate_snapshot(studio, monkeypatch, tmp_path):
    app, client, workspace = studio.app, studio.client, studio.workspace
    db, assets, jobs = app.state.db, app.state.assets, app.state.studio.jobs
    ident = _setup_simulator(studio)['id']
    key = 'synthetic-diagnostics-key-never-export'
    app.state.secrets.put(CHAT_REF, key)
    _seed_provider(studio, 'conversation', CHAT_REF, config=CHAT_CONFIG)
    transfer_project = 'synthetic-receipt-project'
    transfer_host, transfer_model = 'synthetic-receipt-host.invalid', 'synthetic-receipt-model'
    receipt = begin_transfer(db, workspace, transfer_project, 1, transfer_host, transfer_model, 1)
    raw_log = 'synthetic raw log entry never export'
    runtime_log = 'synthetic private operational record never export'
    (db.root / 'logs' / 'service-errors.log').write_text(raw_log, encoding='utf-8')
    (db.root / 'logs' / 'runtime.jsonl').write_text(json_text({'fixture': runtime_log}) + '\n', encoding='utf-8')
    model = tmp_path / 'synthetic-private-model.stl'
    contents = b'synthetic private model bytes; not geometry'
    model.write_bytes(contents)
    asset = assets.put(workspace, model, model.name)
    assets.put(OTHER_WORKSPACE, model, 'synthetic-foreign-model.stl')
    job_id = 'synthetic-private-job-id'
    with db.tx() as conn:
        conn.executemany('''INSERT INTO jobs(id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at)
                            VALUES (?,?,'import',?,?,?,?,?)''', [
            (job_id, workspace, 'completed', json_text({'filename': model.name}), CID, utcnow(), utcnow()),
            ('synthetic-foreign-job', OTHER_WORKSPACE, 'failed', '{}', CID, utcnow(), utcnow()),
        ])

    local = _report(studio, monkeypatch)
    assert local['printers'][0]['id'] == ident
    chat = next(row for row in local['providers'] if row['id'] == 'conversation')
    assert chat['state'] == 'configured_not_checked'
    assert key not in json.dumps(local)
    with _local_only(studio, monkeypatch, read_only=False):
        accepted = client.post(DIAGNOSTICS + '/bundle')
        assert accepted.status_code == 202, accepted.text
        row = jobs._claim()
        assert row['id'] == accepted.json()['id'] and row['kind'] == 'support'
        jobs._execute(row)  # Run the real job and finalize its asset without a background worker.
    response = client.get(f'{API}/jobs/{row["id"]}')
    assert response.status_code == 200, response.text
    completed = response.json()
    assert completed['state'] == 'completed', completed
    download = client.get(f'{API}/assets/{completed["result"]["assetId"]}')
    assert download.status_code == 200, download.text
    assert download.headers['Content-Type'] == 'application/zip'

    with zipfile.ZipFile(BytesIO(download.content)) as archive:
        assert sorted(archive.namelist()) == ['diagnostics.json', 'manifest.json']
        diagnostics, manifest = [archive.read(name).decode('utf-8') for name in ('diagnostics.json', 'manifest.json')]
    snapshot = json.loads(diagnostics)
    assert json.loads(manifest)['included'] == ['diagnostics.json']
    assert set(snapshot) == {
        'version', 'operatingSystem', 'release', 'architecture', 'python', 'sqlite', 'migrations', 'memoryBytes',
        'logicalCPUs', 'diskFreeBytes', 'assets', 'jobs', 'worker', 'mode', 'secretStore', 'secretStoreHealth',
        'restoredInstallation', 'serviceLifecycle', 'developmentHost',
    }
    assert snapshot['assets'] == local['assets'] == {'count': 1, 'logicalBytes': len(contents)}
    assert snapshot['jobs'] == local['jobs'] == {'completed': 1}  # Neither the foreign job nor this bundle itself.
    assert snapshot['worker'] == {'running': False, 'observedAt': None, 'maxConcurrent': 1}
    assert snapshot['secretStoreHealth'] == {'state': 'development_only', 'itemAccessVerified': False}
    # Public migration filenames can contain a provider category; they aren't provider records.
    assert snapshot.pop('migrations') == local['migrations'] == sorted(p.name for p in (REPO / 'migrations').glob('[0-9]*.sql'))
    diagnostics = json.dumps(snapshot)
    for private in (AUTH['username'], AUTH['password'], workspace, OTHER_WORKSPACE, ident, LABEL, SERIAL, job_id, CID,
                    asset['id'], asset['sha256'], model.name, contents.decode(), db.root.name, app.state.settings.origin,
                    chat['id'], chat['label'], CHAT_REF, key, *CHAT_CONFIG.values(), 'synthetic-config-version',
                    transfer_project, transfer_host, transfer_model, receipt, raw_log, runtime_log):
        assert private not in diagnostics and private not in manifest
