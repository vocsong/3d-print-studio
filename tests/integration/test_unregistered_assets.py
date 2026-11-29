"""CLI-only, read-only verification of rowless asset bytes in disposable state."""

import json
import os
from contextlib import closing

import pytest
from fastapi.testclient import TestClient

from services.api.app import create_app
from services.api.cli import main
from services.api.core import ApiError, AssetStore, Db
from services.api.domain.unregistered_assets import inventory
from services.api.settings import Settings

OLD = 1_700_000_000


def old(path, contents=None):
    if contents is not None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents)
    os.utime(path, (OLD, OLD))
    return path


@pytest.fixture
def state(tmp_path):
    db = Db(tmp_path / 'state')
    with db.tx() as conn:
        conn.executemany('INSERT INTO workspaces VALUES (?,?,?)', [('a', 'A', 'fixture'), ('b', 'B', 'fixture')])
    source = tmp_path / 'synthetic.dat'
    store = AssetStore(db)

    def stage(contents, *, age=True):
        source.write_bytes(contents)
        item = store.stage(source, source.name, kind='derived')
        path = store.blob(item.sha256)
        return item, old(path) if age else path

    return db, store, stage


def test_only_counts_verified_aged_rowless_files_and_never_applies(state, capsys):
    db, store, stage = state
    orphan, good = stage(b'rowless derived')
    registered, shared = stage(b'registered in two workspaces')
    historical, history = stage(b'old but still registered')
    with db.tx() as conn:
        store.register(conn, 'a', registered)
        store.register(conn, 'b', registered)
        store.register(conn, 'b', historical)
    _, recent = stage(b'too fresh', age=False)
    wrong = old(store.blob('1' * 64), b'does not match filename')
    _, hard = stage(b'multiple links')
    alias = hard.with_name('.incoming-test')
    os.link(hard, alias)
    empty = old(store.blob('2' * 64), b'')
    data = {p: p.read_bytes() for p in (good, shared, history, recent, wrong, hard, alias, empty)}

    args = ['cleanup', '--state', str(db.root), '--include-unregistered']
    assert main(args) == 0
    result = json.loads(capsys.readouterr().out)
    assert result == {'scratch': [], 'bytes': 0, 'removed': False, 'originals': 'retained', 'unregisteredAssets': {
        'verifiedRowlessCount': 1, 'verifiedRowlessLogicalBytes': orphan.size, 'deletionAvailable': False,
        'skipped': {'unsafeShards': 0, 'ineligibleFiles': 3, 'mismatchedOrChanged': 1, 'unreadable': 0},
    }}
    assert main([*args, '--apply']) == 1
    output = capsys.readouterr()
    assert not output.out and output.err.startswith('BLOB_CLEANUP_DISABLED:')
    assert {p: p.read_bytes() for p in data} == data

    # Publication after an earlier preview does not carry its old classification forward.
    with db.tx() as conn:
        store.register(conn, 'b', orphan)
    assert main(args) == 0
    assert json.loads(capsys.readouterr().out)['unregisteredAssets']['verifiedRowlessCount'] == 0
    assert good.read_bytes() == b'rowless derived'


def test_inventory_refuses_malformed_asset_registry(state):
    db, store, stage = state
    item, path = stage(b'synthetic registered')
    with db.tx() as conn:
        registered = store.register(conn, 'b', item)
        conn.execute('UPDATE assets SET sha256=? WHERE id=?', ('not-a-fingerprint', registered['id']))
    with pytest.raises(ApiError) as error:
        inventory(db)
    assert error.value.code == 'CLEANUP_INVALID_REGISTRY' and path.read_bytes() == b'synthetic registered'


def test_http_cleanup_remains_authenticated_scratch_preview_only(tmp_path):
    settings = Settings(tmp_path / 'state')
    app = create_app(settings, start_workers=False)
    headers = {'Origin': settings.origin}
    url = '/api/v1/storage/cleanup'
    with TestClient(app, headers=headers) as client:
        with closing(TestClient(app)) as anon:
            assert anon.get(url).status_code == 401
        setup = client.post('/api/v1/auth/setup', json={'username': 'synthetic', 'password': 'fixture-only-password'})
        assert setup.status_code == 201
        root = app.state.db.root
        scratch = old(root / 'jobs' / 'upload-fixture' / 'scratch', b'stale')
        old(scratch.parent)
        response = client.get(url + '?includeUnregistered=true&apply=true')
        assert response.status_code == 200
        assert response.json() == {'scratch': [{'name': 'upload-fixture', 'bytes': 5}], 'bytes': 5,
                                   'removed': False, 'originals': 'retained'}
        assert client.post(url, json={'apply': True}).status_code in (404, 405)
        assert scratch.read_bytes() == b'stale'
