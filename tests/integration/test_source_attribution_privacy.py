"""Project exports project attribution, not raw bookmark metadata or changed originals."""

import json
from hashlib import sha256
from io import BytesIO
from zipfile import ZipFile

import pytest

from services.api.core import json_text, utcnow
from test_original_attribution import _upload, studio as studio
from test_printability_jobs import _execute
from test_studio import box, request

_MARKER = 'synthetic-attribution-marker'
_LINK = f'https://example.invalid/archive/{_MARKER}'
_CANONICAL = 'https://www.printables.com/model/342'
_FIELDS = {'title': 'Original spacer', 'creator': 'Fixture author', 'license': 'CC-BY-4.0'}
_BOOKMARK = {**_FIELDS, 'url': 'http://printables.com/model/342-example/files?view=grid#details'}
_NOTE = 'Checked the model licence'


def _check_source(source, evidence):
    assert {key: source[key] for key in _FIELDS} == _FIELDS
    assert (source['provider'], source['sourceId'], source['canonicalUrl'], source['accessRoute']) == (
        'printables', '342', _CANONICAL, 'assisted_import',
    )
    assert source['licenseEvidence'] == evidence
    assert _MARKER not in json_text(source)


def test_bookmark_writes_normalize_only_supplied_fields(studio):
    app, client, workspace = studio
    view = request(client, 'POST', '/bookmarks', json={**_BOOKMARK, 'licenseEvidence': f'{_NOTE}\n{_LINK}'})
    target = '/bookmarks/' + view['id']

    def stored():
        with app.state.db.read() as conn:
            return conn.execute('SELECT license_evidence FROM source_bookmarks WHERE id=? AND workspace_id=?',
                                (view['id'], workspace)).fetchone()[0]

    _check_source(view, _NOTE)
    assert stored() == _NOTE
    _check_source(request(client, 'PATCH', target, json={'licenseEvidence': _BOOKMARK['url']}), _CANONICAL)
    assert stored() == _CANONICAL
    _check_source(request(client, 'PATCH', target, json={'licenseEvidence': f'{_NOTE} {_LINK}'}), _NOTE)
    assert stored() == _NOTE
    _check_source(request(client, 'GET', '/bookmarks')['bookmarks'][0], _NOTE)


@pytest.mark.parametrize(('handle', 'slug'), [(81, 234), (240, 700)])
def test_thangs_canonical_bookmark_round_trips_after_percent_expansion(studio, handle, slug):
    _, client, _ = studio
    stem = 'https://thangs.com/designer/'
    sent = f'{stem}{"+" * handle}/3d-model/{"+" * slug}-123'
    canonical = f'{stem}{"%2B" * handle}/3d-model/{"%2B" * slug}-123'
    evidence = canonical if len(canonical) <= 1000 else None
    created = request(client, 'POST', '/bookmarks', json={'url': sent, 'licenseEvidence': evidence})
    assert created['canonicalUrl'] == canonical and created['licenseEvidence'] == evidence
    assert request(client, 'POST', '/bookmarks', json={'url': canonical}) == created
    assert request(client, 'GET', '/bookmarks')['bookmarks'] == [created]


@pytest.mark.parametrize(('handle', 'slug'), [(241, 1), (1, 701)])
def test_thangs_rejects_segments_beyond_byte_limits(studio, handle, slug):
    _, client, _ = studio
    sent = f'https://thangs.com/designer/{"+" * handle}/3d-model/{"+" * slug}-123'
    assert request(client, 'POST', '/bookmarks', json={'url': sent}, expected=422)['code'] == 'UNSUPPORTED_MODEL_URL'
    assert request(client, 'GET', '/bookmarks')['bookmarks'] == []


@pytest.mark.parametrize('legacy', [False, True], ids=['new-bookmark', 'legacy-rows'])
def test_project_and_export_project_only_attribution_without_rewriting_assets(studio, monkeypatch, legacy):
    app, client, workspace = studio
    monkeypatch.setattr('socket.getaddrinfo', lambda *_a, **_k: pytest.fail('Expected no source network access'))
    # A synthetic marker INSIDE the imported file survives even when metadata is filtered.
    contents = _LINK.encode('ascii').ljust(80, b' ') + box()[80:]
    fingerprint = sha256(contents).hexdigest()
    note = f'{_NOTE}\n{_LINK}'
    bookmark = request(client, 'POST', '/bookmarks', json={**_BOOKMARK, 'licenseEvidence': _NOTE if legacy else note})
    created = _upload(app, client, 'original.stl', contents, sourceId=bookmark['id'], units='mm')
    pid, aid, bid = created['projectId'], created['originalAssetId'], bookmark['id']

    if legacy:
        raw = {**{key: bookmark[key] for key in (*_FIELDS, 'provider', 'sourceId', 'canonicalUrl', 'accessRoute')},
               'licenseEvidence': note, 'unknown': _MARKER}
        with app.state.db.tx() as conn:
            conn.execute('UPDATE source_bookmarks SET license_evidence=? WHERE workspace_id=? AND id=?', (note, workspace, bid))
            conn.execute('UPDATE projects SET source=? WHERE workspace_id=? AND id=?',
                         (json_text({**raw, 'fileSha256': fingerprint, 'acquiredAt': utcnow()}), workspace, pid))
            conn.execute('UPDATE assets SET provenance=? WHERE workspace_id=? AND id=?',
                         (json_text({'source': raw}), workspace, aid))

    def rows():
        with app.state.db.read() as conn:
            return tuple(tuple(conn.execute(sql, (workspace, ident)).fetchone()) for sql, ident in (
                ('SELECT * FROM source_bookmarks WHERE workspace_id=? AND id=?', bid),
                ('SELECT * FROM projects WHERE workspace_id=? AND id=?', pid),
                ('SELECT * FROM assets WHERE workspace_id=? AND id=?', aid),
            ))

    saved = rows()
    url = f'/projects/{pid}'
    sources = {'bookmark': request(client, 'GET', '/bookmarks')['bookmarks'][0],
               'detail': request(client, 'GET', url)['source'],
               'list': request(client, 'GET', '/projects')[0]['source']}
    original, = request(client, 'GET', url + '/originals')['items']
    assert original['sha256'] == fingerprint
    sources['original'] = original['source']
    queued = request(client, 'POST', '/exports', expected=202, json={'projectId': pid, 'format': 'project'})
    export = _execute(app, client, queued)
    assert export['state'] == 'completed'
    with ZipFile(BytesIO(client.get('/api/v1/assets/' + export['result']['assetId']).content)) as archive:
        manifest = json.loads(archive.read('manifest.json'))
        entry, = (item for item in manifest['assets'] if item['id'] == aid)
        assert entry['sha256'] == fingerprint and archive.read(entry['path']) == contents
        sources['exported project'] = manifest['project']['source']
        sources['exported original'] = entry['provenance']['source']
    assert rows() == saved
    assert client.get('/api/v1/assets/' + aid).content == contents
    assert not [label for label, source in sources.items() if _MARKER in json_text(source)], 'Private link marker in attribution views'
    assert _MARKER not in json_text(manifest)
    for source in sources.values():
        _check_source(source, _NOTE)
    assert {sources[key]['fileSha256'] for key in ('detail', 'list', 'exported project')} == {fingerprint}
