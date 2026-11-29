"""E07/T06: logical filament is assigned to a saved part occurrence, not a mesh resource."""

import io
from hashlib import sha256
from pathlib import Path
from unittest.mock import Mock
from xml.etree import ElementTree as ET
from zipfile import ZIP_STORED, ZipFile

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, request, slice_profile_ref

from services.api.adapters import slicers
from services.api.adapters.sources import egress
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.domain import slice_integration
from services.api.settings import Settings
from services.workers.geometry._gltf import glb_container

FIXTURE = Path(__file__).resolve().parents[1] / 'fixtures' / 'part-assignment.3mf'
NS = {'c': 'http://schemas.microsoft.com/3dmanufacturing/core/2015/02'}
MODEL = '3D/3dmodel.model'
OPC_MEMBERS = {'[Content_Types].xml', '_rels/.rels', MODEL}


@pytest.fixture
def studio(tmp_path, monkeypatch):
    # Only geometry worker jobs are driven. No installed profile discovery, native
    # slicing, printer runtime, or external transport participates in these tests.
    def unexpected(*args, **kwargs):
        pytest.fail('Part assignment must not reach the native slicer')

    monkeypatch.setattr('services.api.app._slicer_config', lambda cfg: cfg.slicers)
    monkeypatch.setattr(slicers, 'profiles', unexpected)
    monkeypatch.setattr(slice_integration, 'compute', unexpected)
    denied = Mock(spec_set=[])
    monkeypatch.setattr(egress, '_default_transport', denied)
    app = create_app(Settings(tmp_path / 'state', simulator=True), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        assert client.get('/api/v1/projects').status_code == 401
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        yield app, client
    assert not denied.mock_calls


def _run(studio, queued, *, state='completed'):
    app, client = studio
    jobs = app.state.studio.jobs
    assert queued['state'] == 'queued'
    row = jobs._claim()
    assert row and (row['id'], row['kind']) == (queued['id'], queued['kind'])
    jobs._execute(row)  # Actual job finalization and supervised runner subprocess.
    done = request(client, 'GET', f"/jobs/{queued['id']}")
    assert done['state'] == state and done['attempts'] == 1, done
    return done


def _import(studio, raw, filename=FIXTURE.name):
    _, client = studio
    queued = request(client, 'POST', '/imports', expected=202, files={'file': (filename, raw, 'model/3mf')})
    result = _run(studio, queued)['result']
    return request(client, 'GET', _path(result['projectId'])), result['originalAssetId']


def _path(project_id):
    return f'/projects/{project_id}'


def _selection(part):
    return {'objectId': part['objectId'], 'geometryRevision': part['geometryRevision'],
            'kind': 'part', 'elementIds': [part['partId']]}


def _preview(client, project, command, selection, filament, *, expected=202):
    return request(client, 'POST', _path(project['id']) + '/operations/preview', expected=expected, json={
        'commandId': command, 'projectId': project['id'], 'expectedRevision': project['currentRevision'],
        'source': 'user', 'operation': 'assignFilament', 'parameters': {'filamentId': filament}, 'selections': [selection],
    })


def _apply(client, project, draft_id, *, expected=200):
    return request(client, 'POST', _path(project['id']) + '/operations/apply', expected=expected, json={
        'previewId': draft_id, 'expectedRevision': project['currentRevision'],
    })


def _asset(client, asset_id):
    return client.get(f'/api/v1/assets/{asset_id}').raise_for_status().content


def _occurrences(scene):
    by_id = {obj['objectId']: obj for obj in scene['objects']}
    result = {}
    for plate in scene['plates']:
        for oid in plate['objectIds']:
            obj = by_id[oid]
            assembly = obj['assembly']
            key = (plate['id'], tuple(assembly['rootMatrix']), tuple(step['index'] for step in assembly['path']))
            assert key not in result
            result[key] = obj
    assert len(result) == len(by_id)
    return result


def _core_occurrences(archive):
    """Read Core references directly, without the studio's private metadata."""
    model = ET.fromstring(archive.read(MODEL))
    resources = {res.attrib['id']: res for res in model.findall('c:resources/*', NS)}

    def resolve(edge):
        return resources[edge.attrib['objectid']]

    result = {}
    for item in model.findall('c:build/c:item', NS):
        root = resolve(item)
        carrier_ref, = root.findall('c:components/c:component', NS)
        carrier = resolve(carrier_ref)
        assert (root.attrib['name'], carrier.attrib['name']) == ('Panel assembly', 'Carrier')
        leaves = carrier.findall('c:components/c:component', NS)
        assert len(leaves) == 2
        for edge in leaves:
            leaf = resolve(edge)
            assert leaf.attrib['name'] == 'Insert'
            assert len(leaf.findall('c:mesh/c:triangles/c:triangle', NS)) == 12
            palette = resources[leaf.attrib['pid']].findall('c:base', NS)
            index = int(leaf.attrib['pindex'])
            assert 0 <= index < len(palette)
            key = tuple(tuple(map(float, ref.attrib['transform'].split())) for ref in (item, carrier_ref, edge))
            assert key not in result
            result[key] = (root.attrib['id'], leaf.attrib['id'], palette[index].attrib['name'])
    return result


def _preview_mesh(client, obj, swatch):
    doc, mesh_bytes = glb_container(_asset(client, obj['previewAssetId']))
    primitive, = doc['meshes'][0]['primitives']
    pbr = doc['materials'][primitive['material']]['pbrMetallicRoughness']
    rgb = [int(swatch[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    linear = [c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in rgb]
    assert pbr['baseColorFactor'] == pytest.approx([*linear, 1])
    return mesh_bytes


def test_part_assignment_changes_one_occurrence_and_round_trips(studio):
    _, client = studio
    raw = FIXTURE.read_bytes()
    with ZipFile(io.BytesIO(raw)) as archive:
        assert set(archive.namelist()) == OPC_MEMBERS | {'Metadata/model_settings.config'}
        assert all(info.compress_type == ZIP_STORED for info in archive.infolist())
        original_core = _core_occurrences(archive)
    assert len(original_core) == 6
    assert len(set(original_core.values())) == 1  # One root and one mesh resource reused throughout.
    assert {value[2] for value in original_core.values()} == {'Red PLA'}

    imported, original_id = _import(studio, raw)
    path = _path(imported['id'])
    scene = imported['scene']
    red, blue = scene['filaments']
    assert [(f['name'], f['material'], f['color']) for f in (red, blue)] == [
        ('Red PLA', 'PLA', '#D32F2F'), ('Blue PLA', 'PLA', '#1565C0'),
    ]
    assert [(plate['id'], len(plate['objectIds'])) for plate in scene['plates']] == [('1', 4), ('2', 2)]
    parts = list(_occurrences(scene).values())
    assert len({p['partId'] for p in parts}) == 6
    assert len({p['meshAssetId'] for p in parts}) == 1
    for index, part in enumerate(parts):
        assembly = part['assembly']
        assert (assembly['rootName'], part['name'], part['filamentId']) == ('Panel assembly', 'Insert', red['id'])
        assert [(step['index'], step['name']) for step in assembly['path']] == [(0, 'Carrier'), (index % 2, 'Insert')]
    assert [tuple(p['matrix'][i] for i in (3, 7, 11)) for p in parts] == [
        (28, 39, 0), (70, 39, 0), (104, 39, 0), (146, 39, 0), (28, 95, 0), (70, 95, 0),
    ]
    target = parts[1]  # Second child, first build, Plate 1.
    target_id = target['objectId']
    mesh = _asset(client, target['meshAssetId'])
    assert sha256(mesh).hexdigest() == target['geometryRevision']

    # Give the selected occurrence a real revision-bound annotation without
    # embedding any paint or slicer configuration in the shared browser fixture.
    seed = request(client, 'POST', path + '/operations/preview', expected=202, json={
        'commandId': 'seed-seam', 'projectId': imported['id'], 'expectedRevision': imported['currentRevision'],
        'source': 'user', 'operation': 'paintFaces', 'parameters': {'layer': 'seam', 'value': 'block'},
        'selections': [_selection(target) | {'kind': 'face_set', 'elementIds': ['f:2']}],
    })
    _run(studio, seed)
    before = _apply(client, imported, seed['id'])
    history = request(client, 'GET', path + '/history')
    baseline = {p['objectId']: p for p in before['scene']['objects']}
    selected = baseline[target_id]
    assert selected['annotations'] == {'geometryRevision': target['geometryRevision'], 'seam': {'f:2': 'block'}}

    selection = _selection(selected)
    queued = _preview(client, before, 'assign-one-part', selection, blue['id'])
    draft = _run(studio, queued)['result']
    assert draft['baseRevision'] == before['currentRevision'] and not draft['stale']
    assert [(c['objectId'], c['change']) for c in draft['changes']] == [(target_id, 'updated')]
    assert draft['invalidated'] == []
    assert request(client, 'GET', path) == before
    assert request(client, 'GET', path + '/history') == history
    edited = {p['objectId']: p for p in draft['scene']['objects']}
    assert edited.keys() == baseline.keys()
    changed = edited[target_id]
    assert changed['previewAssetId'] != selected['previewAssetId']
    assert draft['artifactIds'] == [changed['previewAssetId']]
    assert edited == baseline | {target_id: selected | {'filamentId': blue['id'], 'previewAssetId': changed['previewAssetId']}}
    assert _preview_mesh(client, changed, blue['color']) == _preview_mesh(client, selected, red['color'])
    for key in ('plates', 'filaments', 'originalAssetIds'):
        assert draft['scene'][key] == before['scene'][key]

    applied = _apply(client, before, queued['id'])
    assert applied['currentRevision'] == before['currentRevision'] + 1
    assert applied['scene'] == draft['scene']
    head, *prior = request(client, 'GET', path + '/history')
    assert prior == history and head['parent'] == before['currentRevision']
    assert head['operation']['operation'] == 'assignFilament' and head['operation']['selections'] == [selection]

    exported = _run(studio, request(client, 'POST', '/exports', expected=202, json={
        'format': '3mf', 'projectId': applied['id'], 'revision': applied['currentRevision'],
    }))['result']
    derived = _asset(client, exported['assetId'])
    assert derived != raw and sha256(derived).hexdigest() == exported['sha256']
    with ZipFile(io.BytesIO(derived)) as archive:
        assert set(archive.namelist()) == OPC_MEMBERS | {'Metadata/vocs.geometry.v1.json'}
        derived_core = _core_occurrences(archive)
    assert derived_core.keys() == original_core.keys()
    target_core = list(original_core)[1]
    for key, (_, resource, swatch) in derived_core.items():
        assert swatch == ('Blue PLA' if key == target_core else 'Red PLA')
        if key != target_core:
            assert resource != derived_core[target_core][1]

    reimported, imported_export_id = _import(studio, derived, exported['filename'])
    assert reimported['id'] != applied['id']
    assert reimported['scene']['originalAssetIds'] == [imported_export_id]
    assert reimported['scene']['filaments'] == applied['scene']['filaments']
    expected_parts = _occurrences(applied['scene'])
    round_trip = _occurrences(reimported['scene'])
    assert round_trip.keys() == expected_parts.keys()
    for key, restored in round_trip.items():
        expected = expected_parts[key]
        for field in ('name', 'matrix', 'bounds', 'dimensions', 'geometryRevision', 'annotations', 'filamentId'):
            assert restored.get(field) == expected.get(field), (key, field)
        assert restored['assembly']['path'] == expected['assembly']['path']

    original, = request(client, 'GET', path + '/originals')['items']
    assert original['assetId'] == original_id and original['kind'] == 'original'
    assert original['sha256'] == sha256(raw).hexdigest()
    assert _asset(client, original_id) == raw == FIXTURE.read_bytes()
    assert _asset(client, selected['meshAssetId']) == mesh
    assert request(client, 'GET', path) == applied


def test_part_assignment_refuses_wrong_or_stale_binding(studio):
    app, client = studio
    project, _ = _import(studio, FIXTURE.read_bytes())
    path = _path(project['id'])
    history = request(client, 'GET', path + '/history')
    sibling, target, *_ = project['scene']['objects']
    blue = next(f['id'] for f in project['scene']['filaments'] if f['name'] == 'Blue PLA')
    assert sibling['assembly']['buildKey'] == target['assembly']['buildKey']
    assert (sibling['name'], sibling['geometryRevision']) == (target['name'], target['geometryRevision'])
    assert sibling['partId'] != target['partId']
    selection = _selection(target)

    forged = selection | {'elementIds': [sibling['partId']]}
    failed = _run(studio, _preview(client, project, 'wrong-part', forged, blue), state='failed')
    assert failed['error']['code'] == 'GEOMETRY_INVALID' and 'Part does not match' in failed['error']['message']
    assert failed['result'] is None
    with app.state.db.read() as conn:
        row = conn.execute('SELECT scene,result,applied_revision FROM edit_previews WHERE id=?', (failed['id'],)).fetchone()
        assert tuple(row) == (None, None, None)  # A failed job receipt, not an applicable edit.
    assert _apply(client, project, failed['id'], expected=409)['code'] == 'PREVIEW_NOT_READY'

    jobs = request(client, 'GET', '/jobs')
    wrong_digest = ('0' if target['geometryRevision'][0] != '0' else '1') + target['geometryRevision'][1:]
    stale = selection | {'geometryRevision': wrong_digest}
    assert _preview(client, project, 'stale-geometry', stale, blue, expected=409)['code'] == 'STALE_SELECTION'
    assert request(client, 'GET', '/jobs') == jobs  # Stale geometry is refused before enqueue.
    assert request(client, 'GET', path) == project
    assert request(client, 'GET', path + '/history') == history

    # Two valid drafts on the same base: applying one must not rebase the other,
    # even though both placements and geometry digests remain current.
    other = _run(studio, _preview(client, project, 'other-tab', _selection(sibling), blue))['result']
    assert not other['stale']
    winner = _run(studio, _preview(client, project, 'winner', selection, blue))['result']
    applied = _apply(client, project, winner['previewId'])
    assert applied['currentRevision'] == project['currentRevision'] + 1
    assert request(client, 'GET', f"/jobs/{other['previewId']}")['result']['stale']
    jobs = request(client, 'GET', '/jobs')
    assert _preview(client, project, 'stale-project', selection, blue, expected=409)['code'] == 'STALE_PROJECT_REVISION'
    for revision_view in (project, applied):
        assert _apply(client, revision_view, other['previewId'], expected=409)['code'] == 'STALE_PROJECT_REVISION'
    assert request(client, 'GET', '/jobs') == jobs
    assert request(client, 'GET', path) == applied
    head, *prior = request(client, 'GET', path + '/history')
    assert prior == history and head['operation']['commandId'] == 'winner'


def test_part_assignment_does_not_enable_mixed_plate_slicing(studio, monkeypatch):
    _, client = studio
    profile = {'id': 'fixture-pla', 'engine': 'bambu', 'variant': 'fixture-only', 'profileHash': 'b' * 64, 'material': 'PLA'}
    monkeypatch.setattr(slicers, 'profiles', lambda _: [profile])
    before, _ = _import(studio, FIXTURE.read_bytes())
    target = before['scene']['objects'][1]
    red, blue = before['scene']['filaments']
    draft = _run(studio, _preview(client, before, 'assign-mixed', _selection(target), blue['id']))['result']
    applied = _apply(client, before, draft['previewId'])
    assert not any(p.get('annotations') for p in applied['scene']['objects'])
    options = {'acknowledgeGeometryOnly': True}
    # Positive validation control only; never queue or run a real slice.
    assert slice_integration.validate_selection(applied['scene'], '2', profile, options)['projectFilamentId'] == red['id']
    jobs = request(client, 'GET', '/jobs')
    refused = request(client, 'POST', _path(applied['id']) + '/slices', expected=422, json={
        'expectedRevision': applied['currentRevision'], 'plate': '1', **slice_profile_ref(profile), 'options': options,
    })
    assert refused['code'] == 'MULTI_MATERIAL_UNVERIFIED'
    assert request(client, 'GET', '/jobs') == jobs
    assert all(job['kind'] != 'slice' for job in jobs)
    assert request(client, 'GET', _path(applied['id'])) == applied
