"""Bounded Library navigation over real owner-scoped SQLite state."""

import json
from base64 import urlsafe_b64encode
from contextlib import contextmanager

import pytest
from fastapi.testclient import TestClient

from services.api.app import create_app
from services.api.auth import COOKIE, MemorySecrets
from services.api.core import json_text, new_id
from services.api.domain import studio as studio_domain
from services.api.settings import Settings
from test_studio import AUTH, H, box, request

LIBRARY = '/projects/library'
FIRST = '2026-01-01T00:00:00.000Z'
TIED = '2026-02-01T00:00:00.000Z'
PRIVATE = 'https://private.example.invalid/unsearchable-note'
SOURCE = {'provider': 'printables', 'sourceId': '123', 'canonicalUrl': 'https://www.printables.com/model/123-fixture',
          'creator': 'Fixture Straße', 'license': 'Original fixture licence ' + PRIVATE, 'doNotExpose': PRIVATE}


@pytest.fixture
def library(tmp_path):
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app, raise_server_exceptions=False) as client:
        request(client, 'POST', '/auth/setup', expected=201, json=AUTH)
        with app.state.db.tx() as conn:
            ws = conn.execute('SELECT workspace_id FROM owners WHERE username=?', (AUTH['username'],)).fetchone()[0]
            foreign = new_id()
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (foreign, 'Other fixture workspace', FIRST))
            conn.execute('INSERT INTO owners VALUES (?,?,?,?)', ('other-fixture-owner', foreign, 'unused verifier', FIRST))
        yield app, client, ws, foreign


def _seed(conn, workspace, ident, *, title='Newer fixture', timestamp=TIED, collection=None, tags=(), source=None):
    conn.execute('INSERT INTO projects VALUES (?,?,?,1,?,?,?,1,?,?)',
                 (ident, workspace, title, collection, json_text(tags), json_text(source) if source else None, timestamp, timestamp))
    conn.execute('INSERT INTO revisions VALUES (?,1,NULL,?,?,?)',
                 (ident, json_text(studio_domain.empty_scene()), json_text({'operation': 'create'}), timestamp))


def _page(client, filters=None, cursor=None):
    params = dict(filters or {})
    if cursor is not None:
        params['cursor'] = cursor
    return request(client, 'GET', LIBRARY, params=params)


def _matched(page, ident):
    assert set(page) == {'items', 'nextCursor'}
    (item,) = page['items']
    assert item['id'] == ident and item['title'] == 'Straße fixture' and item['currentRevision'] == 1
    assert item['collection'] == 'Storage' and item['tags'] == ['retained']
    assert item['source'] == {'provider': 'printables', 'sourceId': '123', 'canonicalUrl': 'https://www.printables.com/model/123',
                              'creator': 'Fixture Straße', 'license': 'Original fixture licence'}
    assert 'scene' not in item and page['nextCursor'] is None


@pytest.mark.parametrize('filters', [
    {'q': 'STRASSE FIXTURE'}, {'collection': 'Storage'}, {'tag': 'retained'},
    {'q': 'fixture STRASSE', 'collection': 'Storage', 'tag': 'retained'},
    {'q': 'https://www.printables.com/model/123'},
], ids=['casefold', 'collection', 'tag', 'combined-creator', 'canonical-source'])
def test_library_reaches_exact_project_beyond_recent_limit(library, filters):
    app, client, ws, foreign = library
    ident, decoy = new_id(), new_id()
    with app.state.db.tx() as conn:
        _seed(conn, ws, ident, title='Straße fixture', timestamp=FIRST, collection='Storage', tags=('retained',), source=SOURCE)
        for i in range(1, 1001):
            _seed(conn, ws, f'{i:032x}')
        _seed(conn, foreign, decoy, title='Straße fixture', collection='Storage', tags=('retained',), source=SOURCE)
    assert request(client, 'GET', '/projects', params=filters) == []  # Existing recent-list contract is unchanged.
    page = _page(client, filters)
    for _ in range(2):
        assert page['items'] == [] and isinstance(page['nextCursor'], str)
        before = page['nextCursor']
        page = _page(client, filters, before)
        assert page['nextCursor'] != before
    _matched(page, ident)
    assert PRIVATE not in json.dumps(page) and decoy not in json.dumps(page)
    assert request(client, 'GET', '/projects/' + ident)['source'] == page['items'][0]['source']
    with app.state.db.read() as conn:
        assert conn.execute('SELECT count(*) FROM events').fetchone()[0] == 0
        assert conn.execute('SELECT source FROM projects WHERE id=?', (ident,)).fetchone()[0] == json_text(SOURCE)


def test_library_order_and_exact_page_end_with_equal_timestamps(library):
    app, client, ws, _ = library
    # Deliberately insert out of order with the same modification timestamp.
    order = [f'{i:032x}' for i in reversed(range(1, 97))]
    with app.state.db.tx() as conn:
        for ident in order[::2] + order[1::2]:
            _seed(conn, ws, ident)
    first = _page(client)
    assert [p['id'] for p in first['items']] == order[:48]
    assert first == _page(client)
    last = _page(client, cursor=first['nextCursor'])
    assert [p['id'] for p in last['items']] == order[48:]
    assert last['nextCursor'] is None


def test_library_reads_only_a_bounded_batch_and_discards_lookahead(library, monkeypatch):
    app, client, ws, _ = library
    order = [f'{i:032x}' for i in reversed(range(1, 403))]
    with app.state.db.tx() as conn:
        for ident in reversed(order):
            _seed(conn, ws, ident)
    before, examined = studio_domain._project, []

    def project(row):
        examined.append(row['id'])
        return before(row)

    monkeypatch.setattr(studio_domain, '_project', project)
    kwargs = {'q': 'not in any fixture'}
    scanned = _page(client, kwargs)
    assert examined == order[:400]
    assert scanned['items'] == [] and scanned['nextCursor']
    done = _page(client, kwargs, scanned['nextCursor'])
    assert examined == order
    assert done == {'items': [], 'nextCursor': None}


def test_library_uses_index_seek_on_both_keys_without_a_sort(library, monkeypatch):
    app, client, ws, _ = library
    db = app.state.db
    with db.tx() as conn:
        for i in range(49):
            _seed(conn, ws, f'{i:032x}')
    read, sql = db.read, []

    @contextmanager
    def capture():
        with read() as conn:
            conn.set_trace_callback(sql.append)
            yield conn

    with monkeypatch.context() as trace:
        trace.setattr(db, 'read', capture)
        first = _page(client)
        _page(client, cursor=first['nextCursor'])
        _page(client, {'q': 'missing'})
    scans = [line.strip() for line in sql if 'FROM projects' in line]
    assert len(scans) == 3
    assert all('OFFSET' not in line for line in scans)
    assert [line.rsplit('LIMIT ', 1)[-1] for line in scans] == ['49', '49', '401']
    with read() as conn:
        plans = [' '.join(row[3] for row in conn.execute('EXPLAIN QUERY PLAN ' + line)) for line in scans]
    assert all('SEARCH projects USING INDEX projects_library_order' in plan and 'workspace_id=?' in plan
               and 'TEMP B-TREE' not in plan for plan in plans)
    assert '(updated_at,id)<(?,?)' in plans[1].replace(' ', '')


def test_library_search_does_not_match_hidden_attribution(library):
    app, client, ws, _ = library
    with app.state.db.tx() as conn:
        _seed(conn, ws, new_id(), source=SOURCE)
    assert _page(client, {'q': 'unsearchable-note'}) == {'items': [], 'nextCursor': None}
    (item,) = _page(client, {'q': 'fixture STRASSE'})['items']
    assert PRIVATE not in json.dumps(item)
    assert item['source']['creator'] == 'Fixture Straße'


def test_library_cursor_cannot_change_scope_and_is_not_required_for_empty_search(library):
    app, client, ws, foreign = library
    with app.state.db.tx() as conn:
        for i in range(49):
            _seed(conn, ws, f'{i:032x}', title='Fixture Straße', collection='Storage', tags=('retained',))
        _seed(conn, foreign, new_id(), title='Fixture Straße', collection='Storage', tags=('retained',))
    filters = {'q': 'strasse', 'collection': 'Storage', 'tag': 'retained'}
    cursor = _page(client, filters)['nextCursor']
    assert cursor and len(cursor) <= 384
    assert len(_page(client, {**filters, 'q': 'STRASSE'}, cursor)['items']) == 1  # Same folded query.
    for key, value in (('q', 'other'), ('collection', 'storage'), ('tag', 'Retained')):
        rejected = request(client, 'GET', LIBRARY, expected=422, params={**filters, key: value, 'cursor': cursor})
        assert rejected['code'] == 'LIBRARY_CURSOR_INVALID' and cursor not in json.dumps(rejected)
    client.cookies.clear()
    client.cookies.set(COOKIE, app.state.auth.issue('other-fixture-owner'))
    rejected = request(client, 'GET', LIBRARY, expected=422, params={**filters, 'cursor': cursor})
    assert rejected['code'] == 'LIBRARY_CURSOR_INVALID'
    assert len(_page(client, filters)['items']) == 1
    assert _page(client, {'q': 'miss'}) == {'items': [], 'nextCursor': None}


@pytest.mark.parametrize('cursor', [
    '!', 'X', 'c2VjcmV0', urlsafe_b64encode(b'[true,"scope","time","id"]').decode().rstrip('='),
    urlsafe_b64encode(b'{"secret":"private"}').decode().rstrip('='), 'x' * 385,
], ids=['non-url-safe', 'bad-base64', 'not-json', 'wrong-shape', 'object', 'oversized'])
def test_malformed_library_cursor_is_rejected_without_echo(library, cursor):
    _, client, _, _ = library
    response = client.get('/api/v1' + LIBRARY, headers=H, params={'cursor': cursor})
    assert response.status_code == 422
    assert response.json()['code'] in {'LIBRARY_CURSOR_INVALID', 'INVALID_REQUEST'}
    if len(cursor) > 1:
        assert cursor not in response.text


def test_blank_optional_import_title_uses_filename_and_keeps_library_readable(library):
    app, client, ws, _ = library
    job = request(client, 'POST', '/imports', expected=202, data={'title': '   '},
                  files={'file': ('retained-cube.stl', box(), 'application/octet-stream')})
    jobs = app.state.studio.jobs
    jobs._execute(jobs._claim())
    saved = request(client, 'GET', f"/jobs/{job['id']}")
    assert saved['state'] == 'completed', saved.get('error')
    ident = saved['result']['projectId']
    (item,) = _page(client)['items']
    assert item['id'] == ident and item['title'] == 'retained-cube'
    with app.state.db.read() as conn:
        assert app.state.studio.row(conn, ws, ident)['title'] == 'retained-cube'


def test_legacy_blank_title_remains_listable_without_backfill(library):
    app, client, ws, _ = library
    ident = new_id()
    with app.state.db.tx() as conn:
        _seed(conn, ws, ident, title='   ')
    (item,) = _page(client)['items']
    assert item['id'] == ident and item['title'] == 'Untitled project'
    assert request(client, 'GET', '/projects/' + ident)['title'] == item['title']
    with app.state.db.read() as conn:
        assert app.state.studio.row(conn, ws, ident)['title'] == '   '


def test_library_page_requires_owner_session(library):
    _, client, _, _ = library
    client.cookies.clear()
    refused = request(client, 'GET', LIBRARY, expected=401)
    assert refused['code'] == 'SIGNIN_REQUIRED'
