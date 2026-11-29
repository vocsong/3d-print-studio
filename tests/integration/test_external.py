"""Authenticated API and restart checks with local bytes and synthetic provider responses only."""

import json
import struct
import zipfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from io import BytesIO
from unittest.mock import Mock
from urllib.parse import parse_qs, urlsplit

import pytest
from fastapi.testclient import TestClient
from PIL import Image

from services.api.adapters.ai import generation as gen
from services.api.adapters.sources import egress
from services.api.adapters.sources.egress import ExternalFailure
from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import Db, insufficient_disk, utcnow
from services.api.domain import conversation_history
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.routes.ai import build_external, freeze_restored_generations
from services.api.routes.discovery import resolve_bookmark
from services.api.settings import Settings

ROOT = '/api/v1'
PASSWORD = 'integration-fixture-password'
CHAT_TEST_KEY = 'synthetic-conversation-test-key'
MESHY_TEST_KEY = 'synthetic-meshy-test-key'
INDEX_TEST_KEY = 'synthetic-index-test-key'
NATIVE_TEST_KEY = 'synthetic-native-test-key'
SIGNED_TEST = 'synthetic-asset-signature'


class Offline:
    def json(self, *args, **kwargs):
        raise AssertionError('Unexpected provider request')

    def download(self, *args, **kwargs):
        raise AssertionError('Unexpected provider download')


@pytest.fixture
def studio(tmp_path):
    settings = Settings(tmp_path / 'state')
    app = create_app(settings, start_workers=False)
    app.state.external_transport = Offline()
    with TestClient(app, headers={'Origin': settings.origin}) as client:
        assert client.get(ROOT + '/sources').status_code == 401
        setup = client.post(ROOT + '/auth/setup', json={'username': 'fixture', 'password': PASSWORD})
        assert setup.status_code == 201, setup.text
        with app.state.db.read() as conn:
            workspace = conn.execute('SELECT id FROM workspaces').fetchone()[0]
        yield app, client, workspace


def second_client(app):
    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('other', 'Other workspace', utcnow()))
        password_hash = conn.execute('SELECT password_hash FROM owners WHERE username=?', ('fixture',)).fetchone()[0]
        conn.execute('INSERT INTO owners VALUES (?,?,?,?)', ('other', 'other', password_hash, utcnow()))
    return TestClient(app, headers={'Origin': app.state.settings.origin}, cookies={COOKIE: app.state.auth.issue('other')})


@pytest.mark.parametrize(('url', 'provider', 'canonical'), [
    ('https://www.makerworld.com/en/models/123-printer-stand#profileId-456', 'makerworld', 'https://makerworld.com/en/models/123'),
    ('http://printables.com/model/123-printer-stand/files?ref=tracking', 'printables', 'https://www.printables.com/model/123'),
    ('https://thingiverse.com/thing:123/files', 'thingiverse', 'https://www.thingiverse.com/thing:123'),
    ('https://cults3d.com/en/3d-model/tool/printer-stand', 'cults3d', 'https://cults3d.com/en/3d-model/tool/printer-stand'),
    ('https://www.myminifactory.com/object/3d-print-printer-stand-123', 'myminifactory', 'https://www.myminifactory.com/object/3d-print-printer-stand-123'),
    ('https://thangs.com/designer/Fixture/3d-model/Printer%20Stand-123', 'thangs', 'https://thangs.com/designer/Fixture/3d-model/Printer%20Stand-123'),
])
def test_t20_six_assisted_routes(studio, url, provider, canonical):
    _, client, _ = studio
    for route in ('resolve', 'acquire'):
        response = client.post(ROOT + f'/sources/{route}', json={'url': url})
        assert response.status_code == 200, response.text
        payload = response.json()
        assert payload['source']['provider'] == provider
        assert payload['source']['canonicalUrl'] == canonical
        assert payload['action'] == {'type': 'assisted_import', 'openUrl': canonical, 'requiresUpload': True,
                                     'accessRoute': 'assisted_import'}
    assert all(not source['directDownload'] for source in client.get(ROOT + '/sources').json()['sources'])


def test_t22_exact_urls_unsupported_native_and_workspace_bookmarks(studio):
    app, client, workspace = studio
    for url in ('https://www.printables.com.evil.example/model/123', 'https://www.printables.com@evil.example/model/123',
                'https://www.thingiverse.com/download:123', 'https://www.thingiverse.com/thing:123/zip',
                'https://makerworld.com/en/models/123/model.3mf', 'https://cults3d.com/en/search?q=123',
                'https://thangs.com/designer/x%2Fy/3d-model/z-123', 'https://127.0.0.1/model/123'):
        response = client.post(ROOT + '/sources/acquire', json={'url': url})
        assert response.status_code == 422 and response.json()['code'] == 'UNSUPPORTED_MODEL_URL'
    response = client.put(ROOT + '/sources/cults3d/connection', json={'approved': True, 'apiKey': NATIVE_TEST_KEY})
    assert response.status_code == 409 and NATIVE_TEST_KEY not in response.text
    saved = client.post(ROOT + '/bookmarks', json={'url': 'https://www.printables.com/model/321-x?tracking=1',
                        'title': 'A 20% spacer', 'creator': 'Fixture', 'license': 'CC0', 'licenseEvidence': 'Model page checked by owner'}).json()
    repeated = client.post(ROOT + '/bookmarks', json={'url': 'https://printables.com/model/321-y/files', 'title': 'Different'}).json()
    assert repeated == saved
    another_site = client.post(ROOT + '/bookmarks', json={'url': 'https://www.thingiverse.com/thing:321', 'title': 'A 20% spacer'}).json()
    assert another_site['id'] != saved['id']
    assert client.get(ROOT + '/bookmarks', params={'q': '20%'}).json()['bookmarks']
    assert client.get(ROOT + '/bookmarks', params={'q': '%a%'}).json()['bookmarks'] == []
    updated = client.patch(ROOT + f'/bookmarks/{saved["id"]}', json={'license': 'CC-BY-4.0'}).json()
    provenance = resolve_bookmark(app.state.db, workspace, saved['id'])
    assert provenance == {**{k: v for k, v in updated.items() if k != 'id'}, 'bookmarkId': saved['id']}
    other = second_client(app)
    assert other.get(ROOT + '/bookmarks').json()['bookmarks'] == []
    assert other.patch(ROOT + f'/bookmarks/{saved["id"]}', json={'title': 'Not mine'}).status_code == 404
    assert other.post(ROOT + '/imports', data={'sourceId': saved['id']}, files={'file': ('model.stl', b'fixture')}).status_code == 404


def test_t21_partial_search_preserves_local_and_successful_other_source(studio):
    app, client, _ = studio
    client.post(ROOT + '/bookmarks', json={'url': 'https://makerworld.com/en/models/123-name', 'title': 'Desk spacer'}).raise_for_status()
    selectors = {'query': 'spacer', 'sources': ['makerworld', 'myminifactory']}
    offline = client.post(ROOT + '/discovery/search', json=selectors).json()
    assert offline['partial'] and len(offline['results']) == 1
    assert offline['coverage']['sources']['myminifactory']['native']['status'] == 'not_configured'
    client.put(ROOT + '/discovery/brave/connection', json={'approved': True, 'apiKey': INDEX_TEST_KEY}).raise_for_status()
    client.put(ROOT + '/sources/myminifactory/connection', json={'approved': True, 'apiKey': NATIVE_TEST_KEY}).raise_for_status()

    class Sources(Offline):
        def json(self, method, url, **kwargs):
            parsed = urlsplit(url)
            query = parse_qs(parsed.query)
            assert method == 'GET'
            if parsed.hostname == 'www.myminifactory.com':
                assert parsed.path == '/api/v2/search' and query['key'] == [NATIVE_TEST_KEY]
                raise ExternalFailure('PROVIDER_RATE_LIMITED', status=429)
            assert parsed.hostname == 'api.search.brave.com' and parsed.path == '/res/v1/web/search'
            assert kwargs['headers'] == {'X-Subscription-Token': INDEX_TEST_KEY}
            if query['q'] == ['site:makerworld.com spacer']:
                return {'type': 'search', 'web': {'results': [
                    {'url': 'https://makerworld.com/en/models/123-name', 'title': 'Duplicate'},
                    {'url': 'https://sub.example/en/models/600-nope', 'title': 'Unrecognized'},
                    {'url': f'https://makerworld.com/en/models/456-new?secret={SIGNED_TEST}', 'title': 'Second'},
                ]}}, None
            assert query['q'] == ['site:myminifactory.com spacer']
            return {'type': 'search'}, None

    app.state.external_transport = Sources()
    result = client.post(ROOT + '/discovery/search', json=selectors)
    assert result.status_code == 200, result.text
    assert all(value not in result.text for value in (INDEX_TEST_KEY, NATIVE_TEST_KEY, SIGNED_TEST, 'sub.example'))
    payload = result.json()
    assert payload['partial']
    assert [r['sourceId'] for r in payload['results']] == ['123', '456']
    assert payload['results'][0]['discoveredVia'] == 'local'
    assert payload['coverage']['sources']['myminifactory']['native'] == {'status': 'unavailable', 'code': 'PROVIDER_RATE_LIMITED'}
    assert payload['coverage']['sources']['makerworld']['index']['status'] == 'partial'
    assert payload['coverage']['sources']['myminifactory']['index']['status'] == 'searched'
    other = second_client(app)
    result = other.post(ROOT + '/discovery/search', json=selectors).json()
    assert not result['results'] and result['coverage']['sources']['myminifactory']['native']['status'] == 'not_configured'


def _meshy_setup(client, **settings):
    response = client.put(ROOT + '/ai/generation', json={'enabled': True, 'apiKey': MESHY_TEST_KEY, **settings})
    response.raise_for_status()
    assert MESHY_TEST_KEY not in response.text and response.json()['keyConfigured']


def _estimate(client, **data):
    response = client.post(ROOT + '/generations/estimate', json=data or {'kind': 'text', 'prompt': 'Desk spacer', 'model': 'meshy-6-lite'})
    response.raise_for_status()
    return response.json()


def _approve(client, estimate, *, approved=True, count=None, key=None):
    return client.post(ROOT + '/generations', json={'estimateId': estimate['estimateId'], 'approved': approved,
                       'approvedCredits': estimate['estimate']['credits'] if count is None else count},
                       headers={'Idempotency-Key': key} if key else {})


def _job(client, job_id):
    response = client.get(ROOT + '/generations/' + job_id)
    response.raise_for_status()
    return response.json()


def test_t23_commit_first_explicit_approval_caps_and_ambiguous_no_retry(studio, monkeypatch):
    app, client, workspace = studio
    wall = [1_795_800_000]
    monkeypatch.setattr(gen, 'now_s', lambda: wall[0])
    _meshy_setup(client, perRequestCredits=5, dailyCredits=5, monthlyCredits=10)
    estimate = _estimate(client)
    assert estimate['estimate']['credits'] == 5 and estimate['estimate']['pricingVersion']
    assert _approve(client, estimate, approved=False).status_code == 409
    assert _approve(client, estimate, count=4).json()['code'] == 'ESTIMATE_APPROVAL_MISMATCH'
    with ThreadPoolExecutor(max_workers=4) as pool:
        ids = list(pool.map(lambda _: _approve(client, estimate, key='same-approval').json()['id'], range(4)))
    assert len(set(ids)) == 1
    another = _estimate(client)
    assert _approve(client, another, key='same-approval').json()['code'] == 'IDEMPOTENCY_CONFLICT'
    assert _approve(client, another).json()['code'] == 'GENERATION_BUDGET_EXCEEDED'
    posted = []

    class LostReply(Offline):
        def json(self, method, url, **kwargs):
            assert method == 'POST' and url.endswith('/openapi/v2/text-to-3d')
            assert kwargs['payload']['mode'] == 'preview' and kwargs['payload']['target_formats'] == ['glb']
            with app.state.db.read() as conn:
                row = conn.execute('SELECT state,reserved_credits FROM generation_jobs WHERE id=? AND workspace_id=?', (ids[0], workspace)).fetchone()
                assert tuple(row) == ('submitting', 5)
            posted.append(method)
            raise ExternalFailure('PROVIDER_TIMEOUT')

    app.state.external_transport = LostReply()
    assert build_external(app).tick()
    job = _job(client, ids[0])
    assert (job['state'], job['reservedCredits'], job['actualCredits']) == ('submission_unknown', 5, None)
    assert job['nextAction'] == ('Check Generation jobs and the provider’s task history. '
                                 'Resolve any unknown submission before approving another task.')
    wall[0] += 100
    assert not build_external(app).tick()
    duplicate = _approve(client, estimate).json()
    assert duplicate['id'] == ids[0] and duplicate['nextAction'] == job['nextAction']
    assert posted == ['POST']


def test_t23_restore_hook_freezes_intents_in_one_staging_transaction(studio, monkeypatch):
    app, client, _ = studio
    monkeypatch.setattr(gen, 'now_s', lambda: 1_795_800_000)
    _meshy_setup(client)
    pending = [_approve(client, _estimate(client)).json()['id'] for _ in range(2)]
    sender = build_external(app)._claim()['id']
    queued = next(job for job in pending if job != sender)
    unused = _estimate(client)
    with app.state.db.tx() as conn:
        freeze_restored_generations(app.state.db, conn)
    assert _job(client, queued)['errorCode'] == 'RESTORE_UNSENT'
    sending = _job(client, sender)
    assert sending['errorCode'] == 'RESTORE_SUBMISSION_UNKNOWN' and sending['reservedCredits'] == 5
    assert _approve(client, unused).json()['code'] == 'GENERATION_ESTIMATE_STALE'
    assert not build_external(app).tick()


def test_t23_backup_queue_and_in_flight_marker_never_reach_provider(studio, monkeypatch, tmp_path):
    app, client, _ = studio
    wall = [1_795_800_000]
    monkeypatch.setattr(gen, 'now_s', lambda: wall[0])
    _meshy_setup(client)
    first, second, unused = (_estimate(client) for _ in range(3))
    ids = [_approve(client, estimate).json()['id'] for estimate in (first, second)]
    row = build_external(app)._claim()  # simulate an interruption just after the durable send fence
    sending = row['id']
    queued = next(i for i in ids if i != sending)
    archive_dir = tmp_path / 'work'
    archive_dir.mkdir()
    archive = tmp_path / 'restore-fixture.zip'
    backup_snapshot(app.state.db, archive, archive_dir)
    destination = restore_backup(archive, tmp_path / 'restored')
    hold = destination / 'restore-hold'
    assert hold.exists()
    restored = create_app(Settings(destination), secret_store=app.state.secrets, start_workers=False)
    restored.state.external_transport = Offline()
    assert not build_external(restored).tick()
    with TestClient(restored, headers={'Origin': restored.state.settings.origin},
                    cookies={COOKIE: restored.state.auth.issue('fixture')}) as restored_client:
        assert _job(restored_client, queued)['errorCode'] == 'RESTORE_UNSENT'
        assert _job(restored_client, queued)['reservedCredits'] == 0
        assert _job(restored_client, sending)['state'] == 'submission_unknown'
        assert _job(restored_client, sending)['reservedCredits'] == 5
        assert _approve(restored_client, unused).json()['code'] == 'GENERATION_RESTORE_HOLD'
        with restored.state.db.tx() as conn:
            freeze_restored_generations(restored.state.db, conn)  # idempotent staging hook
        gen.release_restored_generation(restored.state.db)
        assert hold.is_file()  # Printer recovery remains independent.
        assert not gen.restore_hold(restored.state.db)
        assert restored_client.get('/api/v1/ai/generation').json()['keyConfigured'] is False
        assert _approve(restored_client, unused).json()['code'] == 'GENERATION_ESTIMATE_STALE'
        assert not build_external(restored).tick()
    assert _job(client, queued)['state'] == 'queued'  # restore never mutates the original install


def _png():
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 32, 32, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress((b'\0' + b'\x33\x66\x99' * 32) * 32)) + chunk(b'IEND', b''))


def _watertight_glb(*, with_other=False):
    from services.workers.geometry._core import pack_glb

    vertices = struct.pack('<12f', 0, 0, 0, .02, 0, 0, 0, .02, 0, 0, 0, .02)
    indices = struct.pack('<12H', 0, 2, 1, 0, 1, 3, 1, 2, 3, 2, 0, 3)
    raw = vertices + indices
    doc = {'asset': {'version': '2.0'}, 'scene': 0, 'scenes': [{'nodes': [0]}], 'nodes': [{'mesh': 0}],
           'meshes': [{'primitives': [{'attributes': {'POSITION': 0}, 'indices': 1}]}], 'buffers': [{'byteLength': len(raw)}],
           'bufferViews': [{'buffer': 0, 'byteLength': len(vertices)}, {'buffer': 0, 'byteOffset': len(vertices), 'byteLength': len(indices)}],
           'accessors': [{'bufferView': 0, 'componentType': 5126, 'count': 4, 'type': 'VEC3'},
                         {'bufferView': 1, 'componentType': 5123, 'count': 12, 'type': 'SCALAR'}]}
    if with_other:
        doc['nodes'][0]['name'] = 'Private selected label'
        doc['nodes'].append({'mesh': 0, 'name': 'Private unrelated label', 'translation': [.06, 0, 0]})
        doc['scenes'][0]['nodes'].append(1)
    return pack_glb(doc, raw)


def _embedded_base_color_png(glb):
    from services.workers.geometry._gltf import glb_container

    doc, blob = glb_container(glb)
    primitive, = doc['meshes'][0]['primitives']
    base_color = doc['materials'][primitive['material']]['pbrMetallicRoughness']['baseColorTexture']
    attributes = primitive['attributes']
    uv = doc['accessors'][attributes[f'TEXCOORD_{base_color.get("texCoord", 0)}']]
    assert uv['type'] == 'VEC2' and uv['count'] == doc['accessors'][attributes['POSITION']]['count']
    image = doc['images'][doc['textures'][base_color['index']]['source']]
    buffer, = doc['buffers']
    assert image['mimeType'] == 'image/png' and 'uri' not in image and 'uri' not in buffer
    view = doc['bufferViews'][image['bufferView']]
    start = view.get('byteOffset', 0)
    end = start + view['byteLength']
    assert view['buffer'] == 0 and 0 <= start < end <= buffer['byteLength'] <= len(blob)
    return blob[start:end]


def test_t24_known_task_resumes_retains_image_model_preview_texture_and_shared_import(studio, monkeypatch, tmp_path):
    from test_geometry_formats import textured_glb

    app, client, _ = studio
    wall = [1_795_800_000]
    expiry = wall[0] + 90
    remote_id = 'provider-task-fixture'
    monkeypatch.setattr(gen, 'now_s', lambda: wall[0])
    denied = Mock(spec=Offline, wraps=Offline())
    monkeypatch.setattr(egress, '_default_transport', denied)
    app.state.external_transport = denied
    app.state.secrets = MemorySecrets()  # The synthetic key stays in memory on every platform.
    _meshy_setup(client)
    upload = client.post(ROOT + '/ai/generation/image', files={'file': ('input.png', _png(), 'image/png')})
    assert upload.status_code == 201, upload.text
    data = {'kind': 'image', 'model': 'meshy-6-lite', 'texture': True, 'imageAssetId': upload.json()['assetId']}
    other = second_client(app)
    _meshy_setup(other)
    assert other.post(ROOT + '/generations/estimate', json=data).status_code == 404
    estimate = _estimate(client, **data)
    assert estimate['estimate']['credits'] == 15 and estimate['transfer']['data'] == 'selected_image_bytes'
    job_id = _approve(client, estimate).json()['id']
    assert other.get(ROOT + '/generations/' + job_id).status_code == 404
    assert client.post(ROOT + f'/generations/{job_id}/import', json={}).status_code == 409
    glb = textured_glb()
    texture_png = _embedded_base_color_png(glb)
    outputs = {'model': ('model.glb', glb), 'thumbnail': ('preview.png', _png()),
               'texture_0_base_color': ('base.png', texture_png)}
    downloads = dict(outputs.values())
    hits = []

    class Assets(Offline):
        def json(self, method, url, **kwargs):
            hits.append(method)
            assert kwargs['headers'] == {'Authorization': f'Bearer {MESHY_TEST_KEY}'}
            if method == 'POST':
                assert hits == ['POST'] and url.endswith('/openapi/v1/image-to-3d')
                payload = kwargs['payload']
                assert payload['image_url'].startswith('data:image/png;base64,') and payload['should_texture'] is True
                return {'result': remote_id}, None
            assert url.endswith(f'/openapi/v1/image-to-3d/{remote_id}')
            base = 'https://assets.meshy.ai/fixture/'
            suffix = '?Signature=' + SIGNED_TEST
            return {'id': remote_id, 'status': 'SUCCEEDED', 'progress': 100, 'consumed_credits': 15,
                    'finished_at': wall[0] * 1000, 'expires_at': expiry * 1000,
                    'model_urls': {'glb': base + 'model.glb' + suffix}, 'thumbnail_url': base + 'preview.png' + suffix,
                    'texture_urls': [{'base_color': base + 'base.png' + suffix}]}, None

        def download(self, url, path, *, hosts, **_):
            assert hosts == {'assets.meshy.ai'} and wall[0] < expiry
            hit = urlsplit(url).path.rsplit('/', 1)[-1]
            hits.append(hit)
            path.write_bytes(downloads[hit])

    app.state.external_transport = Assets()
    assert build_external(app).tick()  # persist remote ID before polling
    assert _job(client, job_id)['remoteTaskId'] == remote_id

    def full_volume(*_args, **_kwargs):
        raise insufficient_disk()

    wall[0] += 3
    with monkeypatch.context() as patch:
        # The paid task and download are synthetic. Only the local publication fails here.
        patch.setattr(app.state.assets, 'put', full_volume)
        assert build_external(app).tick()
    blocked = _job(client, job_id)
    assert (blocked['state'], blocked['remoteTaskId'], blocked['errorCode']) == ('collecting', remote_id, 'INSUFFICIENT_DISK')
    assert blocked['artifacts'] == [] and hits == ['POST', 'GET', 'model.glb']
    assert blocked['nextAction'] == ('Free space on Studio’s state volume and monitor this job while Studio collects the existing '
                                     'task’s files. Do not approve another task to recover them.')
    assert not build_external(app).tick()  # Respect the existing collection backoff.
    wall[0] += 10
    for _ in range(3):
        wall[0] += 3
        assert build_external(app).tick()  # fresh worker each time, Redis/browser not required
    retained = _job(client, job_id)
    assert retained['state'] == 'retained' and retained['actualCredits'] == 15 and retained['reservedCredits'] == 0
    assert hits == ['POST', 'GET', 'model.glb', 'GET', 'model.glb', 'GET', 'preview.png', 'GET', 'base.png']
    assert retained['errorCode'] is None and 'nextAction' not in retained
    artifacts = {asset['role']: asset for asset in retained['artifacts']}
    assert artifacts.keys() == outputs.keys()
    assert retained['geometryValidationRequired'] and retained['dimensionReviewRequired']
    assert SIGNED_TEST not in json.dumps(retained)
    app.state.external_transport = denied
    assets_url = ROOT + '/assets/'

    def assert_retained_artifacts(c):
        job = _job(c, job_id)
        assert job['state'] == 'retained' and job['artifacts'] == retained['artifacts']
        for role, asset in artifacts.items():
            expected = outputs[role][1]
            assert asset['sha256'] == sha256(expected).hexdigest(), role
            assert c.get(assets_url + asset['assetId']).raise_for_status().content == expected, role

    assert wall[0] < expiry
    assert_retained_artifacts(client)
    wall[0] = expiry + 1
    assert_retained_artifacts(client)
    asset_id = artifacts['model']['assetId']
    assert other.get(assets_url + asset_id).status_code == 404
    queued = client.post(ROOT + f'/generations/{job_id}/import', json={'title': 'Retained model'})
    assert queued.status_code == 202, queued.text
    shared = app.state.studio.jobs._claim()
    assert shared and shared['id'] == queued.json()['id'] and shared['kind'] == 'import'
    app.state.studio.jobs._execute(shared)
    local_job = client.get(ROOT + f'/jobs/{shared["id"]}').json()
    assert local_job['state'] == 'completed', local_job
    result = local_job['result']
    assert result['originalAssetId'] == asset_id
    project = client.get(ROOT + '/projects/' + result['projectId']).raise_for_status().json()
    source = project['source']
    assert (source['provider'], source['generationId'], source['sourceId']) == ('meshy', job_id, remote_id)
    assert (source['model'], source['accessRoute'], source['fileSha256']) == (
        data['model'], 'cloud_generation', artifacts['model']['sha256'])
    assert SIGNED_TEST not in json.dumps(source)
    assert source['requiresDimensionReview'] is True and project['dimensionReviewPending'] is True

    queued_export = client.post(ROOT + '/exports', json={'projectId': project['id'], 'format': 'project'})
    assert queued_export.status_code == 202
    export_row = app.state.studio.jobs._claim()
    assert export_row['id'] == queued_export.json()['id'] and export_row['kind'] == 'export'
    app.state.studio.jobs._execute(export_row)
    saved_export = client.get(ROOT + '/jobs/' + export_row['id']).raise_for_status().json()
    assert saved_export['state'] == 'completed'
    bundle = client.get(assets_url + saved_export['result']['assetId']).raise_for_status().content
    with zipfile.ZipFile(BytesIO(bundle)) as archive:
        raw_manifest = archive.read('manifest.json')
        manifest = json.loads(raw_manifest)
        assert remote_id.encode() not in raw_manifest and SIGNED_TEST.encode() not in raw_manifest
        assert manifest['project']['source'] == {key: value for key, value in source.items() if key != 'sourceId'}
        registration, = (row for row in manifest['assets'] if row['id'] == asset_id)
        assert registration['provenance']['generationId'] == job_id and registration['provenance']['role'] == 'model'
        assert archive.read(registration['path']) == glb

    scene = project['scene']
    obj, = scene['objects']
    assert scene['originalAssetIds'] == [asset_id]
    assert obj['dimensions'] == pytest.approx([25.4, 50.8, 76.2])
    assert obj['geometryReport']['watertight']
    assert scene['filaments'] == [] and obj.get('filamentId') is None
    paint = obj.get('annotations') or {}
    assert not any(paint.get(layer) for layer in ('faceFilaments', 'support', 'seam', 'vendor'))

    preview_id = obj['previewAssetId']
    assert obj['textureAssetId'] == preview_id
    assert preview_id not in {asset['assetId'] for asset in artifacts.values()}
    preview = client.get(assets_url + preview_id).raise_for_status().content
    assert b'ORIGINAL_IMAGE_METADATA' not in preview
    preview_png = _embedded_base_color_png(preview)
    with (Image.open(BytesIO(texture_png), formats=['PNG']) as original_image,
          Image.open(BytesIO(preview_png), formats=['PNG']) as preview_image):
        assert original_image.info['Description'] == 'ORIGINAL_IMAGE_METADATA'
        assert preview_image.size == original_image.size
        assert preview_image.convert('RGBA').tobytes() == original_image.convert('RGBA').tobytes()
        assert 'Description' not in preview_image.info

    assert_retained_artifacts(client)  # Import must not rewrite the original downloads.

    # T25: Restore to a different state root without old sessions or provider access.
    scratch = tmp_path / 'texture-backup-work'
    scratch.mkdir()
    archive = tmp_path / 'texture-backup.zip'
    backup_snapshot(app.state.db, archive, scratch)
    destination = restore_backup(archive, tmp_path / 'restored-texture-state')
    settings = Settings(destination)
    restored = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    restored.state.external_transport = denied
    with TestClient(restored, headers={'Origin': settings.origin}) as reopened:
        reopened.cookies.update(client.cookies)
        assert reopened.get(ROOT + '/generations/' + job_id).status_code == 401
        reopened.post(ROOT + '/auth/login', json={'username': 'fixture', 'password': PASSWORD}).raise_for_status()
        assert reopened.get(ROOT + '/ai/generation').raise_for_status().json()['restoreHold'] is True
        assert not build_external(restored).tick()
        assert_retained_artifacts(reopened)
        project_path = ROOT + '/projects/' + result['projectId']
        assert reopened.get(project_path).raise_for_status().json() == project
        assert reopened.get(assets_url + preview_id).raise_for_status().content == preview
    assert (destination / 'restore-hold').is_file()
    assert not denied.mock_calls


def test_t28_connection_errors_omit_keys_and_database_backup_only_has_refs(studio, tmp_path, caplog):
    app, client, _ = studio
    response = client.put(ROOT + '/ai/conversation', json={'enabled': True, 'model': 'private-test-model',
                          'baseUrl': 'https://example.com/v1', 'apiKey': CHAT_TEST_KEY})
    assert response.status_code == 200 and CHAT_TEST_KEY not in response.text
    invalid = client.put(ROOT + '/ai/conversation', json={'enabled': 'not-a-bool', 'apiKey': CHAT_TEST_KEY})
    assert invalid.status_code == 422 and CHAT_TEST_KEY not in invalid.text
    reused = client.put(ROOT + '/ai/conversation', json={'enabled': True, 'baseUrl': 'https://example.net/v1'})
    assert reused.status_code == 400 and reused.json()['code'] == 'PROVIDER_KEY_REQUIRED'
    private = client.put(ROOT + '/ai/conversation', json={'enabled': True, 'baseUrl': 'https://127.0.0.1/v1', 'apiKey': CHAT_TEST_KEY})
    assert private.status_code == 422 and CHAT_TEST_KEY not in private.text

    class Denied(Offline):
        def json(self, method, url, **kwargs):
            assert method == 'GET' and url == 'https://example.com/v1/models'
            assert kwargs['headers']['Authorization'] == 'Bearer ' + CHAT_TEST_KEY
            raise ExternalFailure('PROVIDER_AUTH_FAILED', status=401)

    app.state.external_transport = Denied()
    tested = client.post(ROOT + '/ai/conversation/test')
    assert tested.status_code == 502 and tested.json()['code'] == 'PROVIDER_AUTH_FAILED'
    assert CHAT_TEST_KEY not in tested.text + caplog.text
    work = tmp_path / 'archive-work'
    work.mkdir()
    path = tmp_path / 'snapshot.zip'
    backup_snapshot(app.state.db, path, work)
    with zipfile.ZipFile(path) as archive:
        assert all(CHAT_TEST_KEY.encode() not in archive.read(name) for name in archive.namelist())
    with app.state.db.read() as conn:
        row = conn.execute('SELECT secret_ref FROM external_connections WHERE provider=?', ('conversation',)).fetchone()
    assert row['secret_ref'].startswith('external-conversation-') and row['secret_ref'] not in response.text
    assert app.state.secrets.get(row['secret_ref']) == CHAT_TEST_KEY


def test_ai_proposal_accepts_only_selected_context_and_uses_shared_preview_apply(studio, tmp_path):
    app, client, _ = studio
    queued = client.post(ROOT + '/imports', data={'title': 'Private project name'},
                         files={'file': ('fixture.glb', _watertight_glb(with_other=True))})
    assert queued.status_code == 202, queued.text
    jobs = app.state.studio.jobs
    jobs._execute(jobs._claim())
    imported = client.get(ROOT + '/jobs/' + queued.json()['id']).json()
    assert imported['state'] == 'completed', imported
    project_url = ROOT + '/projects/' + imported['result']['projectId']
    original = client.get(project_url).json()
    selection = original['scene']['objects'][0]
    settings = client.put(ROOT + '/ai/conversation', json={'enabled': True, 'model': 'fixture-chat',
                          'apiKey': CHAT_TEST_KEY}).raise_for_status().json()
    body = {'expectedRevision': original['currentRevision'], 'connectionVersion': settings['connectionVersion'],
            'dataSharingApproved': True, 'prompt': 'Move the selected object 10 mm right',
            'selections': [{'objectId': selection['objectId'], 'geometryRevision': selection['geometryRevision'], 'kind': 'object'}]}
    proposal = {'operation': 'move', 'parameters': {'offset': [10, 0, 0]}, 'selectionIndices': [0]}
    reply = [proposal]
    observed = []

    class Chat(Offline):
        def json(self, method, url, **kwargs):
            assert kwargs['headers']['Authorization'] == 'Bearer ' + CHAT_TEST_KEY
            if method == 'GET':
                assert url == 'https://api.openai.com/v1/models'
                return {'data': [{'id': 'fixture-chat'}]}, None
            assert method == 'POST' and url == 'https://api.openai.com/v1/chat/completions'
            data = kwargs['payload']
            assert data['response_format'] == {'type': 'json_object'} and 'tools' not in data
            wire = json.dumps(data)
            for private in ('Private selected label', 'Private unrelated label', 'Private project name',
                            CHAT_TEST_KEY, selection['meshAssetId'], selection['geometryRevision']):
                assert private not in wire
            context = json.loads(data['messages'][1]['content'])
            assert context['selected'] == [{'index': 0, 'kind': 'mesh', 'dimensionsMm': selection['dimensions']}]
            assert 'move' in {op['operation'] for op in context['allowedOperations']}
            assert 'paintFaces' not in {op['operation'] for op in context['allowedOperations']}
            observed.append(method)
            return {'choices': [{'finish_reason': 'stop', 'message': {'role': 'assistant', 'content': json.dumps(reply[0])}}]}, None

    app.state.external_transport = Chat()
    assert client.post(ROOT + '/ai/conversation/test').json() == {'connected': True, 'model': 'fixture-chat', 'check': 'model_list'}
    route = project_url + '/ai/proposals'
    assert client.post(route, json={**body, 'dataSharingApproved': False}).status_code == 409
    assert client.post(route, json={**body, 'expectedRevision': original['currentRevision'] + 1}).status_code == 409
    assert len(observed) == 0
    for invalid, code in [({**proposal, 'operation': 'startPrint'}, 'AI_OPERATION_NOT_ALLOWED'),
                          ({**proposal, 'parameters': {'offset': [1e20, 0, 0]}}, 'AI_PARAMETERS_INVALID'),
                          ({**proposal, 'parameters': {'offset': [10, 0, 0], 'arbitrary': True}}, 'AI_PARAMETERS_INVALID'),
                          ({**proposal, 'selectionIndices': [1]}, 'AI_SELECTION_UNSUPPORTED'),
                          ({**proposal, 'expectedRevision': 12}, 'AI_PROPOSAL_INVALID'),
                          ({**proposal, 'parameters': {'offset': [1, 0, 0], 'echo': CHAT_TEST_KEY}}, 'AI_PROPOSAL_INVALID')]:
        reply[0] = invalid
        response = client.post(route, json=body)
        assert response.status_code == 422 and response.json()['code'] == code, response.text
        assert CHAT_TEST_KEY not in response.text
    reply[0] = proposal
    result = client.post(route, json=body)
    assert result.status_code == 200, result.text
    command = result.json()['command']
    assert command['source'] == 'ai' and command['expectedRevision'] == 1 and command['projectId'] == original['id']
    assert command['selections'][0]['geometryRevision'] == selection['geometryRevision']
    assert client.get(project_url).json()['currentRevision'] == 1  # proposal itself changes no scene
    pending = client.post(project_url + '/operations/preview', json=command)
    assert pending.status_code == 202, pending.text
    jobs._execute(jobs._claim())
    ready = client.get(ROOT + '/jobs/' + pending.json()['id']).json()
    assert ready['state'] == 'completed', ready
    applied = client.post(project_url + '/operations/apply', json={'previewId': pending.json()['id'], 'expectedRevision': 1})
    assert applied.status_code == 200 and applied.json()['currentRevision'] == 2, applied.text
    assert client.get(project_url + '/history').json()[0]['operation']['source'] == 'ai'
    stale = client.post(route, json=body)
    assert stale.status_code == 409 and stale.json()['code'] == 'STALE_PROJECT_REVISION'

    transfers = ROOT + '/ai/conversation/transfers'
    records = client.get(transfers).raise_for_status().json()
    assert len(records) == len(observed) == 7
    for record in records:
        assert record['outcome'] == 'provider_replied' and record['selectedObjectCount'] == 1
        assert record['revision'] == 1 and record['projectId'] == original['id']
        assert body['prompt'] not in json.dumps(record) and CHAT_TEST_KEY not in json.dumps(record)
    history = client.get(project_url + '/history').raise_for_status().json()
    wrong_origin = client.delete(transfers, headers={'Origin': 'https://other.invalid'})
    assert wrong_origin.status_code == 403 and client.get(transfers).json() == records
    assert client.delete(transfers).status_code == 204 and client.get(transfers).json() == []
    assert client.get(project_url + '/history').json() == history
    work = tmp_path / 'ai-backup-work'
    work.mkdir()
    archive = tmp_path / 'ai-backup.zip'
    backup_snapshot(app.state.db, archive, work)
    with zipfile.ZipFile(archive) as bundle:
        data = bundle.read('studio.sqlite3')
        assert body['prompt'].encode() not in data and CHAT_TEST_KEY.encode() not in data
    restored = Db(restore_backup(archive, tmp_path / 'ai-restored'))
    with restored.read() as conn:
        assert conn.execute('SELECT COUNT(*) FROM conversation_transfers').fetchone()[0] == 0
        latest = conn.execute('SELECT operation FROM revisions WHERE project_id=? AND number=2', (original['id'],)).fetchone()
        assert json.loads(latest['operation'])['source'] == 'ai'


def test_ai_consent_is_bound_to_recipient_and_metadata_stays_workspace_local(studio, monkeypatch, caplog):
    app, client, workspace = studio
    settings, transfers = ROOT + '/ai/conversation', ROOT + '/ai/conversation/transfers'
    project = client.post(ROOT + '/projects', json={'title': 'Synthetic blank project'}).raise_for_status().json()
    route = ROOT + f'/projects/{project["id"]}/ai/proposals'
    first = client.put(settings, json={'enabled': True, 'baseUrl': 'https://first.invalid/v1',
                       'model': 'first-model', 'apiKey': CHAT_TEST_KEY}).raise_for_status().json()
    assert client.get(settings).json() == first
    next_key = 'synthetic-second-key'
    latest = client.put(settings, json={'enabled': True, 'baseUrl': 'https://second.invalid/api',
                        'model': 'second-model', 'apiKey': next_key}).raise_for_status().json()
    assert latest['connectionVersion'] != first['connectionVersion']
    request = {'prompt': 'SYNTHETIC_PROMPT_NOT_STORED', 'expectedRevision': 1, 'dataSharingApproved': True}
    calls = []
    monkeypatch.setattr(conversation_history, 'MAX_RECEIPTS', 2)

    class Transport(Offline):
        def json(self, method, url, **kwargs):
            assert method == 'POST' and url == 'https://second.invalid/api/chat/completions'
            assert kwargs['headers']['Authorization'] == 'Bearer ' + next_key
            assert kwargs['payload']['model'] == 'second-model'
            # The record is committed before dispatch, including if the process stops during the request.
            current = conversation_history.list_transfers(app.state.db, workspace)[0]
            assert current['outcome'] == 'delivery_unconfirmed'
            calls.append(current['id'])
            if len(calls) == 1:
                return {'choices': [], 'unused': 'SYNTHETIC_REPLY_NOT_STORED'}, None
            if len(calls) == 3:
                conversation_history.clear_transfers(app.state.db, workspace)
                return {'choices': []}, None  # don't recreate records if cleared while waiting for a reply
            raise ExternalFailure('PROVIDER_TIMEOUT')

    app.state.external_transport = Transport()
    assert client.post(route, json=request).status_code == 422  # old clients may not silently send
    response = client.post(route, json={**request, 'connectionVersion': first['connectionVersion']})
    assert response.status_code == 409 and response.json()['code'] == 'AI_CONNECTION_CHANGED'
    assert calls == [] and client.get(transfers).json() == []
    approved = {**request, 'connectionVersion': latest['connectionVersion']}
    assert client.post(route, json=approved).json()['code'] == 'AI_PROPOSAL_INVALID'
    reply = client.get(transfers).raise_for_status().json()[0]
    assert reply == {'id': calls[0], 'projectId': project['id'], 'revision': 1, 'providerHost': 'second.invalid',
                     'model': 'second-model', 'selectedObjectCount': 0, 'outcome': 'provider_replied',
                     'attemptedAt': reply['attemptedAt'], 'purpose': 'edit_proposal',
                     'dataCategories': ['prompt', 'revision_number', 'selected_geometry_summary', 'operation_schemas']}
    assert client.post(route, json=approved).json()['code'] == 'PROVIDER_TIMEOUT'
    records = client.get(transfers).raise_for_status()
    assert [row['outcome'] for row in records.json()] == ['delivery_unconfirmed', 'provider_replied']
    for private in ('SYNTHETIC_PROMPT_NOT_STORED', 'SYNTHETIC_REPLY_NOT_STORED', CHAT_TEST_KEY, next_key, '/api'):
        assert private not in records.text and private not in caplog.text
    other = second_client(app)
    assert other.get(transfers).raise_for_status().json() == []
    assert other.delete(transfers).status_code == 204 and client.get(transfers).json() == records.json()
    assert client.post(route, json=approved).json()['code'] == 'AI_PROPOSAL_INVALID'
    assert client.get(transfers).json() == []
    assert len(calls) == 3
    for _ in range(3):
        assert client.post(route, json=approved).json()['code'] == 'PROVIDER_TIMEOUT'
    newest = client.get(transfers).raise_for_status().json()
    assert [row['id'] for row in newest] == calls[-1:-3:-1]
    with app.state.db.tx() as conn:
        assert conn.execute('SELECT COUNT(*) FROM conversation_transfers').fetchone()[0] == 2
        conn.execute("""CREATE TRIGGER fixture_receipt_failure BEFORE INSERT ON conversation_transfers
                        BEGIN SELECT RAISE(ABORT,'synthetic insert failure'); END""")
    refused = client.post(route, json=approved)
    assert refused.status_code == 503 and refused.json()['code'] == 'AI_TRANSFER_RECORD_UNAVAILABLE'
    assert len(calls) == 6 and client.get(transfers).json() == newest
