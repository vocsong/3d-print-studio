"""Originals are a read-only projection of registered assets in one revision."""

import sqlite3
from hashlib import sha256

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, box, request

from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import StagedAsset, json_text, utcnow
from services.api.domain.studio import empty_scene
from services.api.settings import Settings


@pytest.fixture
def studio(tmp_path, monkeypatch):
    monkeypatch.setattr('services.api.app._slicer_config', lambda _: {})
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'GET', '/projects/fixture/originals', expected=401)
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        with app.state.db.read() as conn:
            workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        yield app, client, workspace


def _upload(app, client, filename, contents, **form):
    queued = request(client, 'POST', '/imports', expected=202, data=form, files={'file': (filename, contents)})
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row and row['id'] == queued['id'] and row['kind'] == 'import'
    jobs._execute(row)
    finished = request(client, 'GET', '/jobs/' + queued['id'])
    assert finished['state'] == 'completed', finished
    return finished['result']


def _register(app, conn, workspace, filename, *, provenance=None, kind='original'):
    # Metadata-only fixtures for large pages and legacy provenance shapes.
    asset = StagedAsset('c' * 64, 42, filename, 'application/octet-stream', kind, json_text(provenance or {}))
    return app.state.assets.register(conn, workspace, asset)


def _project(app, conn, workspace, ids):
    return app.state.studio.create(conn, workspace, 'Synthetic originals fixture', None, [],
                                   {**empty_scene(), 'originalAssetIds': ids}, {'source': 'user', 'operation': 'create'},
                                   {'title': 'Unrelated project source'}, 'fixture')['id']


def test_originals_preserve_each_upload_and_immutable_revision(studio, monkeypatch):
    app, client, workspace = studio
    a = request(client, 'POST', '/bookmarks', json={
        'url': 'https://printables.com/model/101-a/files?tracking=ignored', 'title': 'First spacer', 'creator': 'First author',
        'license': 'CC-BY-4.0', 'licenseEvidence': 'License shown on the model page',
    })
    b = request(client, 'POST', '/bookmarks', json={
        'url': 'https://thingiverse.com/thing:202/files', 'title': 'Second spacer', 'creator': 'Second author',
        'license': 'CC0-1.0', 'licenseEvidence': 'http://thingiverse.com/thing:202/files?tracking=ignored#comments',
    })
    contents = box()
    first = _upload(app, client, 'first.stl', contents, sourceId=a['id'], units='mm')
    pid = first['projectId']
    # STL is unitless. Different declared units give distinct scene object IDs without changing the bytes.
    second = _upload(app, client, 'second.stl', contents, sourceId=b['id'], projectId=pid, units='cm')
    aid, bid = first['originalAssetId'], second['originalAssetId']
    assert second['projectId'] == pid and aid != bid
    current = request(client, 'GET', f'/projects/{pid}')
    assert current['currentRevision'] == 2 and current['scene']['originalAssetIds'] == [aid, bid]

    expected = []
    for asset_id, filename, bookmark in ((aid, 'first.stl', a), (bid, 'second.stl', b)):
        registered = app.state.assets.get(workspace, asset_id)
        source = {key: bookmark[key] for key in ('provider', 'sourceId', 'canonicalUrl', 'title', 'creator',
                                                  'license', 'licenseEvidence', 'accessRoute')}
        if bookmark is b:
            source['licenseEvidence'] = b['canonicalUrl']
        expected.append({'assetId': asset_id, 'filename': filename, 'bytes': len(contents), 'kind': 'original',
                         'sha256': sha256(contents).hexdigest(),
                         'source': {**source, 'acquiredAt': registered['created_at'], 'model': None}})

    endpoint = f'/projects/{pid}/originals'
    latest = {'projectId': pid, 'revision': 2, 'total': 2, 'offset': 0, 'items': expected}
    assert request(client, 'GET', endpoint) == latest
    b_path = '/bookmarks/' + b['id']
    request(client, 'PATCH', b_path, json={'title': 'Corrected bookmark', 'license': None, 'licenseEvidence': None})
    assert request(client, 'GET', endpoint) == latest
    request(client, 'DELETE', b_path, expected=204)

    db = app.state.db
    connect = db._connect

    def metadata_only():
        conn = connect()
        conn.execute('PRAGMA query_only=ON')
        conn.set_authorizer(lambda action, table, *_: sqlite3.SQLITE_DENY
                            if action == sqlite3.SQLITE_READ and table in {'source_bookmarks', 'external_connections'}
                            else sqlite3.SQLITE_OK)
        return conn

    def unexpected(*_args, **_kwargs):
        pytest.fail('The originals page must not resolve bytes, hash files or read credentials')

    with db.read() as conn:
        before = list(conn.iterdump())
    with monkeypatch.context() as guard:
        guard.setattr(db, '_connect', metadata_only)
        guard.setattr(app.state.assets, 'blob', unexpected)
        guard.setattr('services.api.domain.studio.file_hash', unexpected)
        guard.setattr(app.state.secrets, 'get', unexpected)
        assert request(client, 'GET', endpoint) == latest
        assert request(client, 'GET', endpoint, params={'revision': 1}) == {
            **latest, 'revision': 1, 'total': 1, 'items': expected[:1],
        }
        assert request(client, 'GET', endpoint, params={'revision': 2, 'offset': 1}) == {
            **latest, 'offset': 1, 'items': expected[1:],
        }
    with db.read() as conn:
        assert list(conn.iterdump()) == before


def test_originals_paginates_distinct_revision_ids_and_enforces_workspace(studio):
    app, client, workspace = studio
    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('other', 'Synthetic other workspace', utcnow()))
        foreign = _register(app, conn, 'other', 'foreign.stl')['id']
        foreign_project = _project(app, conn, 'other', [foreign])
        refs = sorted((_register(app, conn, workspace, f'fixture-{i}.stl')['id'] for i in range(52)), reverse=True)
        _register(app, conn, workspace, 'unreferenced.stl')
        # Exercise repeated IDs and a dangling-to-this-workspace reference, not duplicate content.
        pid = _project(app, conn, workspace, [refs[0], *refs, foreign])

    endpoint = f'/projects/{pid}/originals'
    first = request(client, 'GET', endpoint)
    second = request(client, 'GET', endpoint, params={'revision': 1, 'offset': 50})
    assert (first['revision'], first['total'], first['offset']) == (1, 53, 0)
    assert (second['revision'], second['total'], second['offset']) == (1, 53, 50)
    assert [row['assetId'] for row in first['items']] == refs[:50]
    assert [row['assetId'] for row in second['items']] == refs[50:]
    assert all(row['source'] is None for row in first['items'] + second['items'])
    assert request(client, 'GET', endpoint, params={'offset': 60}) == {
        'projectId': pid, 'revision': 1, 'total': 53, 'offset': 60, 'items': [],
    }
    denied = request(client, 'GET', f'/projects/{foreign_project}/originals', params={'revision': 1}, expected=404)
    assert denied['code'] == 'PROJECT_NOT_FOUND'


def test_originals_projects_only_safe_recorded_attribution(studio):
    app, client, workspace = studio
    completed_at = '2026-01-02T03:04:05Z'
    canary = 'fixture-private-value'
    with app.state.db.tx() as conn:
        saved = _register(app, conn, workspace, 'saved.stl', provenance={'source': {
            'provider': 'makerworld', 'sourceId': '123', 'title': 'a' * 300, 'creator': 'Synthetic\u202e author',
            'canonicalUrl': f'https://owner:{canary}@makerworld.com/en/models/123', 'acquiredAt': None,
            'licenseEvidence': f'Evidence note https://invalid.example/archive?token={canary}', 'accessRoute': 'assisted_import',
            'bookmarkId': canary, 'fileSha256': 'f' * 64, 'extra': {'key': canary},
        }})
        generated = _register(app, conn, workspace, 'meshy-model.glb', kind='generated', provenance={
            'provider': 'meshy', 'model': 'meshy-6-lite', 'completedAt': completed_at, 'remoteTaskId': canary,
            'prompt': canary, 'rights': canary, 'generationId': canary, 'source': {'sourceId': canary, 'prompt': canary},
        })
        pid = _project(app, conn, workspace, [saved['id'], generated['id']])

    page = request(client, 'GET', f'/projects/{pid}/originals')
    original, result = page['items']
    assert original['sha256'] == saved['sha256']
    assert original['source'] == {
        'provider': 'makerworld', 'sourceId': '123', 'canonicalUrl': None, 'title': 'a' * 240,
        'creator': 'Synthetic author', 'license': None, 'licenseEvidence': 'Evidence note',
        'accessRoute': 'assisted_import', 'acquiredAt': saved['created_at'], 'model': None,
    }
    assert result['kind'] == 'generated'
    assert {k: v for k, v in result['source'].items() if v is not None} == {
        'provider': 'meshy', 'model': 'meshy-6-lite', 'acquiredAt': completed_at,
    }
    assert canary not in json_text(page)


def test_originals_validates_revision_and_offset(studio):
    _, client, _ = studio
    pid = request(client, 'POST', '/projects', json={'title': 'Empty originals fixture'}, expected=201)['id']
    endpoint = f'/projects/{pid}/originals'
    assert request(client, 'GET', endpoint) == {'projectId': pid, 'revision': 1, 'total': 0, 'offset': 0, 'items': []}
    assert request(client, 'GET', endpoint, params={'revision': 2}, expected=404)['code'] == 'REVISION_NOT_FOUND'
    for params in ({'revision': 0}, {'revision': '1.5'}, {'revision': 2**53}, {'offset': -1}, {'offset': 2**53}):
        assert request(client, 'GET', endpoint, params=params, expected=422)['code'] == 'INVALID_REQUEST'
    assert request(client, 'GET', '/projects/not!valid/originals', expected=422)['code'] == 'INVALID_REQUEST'
