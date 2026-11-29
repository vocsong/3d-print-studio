"""T24 / A04–A05: fixture-paid output, portable review gates, and opt-in native slicing to a simulator."""

from hashlib import sha256
from unittest.mock import Mock

import pytest
import trimesh
from fastapi.testclient import TestClient
from test_external import ROOT, SIGNED_TEST, Offline, _approve, _estimate, _job, _meshy_setup
from test_slicer import NATIVE, PLA, VERSION
from test_studio import AUTH, request, slice_profile_ref

from services.api.adapters import slicers
from services.api.adapters.ai import generation
from services.api.adapters.sources import egress
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.routes.ai import build_external
from services.api.settings import Settings


class MeshyOutput(Offline):
    endpoint = 'https://api.meshy.ai/openapi/v2/text-to-3d'
    task = 'generated-print-fixture'
    url = 'https://assets.meshy.ai/fixture/spacer.glb?Signature=' + SIGNED_TEST

    def __init__(self, model, expires_at):
        self.model, self.expires_at = model, expires_at

    def json(self, method, url, **kwargs):
        if (method, url) == ('POST', self.endpoint):
            assert kwargs['payload']['target_formats'] == ['glb']
            return {'result': self.task}, None
        assert (method, url) == ('GET', f'{self.endpoint}/{self.task}')
        return {'id': self.task, 'status': 'SUCCEEDED', 'consumed_credits': 5,
                'expires_at': self.expires_at * 1000, 'model_urls': {'glb': self.url}}, None

    def download(self, url, path, **kwargs):
        assert url == self.url
        path.write_bytes(self.model)


def _complete_job(app, client, queued):
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row and (row['id'], row['kind']) == (queued['id'], queued['kind'])
    jobs._execute(row)  # Same bounded subprocess and finalization as the background worker.
    finished = request(client, 'GET', '/jobs/' + queued['id'])
    assert finished['state'] == 'completed', finished
    return finished['result']


@pytest.fixture
def reopened_project(tmp_path, monkeypatch):
    # Uniform display colour, not print paint. GLB uses metres and Y-up.
    mesh = trimesh.creation.box(extents=(.02, .02, .02))
    mesh.visual = trimesh.visual.TextureVisuals(material=trimesh.visual.material.PBRMaterial(baseColorFactor=[51, 102, 153, 255]))
    model = mesh.export(file_type='glb')
    model_sha = sha256(model).hexdigest()
    wall = [1_795_800_000]
    expiry = wall[0] + 60
    monkeypatch.setattr(generation, 'now_s', lambda: wall[0])
    denied = Mock(spec=Offline, wraps=Offline())
    monkeypatch.setattr(egress, '_default_transport', denied)

    settings = Settings(tmp_path / 'state', simulator=True)
    app = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    app.state.external_transport = MeshyOutput(model, expiry)
    with TestClient(app, headers={'Origin': settings.origin}) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        _meshy_setup(client)  # Existing fake credential in memory; no live provider or charge.
        approved = _approve(client, _estimate(client))
        assert approved.status_code == 202, approved.text
        generation_id = approved.json()['id']
        worker = build_external(app)
        assert worker.tick()  # Submit fixture-paid text preview.
        wall[0] += 3
        assert worker.tick()  # Poll and collect the GLB.
        retained = _job(client, generation_id)
        assert retained['state'] == 'retained', retained
        asset = next(item for item in retained['artifacts'] if item['role'] == 'model')
        assert asset['sha256'] == model_sha

    # Reopen the same durable state after the fixture URL expired, without its transport or secret.
    wall[0] = expiry + 1
    app = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    app.state.external_transport = denied
    with TestClient(app) as client:
        request(client, 'POST', '/auth/login', json=AUTH)
        assert not build_external(app).tick()
        reopened = _job(client, generation_id)
        assert reopened['state'] == 'retained' and reopened['artifacts'] == retained['artifacts']
        assert client.get(ROOT + '/assets/' + asset['assetId']).raise_for_status().content == model
        queued = request(client, 'POST', f'/generations/{generation_id}/import', expected=202,
                         json={'title': 'Retained synthetic spacer'})
        imported = _complete_job(app, client, queued)
        assert imported['originalAssetId'] == asset['assetId']
        project = request(client, 'GET', '/projects/' + imported['projectId'])
        source = project['source']
        assert (source['provider'], source['generationId'], source['fileSha256']) == ('meshy', generation_id, model_sha)
        obj, = project['scene']['objects']
        assert obj['dimensions'] == pytest.approx([20, 20, 20])
        assert obj['geometryReport']['watertight'] and obj['displayColor']
        yield app, client, project
    assert not denied.mock_calls


def _apply(app, client, project, operation, parameters, *, select_object=True):
    endpoint = f"/projects/{project['id']}/operations"
    selections = []
    if select_object:
        obj, = project['scene']['objects']
        selections = [{'objectId': obj['objectId'], 'geometryRevision': obj['geometryRevision'], 'kind': 'object'}]
    job = request(client, 'POST', endpoint + '/preview', expected=202, json={
        'commandId': operation, 'projectId': project['id'], 'expectedRevision': project['currentRevision'],
        'source': 'user', 'operation': operation, 'selections': selections, 'parameters': parameters,
    })
    result = _complete_job(app, client, job)
    return request(client, 'POST', endpoint + '/apply',
                   json={'previewId': result['previewId'], 'expectedRevision': project['currentRevision']})


def _slice(client, project, profile, *, acknowledge=True, expected=202):
    return request(client, 'POST', f"/projects/{project['id']}/slices", expected=expected,
                   json={'expectedRevision': project['currentRevision'], 'plate': '1', **slice_profile_ref(profile),
                         'options': {'acknowledgeGeometryOnly': acknowledge}})


def _review_dimensions_and_place(app, client, project, profile):
    review = f"/projects/{project['id']}/readiness/dimensions"
    confirmation = {'expectedRevision': project['currentRevision'], 'reviewedDimensions': True}
    assert project['dimensionReviewPending'] is True
    assert _slice(client, project, profile, expected=409)['code'] == 'GENERATED_DIMENSIONS_UNREVIEWED'
    reviewed = request(client, 'POST', review, json=confirmation)
    assert reviewed['dimensionReviewPending'] is False

    # Resize X and put the centered GLB on the actual bed, through the ordinary editor.
    placed = _apply(app, client, reviewed, 'setTransform', {'matrix': [1.2, 0, 0, 128, 0, 1, 0, 128, 0, 0, 1, 10, 0, 0, 0, 1]})
    assert placed['scene']['objects'][0]['dimensions'] == pytest.approx([24, 20, 20])
    assert placed['dimensionReviewPending'] is True
    stale = request(client, 'POST', review, expected=409, json=confirmation | {'expectedRevision': reviewed['currentRevision']})
    assert stale['code'] == 'STALE_PROJECT_REVISION'
    assert _slice(client, placed, profile, expected=409)['code'] == 'GENERATED_DIMENSIONS_UNREVIEWED'
    ready = request(client, 'POST', review, json=confirmation | {'expectedRevision': placed['currentRevision']})
    assert ready['currentRevision'] == placed['currentRevision'] + 1 and ready['dimensionReviewPending'] is False
    return ready


def test_t24_retained_meshy_model_reopens_and_requires_dimension_review(reopened_project, monkeypatch):
    app, client, project = reopened_project
    # Profile lookup precedes the project gates. Advertise only a profile for those checks;
    # no native invocation, fake slicer result, or slice artifact in the portable test.
    profile = {'id': PLA, 'engine': 'bambu', 'variant': 'fixture', 'profileHash': 'b' * 64, 'material': 'PLA'}
    monkeypatch.setattr(slicers, 'profiles', lambda _: [profile])
    reviewed = _review_dimensions_and_place(app, client, project, profile)
    assert _slice(client, reviewed, profile, acknowledge=False, expected=422)['code'] == 'PRESERVATION_REVIEW_REQUIRED'
    assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))


@NATIVE
def test_a05_retained_meshy_model_to_pinned_slice_and_simulated_print(reopened_project):
    app, client, project = reopened_project
    profile = next((p for p in request(client, 'GET', '/profiles') if p['id'] == PLA), None)
    assert profile is not None, 'Opt-in requires the verified local Bambu PLA profile'
    reviewed = _review_dimensions_and_place(app, client, project, profile)
    # Map the fixture's object-level display colour to one logical PLA filament, not face paint or a full-colour print.
    filament = 'fixture-pla'
    palette = _apply(app, client, reviewed, 'upsertFilament',
                     {'filamentId': filament, 'color': '#336699', 'material': 'PLA'}, select_object=False)
    prepared = _apply(app, client, palette, 'reducePalette', {'filamentIds': [filament], 'mapDisplayColors': True})
    assert prepared['scene']['objects'][0]['filamentId'] == filament
    assert _slice(client, prepared, profile, acknowledge=False, expected=422)['code'] == 'PRESERVATION_REVIEW_REQUIRED'
    sliced = _complete_job(app, client, _slice(client, prepared, profile))
    assert (sliced['engine']['id'], sliced['engine']['version']) == ('bambu', VERSION)
    assert sliced['diagnostics']['visibleWindow'] is False
    assert (sliced['projectId'], sliced['revision'], sliced['profile']['id']) == (project['id'], prepared['currentRevision'], PLA)
    logical, = sliced['filaments']
    assert (logical['projectFilamentId'], logical['material'], logical['assignment']) == (filament, 'PLA', 'project')
    assert sliced['summary']['usedFilaments'] == [1]
    bounds = sliced['summary']['boundsMm']
    assert bounds['min'] == pytest.approx([116, 118, 0], abs=.025)
    assert bounds['max'] == pytest.approx([140, 138, 20], abs=.025)
    toolpaths = request(client, 'GET', '/assets/' + sliced['previewAssetId'])
    assert toolpaths['depositionMoveCount'] > 0
    archive = client.get(ROOT + '/assets/' + sliced['assetId']).raise_for_status().content
    assert sha256(archive).hexdigest() == sliced['artifactSha256']

    # The printer transport is the real in-process simulator, driven synchronously; no physical adapter.
    runtime = app.state.printer
    runtime.background = False
    assert runtime.start()
    printer = request(client, 'POST', '/printers', expected=201, json={'adapter': 'simulator', 'name': 'T24 fixture only'})
    assert printer['identity']['modelEvidence'] == 'simulator'
    tray = next(t for t in printer['inventory']['trays'] if t['trayId'] == 'tray-B')
    mapping = [{'projectFilamentId': filament, 'material': 'PLA', 'amsUnitId': tray['amsUnitId'], 'trayId': tray['trayId'],
                'inventoryRevision': printer['inventory']['revision']}]
    intent = request(client, 'POST', '/print-intents', expected=201,
                     json={'printerId': printer['id'], 'sliceArtifactId': sliced['id'], 'mapping': mapping})
    bound = intent['prepared']
    assert (bound['projectId'], bound['projectRevision'], bound['sliceArtifactId']) == (project['id'], sliced['revision'], sliced['id'])
    assert (bound['artifactSha256'], bound['internalPath'], bound['mapping']) == (sliced['artifactSha256'], sliced['internalPath'], mapping)
    path = '/print-intents/' + intent['id']
    preflight = request(client, 'POST', path + '/preflight', json={'plateClear': True, 'materialsChecked': True})
    assert preflight['ready'] and preflight['intentFingerprint'] == intent['fingerprint'], preflight
    assert not runtime.dispatch_once()  # Preparing and reviewing never starts the simulator.
    submitted = request(client, 'POST', path + '/submit', expected=202, headers={'Idempotency-Key': 't24-fixture-start'},
                        json={'explicitStart': True, 'preflightToken': preflight['preflightToken']})
    assert runtime.dispatch_once()
    runtime.observe_once()
    observed = request(client, 'GET', '/attempts/' + submitted['id'])
    assert observed['observedExecution'] == 'PRINTING', observed
    assert observed['uploadReceipt']['sha256'] == sliced['artifactSha256']
