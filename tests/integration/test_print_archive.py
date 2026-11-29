"""§§8.1, 8.3: archive-only retention in disposable, offline state."""

import asyncio
import errno
import hashlib
import io
import json
import zipfile
from contextlib import closing

import httpx
import pytest
from fastapi.testclient import TestClient
from starlette import formparsers

from services.api import app as api
from services.api.adapters import slicers
from services.api.auth import MemorySecrets
from services.api.core import ApiError
from services.api.domain import print_archive, studio
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.settings import Settings
from services.workers import geometry
from test_studio import wait_job

API = '/api/v1'
ARCHIVE = API + '/print-archive'
KIND = 'external_print_archive'
AUTH = {'username': 'archive-fixture', 'password': 'synthetic archive fixture only'}
EMPTY_PAGE = {'items': [], 'nextBefore': None}
GCODE = b'; synthetic history fixture\r\n; preserve opaque byte \xff\n'
LONG_STEM = 'x' * 165


def zipped_gcode():
    out = io.BytesIO()
    with zipfile.ZipFile(out, 'w', compression=zipfile.ZIP_DEFLATED) as package:
        package.writestr('Metadata/plate_1.gcode', GCODE)
        package.writestr('Metadata/project_settings.config', b'opaque fixture settings, not a profile')
    return out.getvalue()


def upload_file(filename, contents=GCODE):
    # A caller-supplied type does not make an archive eligible for inline display or parsing.
    return {'file': (filename, contents, 'model/3mf')}


def body(response, status=200):
    assert response.status_code == status, response.request.url.path
    return response.json()


def error(response, status, code):
    result = body(response, status)
    assert result['code'] == code, result
    return result


def retain(client, filename, contents=GCODE):
    return body(client.post(ARCHIVE, files=upload_file(filename, contents)), 201)


def assert_download(client, item, contents):
    response = client.get(f'{API}/assets/{item["assetId"]}')
    assert response.status_code == 200
    assert response.content == contents
    disposition, _, filename = response.headers['content-disposition'].partition(';')
    assert disposition == 'attachment' and item['filename'] in filename
    assert response.headers['content-type'] == 'application/octet-stream'
    assert response.headers['cache-control'] == 'no-store'
    assert response.headers['x-content-type-options'] == 'nosniff'


def assert_no_rows(app, *tables):
    with app.state.db.read() as conn:
        for table in tables:
            assert conn.execute(f'SELECT 1 FROM {table} LIMIT 1').fetchone() is None, table


def assert_no_model_work(app):
    assert_no_rows(app, 'projects', 'revisions', 'jobs', 'edit_previews', 'slice_artifacts')
    for directory in ('jobs', 'previews', 'profiles'):
        assert not list((app.state.db.root / directory).iterdir()), directory


def assert_no_retention(app, client):
    assert body(client.get(ARCHIVE)) == EMPTY_PAGE
    assert_no_rows(app, 'assets')
    assert not any(path.is_file() for path in app.state.assets.root.rglob('*'))
    assert_no_model_work(app)


@pytest.fixture
def archive(tmp_path):
    settings = Settings(tmp_path / 'state', simulator=True)
    app = api.create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app, headers={'Origin': settings.origin}) as client:
        body(client.post(API + '/auth/setup', json=AUTH), 201)
        with app.state.db.read() as conn:
            workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        yield app, client, workspace


@pytest.mark.parametrize(('filename', 'saved_name', 'format_', 'zipped'), [
    ('sample.GcOdE', 'sample.gcode', 'gcode', False),
    (f'../folder/{LONG_STEM}.GcOdE.3mF', 'x' * (160 - len('.gcode.3mf')) + '.gcode.3mf', 'gcode.3mf', True),
    ('not-a-zip.gcode.3mf', 'not-a-zip.gcode.3mf', 'gcode.3mf', False),
], ids=['gcode', 'zip-long-filename', 'opaque-non-zip'])
def test_retains_only_an_opaque_asset(archive, monkeypatch, filename, saved_name, format_, zipped):
    app, client, workspace = archive
    contents = zipped_gcode() if zipped else GCODE

    def forbidden(*args, **kwargs):
        pytest.fail('Archive retention or listing invoked a parser, slicer, or computation worker')

    with monkeypatch.context() as guard:
        guard.setattr(zipfile.ZipFile, '__init__', forbidden)
        guard.setattr(geometry, 'import_model', forbidden)
        guard.setattr(slicers, 'run_slice', forbidden)
        guard.setattr(studio, 'compute', forbidden)
        item = retain(client, filename, contents)
        assert body(client.get(ARCHIVE)) == {'items': [item], 'nextBefore': None}

    row = app.state.assets.get(workspace, item['assetId'])
    sha = hashlib.sha256(contents).hexdigest()
    assert item == {'assetId': row['id'], 'filename': saved_name, 'sha256': sha, 'bytes': len(contents),
                    'kind': KIND, 'format': format_, 'createdAt': row['created_at']}
    assert item['createdAt']
    assert (row['kind'], row['mime'], row['size'], row['sha256']) == (
        KIND, 'application/octet-stream', len(contents), sha,
    )
    assert not json.loads(row['provenance']).get('source')
    with app.state.db.read() as conn:
        assert [r[0] for r in conn.execute('SELECT id FROM assets')] == [item['assetId']]
    assert_download(client, item, contents)
    assert_no_model_work(app)


def test_archive_requires_owner_session_and_origin(archive):
    app, client, _ = archive
    headers = {'Origin': app.state.settings.origin}
    # Reuse the running lifespan; a second one would contend for the state lock.
    with closing(TestClient(app, headers=headers)) as anonymous:
        error(anonymous.get(ARCHIVE), 401, 'SIGNIN_REQUIRED')
        error(anonymous.post(ARCHIVE, files=upload_file('anonymous.gcode')), 401, 'SIGNIN_REQUIRED')
        error(client.post(ARCHIVE, headers={'Origin': 'http://unrelated.invalid'},
                          files=upload_file('cross-origin.gcode')), 403, 'ORIGIN_NOT_ALLOWED')
        assert_no_retention(app, client)
        item = retain(client, 'owner.gcode')
        error(anonymous.get(f'{API}/assets/{item["assetId"]}'), 401, 'SIGNIN_REQUIRED')


def test_archive_pages_by_timestamp_then_id_and_scopes_the_cursor(archive, tmp_path):
    app, client, workspace = archive
    seed = tmp_path / 'comments.gcode'
    seed.write_bytes(GCODE)
    staged = app.state.assets.stage(seed, seed.name, kind=KIND)
    older, tied, newer = ('2025-01-01T00:00:00.000Z', '2025-01-02T00:00:00.000Z', '2025-01-03T00:00:00.000Z')
    tied_ids = [f'b-tied-{n:02d}' for n in range(51)]
    # These IDs oppose time order, and the first page ends inside the tied group.
    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('foreign', 'Separate fixture workspace', older))
        rows = [(ident, workspace, KIND, seed.name, tied) for ident in tied_ids]
        rows.extend([
            ('a-newest', workspace, KIND, seed.name, newer),
            ('c-oldest', workspace, KIND, seed.name, older),
            ('original', workspace, 'original', 'ordinary.3mf', newer),
            ('slice', workspace, 'slice', 'validated.gcode.3mf', newer),
            ('foreign-archive', 'foreign', KIND, seed.name, newer),
        ])
        conn.executemany('INSERT INTO assets VALUES (?,?,?,?,?,?,?,?,?)', [
            (ident, scope, staged.sha256, staged.size, name, staged.mime, kind, '{}', created)
            for ident, scope, kind, name, created in rows
        ])

    expected = ['a-newest', *reversed(tied_ids), 'c-oldest']
    first = body(client.get(ARCHIVE))
    assert [item['assetId'] for item in first['items']] == expected[:50]
    assert first['nextBefore'] == expected[49]
    second = body(client.get(ARCHIVE, params={'before': first['nextBefore']}))
    assert [item['assetId'] for item in second['items']] == expected[50:]
    assert second['nextBefore'] is None
    exactly_full = body(client.get(ARCHIVE, params={'before': expected[2]}))
    assert [item['assetId'] for item in exactly_full['items']] == expected[3:]
    assert exactly_full['nextBefore'] is None
    assert body(client.get(ARCHIVE, params={'before': 'c-oldest'})) == EMPTY_PAGE
    for cursor in ('unknown-asset', 'original', 'slice', 'foreign-archive'):
        error(client.get(ARCHIVE, params={'before': cursor}), 404, 'PRINT_ARCHIVE_NOT_FOUND')
    error(client.get(API + '/assets/foreign-archive'), 404, 'ASSET_NOT_FOUND')


@pytest.mark.parametrize('filename', ['editable.3mf', 'opaque.gcode3mf', 'lookalike.gcode.3mf.zip', 'notes.gcode.txt'])
def test_archive_rejects_other_extensions(archive, filename):
    app, client, _ = archive
    error(client.post(ARCHIVE, files=upload_file(filename)), 415, 'UNSUPPORTED_ARCHIVE_FORMAT')
    assert_no_retention(app, client)


def test_archive_rejects_empty_file(archive):
    app, client, _ = archive
    error(client.post(ARCHIVE, files=upload_file('empty.gcode', b'')), 422, 'EMPTY_PRINT_ARCHIVE')
    assert_no_retention(app, client)


@pytest.mark.parametrize('known_size', [True, False], ids=['known-size', 'stream-count'])
def test_archive_file_cap_is_inclusive_and_counts_bytes(archive, monkeypatch, known_size):
    app, client, _ = archive
    assert print_archive.PRINT_ARCHIVE_BYTES == 64 * 1024**2
    cap = len(GCODE)
    monkeypatch.setattr(print_archive, 'PRINT_ARCHIVE_BYTES', cap)
    monkeypatch.setattr(print_archive, 'BATCH', 8)
    if not known_size:
        # Keep real multipart parsing and storage, but force the application to count the upload itself.
        upload = formparsers.UploadFile

        def no_reported_size(*args, **kwargs):
            return upload(*args, **(kwargs | {'size': None}))

        monkeypatch.setattr(formparsers, 'UploadFile', no_reported_size)

    result = error(client.post(ARCHIVE, files=upload_file('too-big.gcode', GCODE + b'\n')), 413, 'PRINT_ARCHIVE_LIMIT')
    assert result['details']['maxBytes'] == cap
    assert_no_retention(app, client)
    item = retain(client, 'at-limit.gcode')
    assert item['bytes'] == cap
    assert_download(client, item, GCODE)


@pytest.mark.parametrize('declare_length', [True, False], ids=['declared', 'no-content-length'])
def test_archive_wire_cap_includes_multipart_overhead(archive, monkeypatch, declare_length):
    app, client, _ = archive
    assert api.PRINT_ARCHIVE_BYTES == 64 * 1024**2 and api.LITE_MAX == 4 * 1024**2
    multipart = client.build_request('POST', ARCHIVE, files=upload_file('comments.gcode'))
    payload = multipart.read()
    overhead = len(payload) - len(GCODE)
    split = payload.index(GCODE) + len(GCODE) // 2
    monkeypatch.setattr(api, 'PRINT_ARCHIVE_BYTES', len(GCODE))

    async def send(cushion):
        monkeypatch.setattr(api, 'LITE_MAX', cushion)
        headers = {'Content-Type': multipart.headers['Content-Type']}
        if declare_length:
            headers['Content-Length'] = str(len(payload))
        chunks_read = 0

        async def chunks():
            nonlocal chunks_read
            for part in (payload[:split], payload[split:]):
                chunks_read += 1
                yield part

        # Async ASGI transport preserves the two receive messages; TestClient buffers the body.
        async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url=client.base_url,
                                     cookies=client.cookies, headers=client.headers) as sender:
            request = sender.build_request('POST', ARCHIVE, headers=headers, content=chunks())
            assert request.headers.get('Content-Length') == (str(len(payload)) if declare_length else None)
            response = await sender.send(request)
        assert chunks_read == (0 if declare_length and cushion < overhead else 2)
        return response

    rejected = asyncio.run(send(overhead - 1))
    assert_no_retention(app, client)
    error(rejected, 413, 'UPLOAD_LIMIT')
    assert body(asyncio.run(send(overhead)), 201)['bytes'] == len(GCODE)


def test_archive_disk_full_does_not_publish_or_leave_scratch(archive, monkeypatch):
    app, client, _ = archive

    def disk_full(path, *args, **kwargs):
        assert path.read_bytes() == GCODE
        raise OSError(errno.ENOSPC, 'synthetic disk fault')

    monkeypatch.setattr(app.state.assets, 'stage', disk_full)
    result = error(client.post(ARCHIVE, files=upload_file('disk-full.gcode')), 507, 'INSUFFICIENT_DISK')
    assert result['retryable'] is True
    assert_no_retention(app, client)


@pytest.mark.parametrize('filename', ['history.GcOdE', 'history.GcOdE.3mF'])
def test_import_route_refuses_archive_names_before_staging(archive, filename):
    app, client, _ = archive
    contents = zipped_gcode() if filename.casefold().endswith('.3mf') else GCODE
    error(client.post(API + '/imports', files=upload_file(filename, contents), data={'projectId': 'missing-project'}),
          415, 'PRINT_ARCHIVE_REQUIRED')
    assert_no_retention(app, client)


@pytest.mark.parametrize(('filename', 'kind'), [
    ('raw.GCODE', 'original'), ('bundle.GCODE.3MF', 'original'), ('renamed.3mf', KIND),
], ids=['gcode-name', 'compound-name', 'archive-kind'])
def test_enqueue_import_refuses_archive_names_or_kind(archive, tmp_path, filename, kind):
    app, _, workspace = archive
    source = tmp_path / 'inert-file'
    source.write_bytes(zipped_gcode() if filename.casefold().endswith('.3mf') else GCODE)
    asset = app.state.assets.put(workspace, source, filename, kind=kind)
    with pytest.raises(ApiError) as failure:
        app.state.studio.enqueue_import(workspace, asset['id'], project_id='missing-project')
    assert (failure.value.status, failure.value.code) == (415, 'PRINT_ARCHIVE_REQUIRED')
    assert_no_model_work(app)


def test_plain_3mf_import_keeps_the_worker_rejection_for_sliced_members(archive):
    app, client, _ = archive
    queued = body(client.post(API + '/imports', files=upload_file('renamed.3mf', zipped_gcode())), 202)
    assert queued['kind'] == 'import' and queued['state'] == 'queued'
    jobs = app.state.studio.jobs
    jobs.start()
    try:
        failed = wait_job(client, queued, status='failed')
    finally:
        jobs.close()
    assert failed['error']['code'] == 'GEOMETRY_INVALID'
    assert 'sliced artifacts' in failed['error']['message']
    assert failed['result'] is None
    assert body(client.get(ARCHIVE)) == EMPTY_PAGE
    assert_no_rows(app, 'projects', 'revisions', 'edit_previews', 'slice_artifacts')


def test_archive_asset_cannot_prepare_a_print_intent(archive):
    app, client, _ = archive
    runtime = app.state.printer
    runtime.background = False
    assert runtime.start()
    printer = body(client.post(API + '/printers', json={'adapter': 'simulator', 'name': 'Archive fixture'}), 201)
    printer_url = f'{API}/printers/{printer["id"]}'
    queue = body(client.get(printer_url + '/queue'))
    assert queue['items'] == []
    asset = retain(client, 'external.gcode.3mf', zipped_gcode())
    error(client.post(API + '/print-intents', json={
        'printerId': printer['id'], 'sliceArtifactId': asset['assetId'],
        'mapping': [{'projectFilamentId': 'fixture-PLA', 'material': 'PLA', 'amsUnitId': 'sim-ams',
                     'trayId': 'tray-B', 'inventoryRevision': printer['inventory']['revision']}],
    }), 404, 'NOT_FOUND')
    assert body(client.get(printer_url + '/queue')) == queue
    assert body(client.get(printer_url + '/history'))['items'] == []
    assert_no_rows(app, 'print_intents', 'print_attempts')
    assert_no_model_work(app)


def test_backup_restore_preserves_registered_archive_bytes_and_metadata(archive, tmp_path):
    app, client, workspace = archive
    saved = [(retain(client, name, contents), contents) for name, contents in (
        ('notes.gcode', GCODE), ('bundle.gcode.3mf', zipped_gcode()),
    )]
    seed = tmp_path / 'unrelated'
    seed.write_bytes(b'unrelated synthetic asset')
    original = app.state.assets.put(workspace, seed, 'model.stl', kind='original')
    entries = sorted((item for item, _ in saved), key=lambda item: (item['createdAt'], item['assetId']), reverse=True)
    expected = {'items': entries, 'nextBefore': None}
    assert body(client.get(ARCHIVE)) == expected

    snapshot, work = tmp_path / 'snapshot.zip', tmp_path / 'backup-work'
    work.mkdir()
    backup_snapshot(app.state.db, snapshot, work)
    restored = restore_backup(snapshot, tmp_path / 'restored')
    settings = Settings(restored)
    restored_app = api.create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    with TestClient(restored_app, headers={'Origin': settings.origin}, cookies=client.cookies) as fresh:
        error(fresh.get(ARCHIVE), 401, 'SIGNIN_REQUIRED')
        body(fresh.post(API + '/auth/login', json=AUTH))
        assert body(fresh.get(ARCHIVE)) == expected
        for item, contents in saved:
            assert_download(fresh, item, contents)
        response = fresh.get(f'{API}/assets/{original["id"]}')
        assert response.status_code == 200 and response.content == seed.read_bytes()
        assert_no_model_work(restored_app)
