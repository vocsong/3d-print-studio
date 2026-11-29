"""Offline API/worker coverage for mapping a retained display texture to face paint."""

from hashlib import sha256
from unittest.mock import Mock

import pytest
from fastapi.testclient import TestClient
from test_geometry_formats import textured_glb
from test_slicer import PLA
from test_studio import AUTH, request, slice_profile_ref

from services.api.adapters import slicers
from services.api.adapters.sources import egress
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.domain import slice_integration
from services.api.settings import Settings
from services.workers.geometry._gltf import glb_container


def _run_job(app, client, queued, *, state='completed'):
    jobs = app.state.studio.jobs
    row = jobs._claim()
    assert row and (row['id'], row['kind']) == (queued['id'], queued['kind'])
    jobs._execute(row)
    finished = request(client, 'GET', f"/jobs/{queued['id']}")
    assert finished['state'] == state, finished
    return finished


def test_retained_texture_palette_is_reviewable_but_not_sliceable(tmp_path, monkeypatch):
    # Only advertise the pinned profile; no native engine discovery or execution.
    profile = {'id': PLA, 'engine': 'bambu', 'variant': 'fixture', 'profileHash': 'b' * 64, 'material': 'PLA'}
    monkeypatch.setattr(slicers, 'profiles', lambda _: [profile])

    def unexpected_slice(*args, **kwargs):
        pytest.fail('Texture-derived face paint must never reach the slicer')

    monkeypatch.setattr(slice_integration, 'compute', unexpected_slice)
    denied = Mock(spec_set=[])
    monkeypatch.setattr(egress, '_default_transport', denied)
    settings = Settings(tmp_path / 'state', simulator=True)
    app = create_app(settings, secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        with app.state.db.read() as conn:
            workspace = conn.execute('SELECT workspace_id FROM owners').fetchone()[0]
        raw = textured_glb()
        model = tmp_path / 'retained-purple.glb'
        model.write_bytes(raw)
        asset = app.state.assets.put(workspace, model, model.name, 'model/gltf-binary', kind='generated')
        imported = _run_job(app, client, app.state.studio.enqueue_import(
            workspace, asset['id'], source={'provider': 'meshy', 'generationId': 'synthetic-purple'},
        ))['result']
        assert imported['originalAssetId'] == asset['id']
        path = f"/projects/{imported['projectId']}"
        project = request(client, 'GET', path)
        obj, = project['scene']['objects']
        assert project['dimensionReviewPending']
        assert project['source']['fileSha256'] == sha256(raw).hexdigest()
        assert project['scene']['originalAssetIds'] == [asset['id']]
        assert obj['geometryReport']['triangles'] == 12
        assert not (obj.get('annotations') or {}).get('faceFilaments')
        texture_id = obj['textureAssetId']
        assert obj['previewAssetId'] == texture_id != asset['id']

        def download(asset_id):
            return client.get(f'/api/v1/assets/{asset_id}').raise_for_status().content

        texture = download(texture_id)
        mesh = download(obj['meshAssetId'])
        assert b'ORIGINAL_IMAGE_METADATA' in raw and b'ORIGINAL_IMAGE_METADATA' not in texture
        selection = {'objectId': obj['objectId'], 'geometryRevision': obj['geometryRevision'], 'kind': 'object'}

        def queue(base, command_id, operation, parameters, selections, *, source='user', expected=202):
            return request(client, 'POST', path + '/operations/preview', expected=expected, json={
                'commandId': command_id, 'projectId': base['id'], 'expectedRevision': base['currentRevision'],
                'source': source, 'operation': operation, 'parameters': parameters, 'selections': selections,
            })

        def apply(result, revision, *, expected=200):
            return request(client, 'POST', path + '/operations/apply', expected=expected, json={
                'previewId': result['previewId'], 'expectedRevision': revision,
            })

        purple = 'purple-pla'
        filament = _run_job(app, client, queue(project, 'swatch', 'upsertFilament', {
            'filamentId': purple, 'color': '#800080', 'material': 'PLA',
        }, []))['result']
        prepared = apply(filament, project['currentRevision'])
        ready = request(client, 'POST', path + '/readiness/dimensions', json={
            'expectedRevision': prepared['currentRevision'], 'reviewedDimensions': True,
        })
        assert not ready['dimensionReviewPending']
        assert [f['id'] for f in ready['scene']['filaments']] == [purple]
        assert not ready['scene']['objects'][0].get('annotations')
        rev = ready['currentRevision']
        params = {'filamentIds': [purple]}

        def map_palette(base, command_id, **kwargs):
            return queue(base, command_id, 'mapTexturePalette', params, [selection], **kwargs)

        history = request(client, 'GET', path + '/history')
        jobs = request(client, 'GET', '/jobs')
        assert map_palette(ready, 'ai-map', source='ai', expected=422)['code'] == 'USER_EDIT_REQUIRED'
        assert request(client, 'GET', '/jobs') == jobs

        result = _run_job(app, client, map_palette(ready, 'user-map'))['result']
        report = {'totalFaces': 12, 'mappedFaces': 12, 'preservedPaintedFaces': 0, 'ambiguousFaces': 0, 'degenerateFaces': 0}
        review = result['paletteReview']
        assert review['texture'] == report
        assert [review[key] for key in ('purgeEstimateG', 'toolChanges', 'timeEstimateSeconds')] == [None, None, None]
        assert result['baseRevision'] == rev and result['stale'] is False
        painted, = result['scene']['objects']
        faces = {f'f:{i}': purple for i in range(12)}
        assert painted['annotations']['faceFilaments'] == faces
        assert painted['annotations']['geometryRevision'] == obj['geometryRevision']
        for key in ('objectId', 'geometryRevision', 'meshAssetId', 'textureAssetId', 'matrix'):
            assert painted[key] == obj[key], key
        preview_id = painted['previewAssetId']
        assert preview_id != texture_id and preview_id in result['artifactIds']
        preview = download(preview_id)
        doc, _ = glb_container(preview)
        assert 'COLOR_0' in doc['meshes'][0]['primitives'][0]['attributes']
        assert request(client, 'GET', path) == ready
        assert request(client, 'GET', path + '/history') == history

        pending = map_palette(ready, 'other-tab-map')
        applied = apply(result, rev)
        assert applied['currentRevision'] == rev + 1 and applied['scene'] == result['scene']
        assert applied['source'] == project['source'] and not applied['dimensionReviewPending']
        stale = _run_job(app, client, pending)['result']
        assert stale['stale'] and stale['baseRevision'] == rev
        for expected_revision in (rev, rev + 1):
            assert apply(stale, expected_revision, expected=409)['code'] == 'STALE_PROJECT_REVISION'
        entries = request(client, 'GET', path + '/history')
        assert entries[1:] == history
        assert (entries[0]['operation']['operation'], entries[0]['operation']['source']) == ('mapTexturePalette', 'user')

        # No prior print annotations or second slot can be responsible for this refusal.
        refusal = request(client, 'POST', path + '/slices', expected=422, json={
            'expectedRevision': rev + 1, 'plate': '1', **slice_profile_ref(profile), 'options': {'acknowledgeGeometryOnly': True},
        })
        assert refusal['code'] == 'UNSUPPORTED_PRINT_ANNOTATIONS'
        assert all(job['kind'] != 'slice' for job in request(client, 'GET', '/jobs'))
        assert request(client, 'GET', path) == applied

        # Leave one painted face and a distinct painted preview so the remap must read the retained texture.
        edit = _run_job(app, client, queue(applied, 'clear-faces', 'paintFaces', {'layer': 'filament', 'clear': True}, [
            selection | {'kind': 'face_set', 'elementIds': list(faces)[1:]},
        ]))['result']
        partly_painted = apply(edit, applied['currentRevision'])
        part, = partly_painted['scene']['objects']
        assert part['annotations']['faceFilaments'] == {'f:0': purple}
        assert part['previewAssetId'] != part['textureAssetId'] == texture_id

        # Change one byte in a valid GLB outside its texture payload to exercise the digest, not PNG parsing.
        blob = app.state.assets.path(workspace, texture_id).resolve()
        assert blob.is_relative_to(settings.state.resolve()) and blob.read_bytes() == texture
        changed = texture.replace(b'"roughnessFactor":0.8', b'"roughnessFactor":0.9', 1)
        assert changed != texture and len(changed) == len(texture)
        try:
            blob.write_bytes(changed)
            failed = _run_job(app, client, map_palette(partly_painted, 'changed-texture'), state='failed')
            assert failed['error']['code'] == 'ASSET_INTEGRITY' and failed['result'] is None
        finally:
            blob.write_bytes(texture)
        remap = _run_job(app, client, map_palette(partly_painted, 'remap'))['result']
        assert remap['paletteReview']['texture'] == report | {'mappedFaces': 11, 'preservedPaintedFaces': 1}
        assert remap['scene']['objects'][0]['annotations']['faceFilaments'] == faces
        assert request(client, 'GET', path) == partly_painted
        assert download(asset['id']) == raw
        assert download(texture_id) == texture
        assert download(preview_id) == preview
        assert download(obj['meshAssetId']) == mesh
    assert not denied.mock_calls
