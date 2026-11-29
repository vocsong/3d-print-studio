"""Discovery snapshots at the ASGI send boundary, with no network provider calls."""

import asyncio
import json
from collections import Counter
from contextlib import closing
from threading import Event
from types import SimpleNamespace
from urllib.parse import parse_qs, urlsplit

import pytest
from fastapi.testclient import TestClient

from services.api.adapters.sources.egress import ExternalFailure
from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.routes import discovery
from services.api.settings import Settings

ROOT = '/api/v1'
SEARCH = ROOT + '/discovery/search'
STREAM = SEARCH + '/stream'
KEY = 'fixture-search-key'
PAYLOAD = {'query': 'spacer', 'sources': ['myminifactory', 'makerworld', 'makerworld']}


@pytest.fixture
def studio(tmp_path):
    settings = Settings(tmp_path / 'state')
    app = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    unexpected = []

    def offline(*args, **kwargs):
        unexpected.append('provider call')
        raise AssertionError('No external requests in this test')

    app.state.external_transport = SimpleNamespace(json=offline, download=offline)
    with TestClient(app, headers={'Origin': settings.origin}) as client:
        client.post(ROOT + '/auth/setup', json={'username': 'fixture', 'password': 'synthetic-fixture-password'}).raise_for_status()
        saved = client.post(ROOT + '/bookmarks', json={'url': 'https://makerworld.com/en/models/123-spacer',
                            'title': 'Local spacer'}).raise_for_status().json()
        yield app, client, saved['id']
    assert not unexpected


async def stream_frames(app, client, on_frame):
    """TestClient buffers the response; use ASGI sends to gate provider completions."""
    body = json.dumps(PAYLOAD).encode()
    inbox = asyncio.Queue()
    inbox.put_nowait({'type': 'http.request', 'body': body, 'more_body': False})
    scope = {'type': 'http', 'asgi': {'version': '3.0', 'spec_version': '2.3'}, 'scheme': 'http',
             'http_version': '1.1', 'method': 'POST', 'path': STREAM, 'query_string': b'',
             'client': ('127.0.0.1', 12345), 'server': ('testserver', 80),
             'headers': [(b'host', b'testserver'), (b'origin', client.headers['origin'].encode()),
                         (b'content-type', b'application/json'), (b'content-length', str(len(body)).encode()),
                         (b'cookie', f'{COOKIE}={client.cookies[COOKIE]}'.encode())]}
    frames = []

    async def send(message):
        if message['type'] == 'http.response.start':
            assert message['status'] == 200
            headers = dict(message['headers'])
            assert headers[b'content-type'] == b'application/x-ndjson'
            assert headers[b'cache-control'] == b'no-store'
        elif chunk := message.get('body'):
            assert chunk.endswith(b'\n')
            frames.append(json.loads(chunk))
            if await on_frame(frames):
                inbox.put_nowait({'type': 'http.disconnect'})

    await asyncio.wait_for(app(scope, inbox.get, send), timeout=10)
    return frames


def test_offline_stream_requires_session_and_exact_origin_and_preserves_json(studio):
    app, client, bookmark = studio
    # A second HTTP client uses the same running service, not a second lifespan.
    with closing(TestClient(app)) as other:
        denied = other.post(STREAM, json=PAYLOAD, headers={'Origin': client.headers['origin']})
        assert (denied.status_code, denied.json()['code']) == (401, 'SIGNIN_REQUIRED')
        other.cookies.update(client.cookies)
        for headers in ({}, {'Origin': client.headers['origin'] + '/'}):
            denied = other.post(STREAM, json=PAYLOAD, headers=headers)
            assert (denied.status_code, denied.json()['code']) == (403, 'ORIGIN_NOT_ALLOWED')
    response = client.post(STREAM, json=PAYLOAD).raise_for_status()
    first, final = [json.loads(line) for line in response.iter_lines()]
    assert first.pop('type') == 'snapshot' and final.pop('type') == 'final'
    assert first == final == client.post(SEARCH, json=PAYLOAD).raise_for_status().json()
    assert final['partial'] is True
    assert final['results'][0]['bookmarkId'] == bookmark
    assert final['coverage']['sources']['myminifactory']['native'] == {'status': 'not_configured'}
    assert final['coverage']['sources']['makerworld']['native'] == {'status': 'not_supported'}
    assert all(s['index'] == {'status': 'not_configured'} for s in final['coverage']['sources'].values())


def test_local_then_independent_completions_and_final_partial(studio):
    app, client, bookmark = studio
    client.put(ROOT + '/discovery/brave/connection', json={'approved': True, 'apiKey': KEY}).raise_for_status()
    client.put(ROOT + '/sources/myminifactory/connection', json={'approved': True, 'apiKey': KEY}).raise_for_status()
    order = ['site:makerworld.com spacer', 'native', 'site:myminifactory.com spacer']
    gates = {task: Event() for task in order}
    calls = []

    def provider(method, url, *, hosts, timeout, headers=None):
        parsed = urlsplit(url)
        params = parse_qs(parsed.query)
        assert method == 'GET' and hosts == {parsed.hostname} and timeout == 5
        if parsed.hostname == 'www.myminifactory.com':
            assert parsed.path == '/api/v2/search' and params['key'] == [KEY]
            task = 'native'
        else:
            assert parsed.hostname == 'api.search.brave.com' and parsed.path == '/res/v1/web/search'
            assert headers == {'X-Subscription-Token': KEY}
            task = params['q'][0]
        calls.append(task)
        assert gates[task].wait(10), 'The stream did not publish the earlier snapshot'
        if task == 'native':
            raise ExternalFailure(f'untrusted diagnostic with {KEY}', status=503)
        urls = (['https://makerworld.com/en/models/123-duplicate', 'https://makerworld.com/en/models/456-index']
                if task == order[0] else ['https://www.myminifactory.com/object/3d-print-fixture-789'])
        return {'type': 'search', 'web': {'results': [{'url': link, 'title': 'Indexed spacer'} for link in urls]}}, None

    app.state.external_transport.json = provider

    async def receive(frames):
        if len(frames) <= len(order):
            gates[order[len(frames) - 1]].set()

    try:
        frames = asyncio.run(stream_frames(app, client, receive))
    finally:
        for gate in gates.values():
            gate.set()
    first, quick, failed, later, final = frames
    assert [frame['type'] for frame in frames] == ['snapshot'] * 4 + ['final']
    assert [r['sourceId'] for r in first['results']] == ['123']
    assert first['results'][0]['bookmarkId'] == bookmark
    assert first['coverage']['sources']['makerworld']['index'] == {'status': 'pending'}
    assert [r['sourceId'] for r in quick['results']] == ['123', '456']
    assert quick['coverage']['sources']['myminifactory']['native'] == {'status': 'pending'}
    assert failed['coverage']['sources']['myminifactory']['native'] == {'status': 'unavailable', 'code': 'PROVIDER_UNAVAILABLE'}
    assert failed['coverage']['sources']['myminifactory']['index'] == {'status': 'pending'}
    assert [r['sourceId'] for r in later['results']] == ['123', '789', '456']
    assert final['coverage']['sources']['myminifactory']['index']['status'] == 'searched'
    assert final['partial'] is True and KEY not in json.dumps(frames)
    assert Counter(calls) == Counter(order)
    assert final.pop('type') == 'final'
    assert final == client.post(SEARCH, json=PAYLOAD).raise_for_status().json()
    assert Counter(calls) == Counter(order * 2)


@pytest.mark.parametrize('disconnect', [False, True], ids=['deadline', 'disconnect'])
def test_stream_does_not_wait_for_blocked_provider(studio, monkeypatch, disconnect):
    app, client, _ = studio
    client.put(ROOT + '/sources/myminifactory/connection', json={'approved': True, 'apiKey': KEY}).raise_for_status()
    entered, release = Event(), Event()

    def blocked(*args, **kwargs):
        entered.set()
        assert release.wait(10)
        return {'items': []}, None

    app.state.external_transport.json = blocked
    if not disconnect:
        monkeypatch.setattr(discovery, '_SEARCH_WAIT_SECONDS', 0.1)

    async def receive(frames):
        if disconnect and len(frames) == 1:
            assert await asyncio.to_thread(entered.wait, 3)
            return True

    try:
        frames = asyncio.run(stream_frames(app, client, receive))
    finally:
        release.set()
    assert frames[0]['results'][0]['discoveredVia'] == 'local'
    if disconnect:
        assert [frame['type'] for frame in frames] == ['snapshot']
    else:
        assert [frame['type'] for frame in frames] == ['snapshot', 'final']
        assert frames[-1]['partial'] is True
        assert frames[-1]['coverage']['sources']['myminifactory']['native'] == {'status': 'unavailable', 'code': 'PROVIDER_TIMEOUT'}
