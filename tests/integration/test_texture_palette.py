"""E07/E08: local texture sampling preserves ordered geometry and explicit paint."""

from copy import deepcopy
from io import BytesIO

import numpy as np
from PIL import Image
import pytest
import trimesh

from services.api.adapters.ai.conversation import _catalogue
from services.workers.geometry import GeometryError, edit_scene, operations, validate_slice_scene, write_3mf
from services.workers.geometry._core import MAX_ANNOTATIONS, Mesh, pack_glb
from services.workers.geometry._gltf import glb_container
from services.workers.geometry._texture_palette import suggestions
from test_geometry_edits import Harness, select

PALETTE = [('red', '#FF0000'), ('blue', '#0000FF')]
PARAMS = {'filamentIds': ['red', 'blue']}
EXPECTED = {'f:0': 'red', 'f:1': 'blue', **{f'f:{i}': 'red' for i in range(4, 12)}}


def striped_glb():
    # Repeated position corners intentionally carry different UVs. Top and
    # bottom differ, and the right half is equidistant from the two swatches.
    box = trimesh.creation.box(extents=[.024, .016, .010])
    positions = box.vertices[box.faces].reshape(-1, 3).astype('<f4')
    uv = np.tile([.15, .15], (12, 3, 1)).astype('<f4')
    uv[1, :, 1] = .85
    uv[2, :, 1] = [.1, .9, .9]
    uv[3, :, 0] = .85
    uv[4, :, 0] = 1.15  # default wrap (REPEAT)
    uv[5, :, 1] = -.85
    pixels = np.full((4, 4, 3), [128, 0, 128], dtype=np.uint8)
    pixels[:2, :2] = [255, 0, 0]
    pixels[2:, :2] = [0, 0, 255]
    buf = BytesIO()
    Image.fromarray(pixels).save(buf, format='PNG')
    chunks = [positions.tobytes(), uv.tobytes(), buf.getvalue()]
    views, size = [], 0
    for chunk in chunks:
        views.append({'buffer': 0, 'byteOffset': size, 'byteLength': len(chunk)})
        size += len(chunk)
    doc = {'asset': {'version': '2.0'}, 'scene': 0, 'scenes': [{'nodes': [0]}], 'nodes': [{'mesh': 0}],
           'meshes': [{'primitives': [{'attributes': {'POSITION': 0, 'TEXCOORD_0': 1}, 'material': 0}]}],
           'materials': [{'pbrMetallicRoughness': {'baseColorTexture': {'index': 0}}}],
           'textures': [{'source': 0}], 'images': [{'bufferView': 2, 'mimeType': 'image/png'}],
           'accessors': [{'bufferView': i, 'componentType': 5126, 'count': len(positions), 'type': kind}
                         for i, kind in enumerate(('VEC3', 'VEC2'))],
           'buffers': [{'byteLength': size}], 'bufferViews': views}
    return pack_glb(doc, b''.join(chunks))


@pytest.fixture
def prepared(tmp_path):
    path = tmp_path / 'two-colours.glb'
    source = striped_glb()
    path.write_bytes(source)
    h = Harness(tmp_path)
    scene = h.import_file(path)
    scene['filaments'] = [{'id': fid, 'material': 'PLA', 'color': rgb} for fid, rgb in PALETTE]
    return h, scene, path, source


def test_sampled_texture_preserves_face_order_under_placement_and_undoable_topology(prepared, tmp_path):
    h, scene, path, source = prepared
    obj, = scene['objects']
    tex_bytes = h.assets[obj['textureAssetId']].read_bytes()
    mesh = h.assets[obj['meshAssetId']].read_bytes()
    pick = select(obj)
    moved = h.edit(scene, 'scale', {'factors': [2, 1, 1.5]}, [pick])
    moved = h.edit(moved, 'mirror', {'axis': 'y'}, [pick])
    moved = h.edit(moved, 'move', {'offset': [125, 120, 15]}, [pick])
    committed = deepcopy(moved)
    result = h.edit(moved, 'mapTexturePalette', PARAMS, [pick])
    again = h.edit(moved, 'mapTexturePalette', PARAMS, [pick])
    assert moved == committed and result == again
    mapped, = result['objects']
    assert (mapped['meshAssetId'], mapped['geometryRevision'], mapped['textureAssetId']) == (
        obj['meshAssetId'], obj['geometryRevision'], obj['textureAssetId'])
    assert mapped['matrix'] == moved['objects'][0]['matrix']
    assert mapped['annotations'] == {'geometryRevision': obj['geometryRevision'], 'faceFilaments': EXPECTED}
    assert 'annotations' not in obj and 'filamentId' not in mapped
    assert result['paletteReview'] == {
        'slots': [{'filamentId': 'red', 'assignments': 9}, {'filamentId': 'blue', 'assignments': 1}],
        'materialChanges': [], 'texture': {'totalFaces': 12, 'mappedFaces': 10, 'preservedPaintedFaces': 0,
                                           'ambiguousFaces': 2, 'degenerateFaces': 0},
        'purgeEstimateG': None, 'toolChanges': None, 'timeEstimateSeconds': None,
    }
    flat, _ = glb_container(h.assets[mapped['previewAssetId']].read_bytes())
    attrs = flat['meshes'][0]['primitives'][0]['attributes']
    assert 'COLOR_0' in attrs and 'TEXCOORD_0' not in attrs
    assert path.read_bytes() == source
    assert h.assets[obj['textureAssetId']].read_bytes() == tex_bytes
    assert h.assets[obj['meshAssetId']].read_bytes() == mesh
    with pytest.raises(GeometryError, match='cannot apply'):
        validate_slice_scene(result)

    exported = tmp_path / 'mapped.3mf'
    write_3mf(result, h.assets, exported)
    imported, = h.import_file(exported)['objects']
    assert imported['annotations']['faceFilaments'] == EXPECTED
    cut = h.edit(result, 'planeCut', {'normal': [0, 0, 1], 'point': [125, 120, 15]}, [pick])
    assert all('textureAssetId' not in item for item in cut['objects'])
    assert not any(o.get('annotations', {}).get('faceFilaments') for o in cut['objects'])
    assert f"{obj['objectId']}:texture" in cut['invalidated']
    assert f"{obj['objectId']}:faceFilaments" in cut['invalidated']


def test_keeps_manual_paint_and_requires_selected_materials(prepared):
    h, scene, _, _ = prepared
    obj = scene['objects'][0]
    fixed = h.edit(scene, 'paintFaces', {'layer': 'filament', 'filamentId': 'blue'}, [select(obj, 'face_set', ['f:0'])])
    with pytest.raises(GeometryError, match='existing assignments'):
        h.edit(fixed, 'mapTexturePalette', {'filamentIds': ['red']}, [select(obj)])
    result = h.edit(fixed, 'mapTexturePalette', PARAMS, [select(obj)])
    assert result['objects'][0]['annotations']['faceFilaments'] == {**EXPECTED, 'f:0': 'blue'}
    assert result['paletteReview']['texture']['preservedPaintedFaces'] == 1
    assert result['paletteReview']['texture']['mappedFaces'] == 9
    fixed['filaments'][1]['material'] = 'PETG'
    with pytest.raises(GeometryError, match='one known material family'):
        h.edit(fixed, 'mapTexturePalette', PARAMS, [select(obj)])


@pytest.mark.parametrize('order', ['face', 'corner'])
def test_same_count_reordered_position_bytes_fail_closed(prepared, order):
    h, scene, _, _ = prepared
    obj, = scene['objects']
    path = h.assets[obj['textureAssetId']]
    doc, data = glb_container(path.read_bytes())
    raw = bytearray(data)
    chunk = 36 if order == 'face' else 12
    start = doc['bufferViews'][0]['byteOffset']
    middle, end = start + chunk, start + 2 * chunk
    raw[start:end] = raw[middle:end] + raw[start:middle]
    path.write_bytes(pack_glb(doc, bytes(raw)))  # intentionally corrupt only synthetic scratch
    with pytest.raises(GeometryError, match='triangle order'):
        h.edit(scene, 'mapTexturePalette', PARAMS, [select(obj)])


def test_never_auto_maps_on_import_or_through_conversation(prepared):
    h, scene, _, _ = prepared
    obj, = scene['objects']
    assert obj['previewAssetId'] == obj['textureAssetId'] and not obj.get('annotations')
    assert 'mapTexturePalette' not in _catalogue([{'kind': 'mesh'}], operations)
    with pytest.raises(GeometryError, match='direct user edit'):
        edit_scene(scene, {'operation': 'mapTexturePalette', 'source': 'ai', 'selections': [select(obj)],
                           'parameters': PARAMS}, h.assets, h.work / 'blocked-ai')
    with pytest.raises(GeometryError, match='Duplicate'):
        h.edit(scene, 'mapTexturePalette', {'filamentIds': ['red', 'red']}, [select(obj)])
    h.assets.pop(obj['textureAssetId'])
    with pytest.raises(GeometryError, match='retained embedded display texture'):
        h.edit(scene, 'mapTexturePalette', PARAMS, [select(obj)])


def test_triangle_budget_is_checked_before_decoding(tmp_path):
    vertices = np.array([[0, 0, 0], [1, 0, 0], [0, 1, 0]])
    mesh = Mesh.make(vertices, np.tile([0, 1, 2], (MAX_ANNOTATIONS + 1, 1)))
    # The GLB does not exist; the operation must refuse on the cheaper face bound first.
    with pytest.raises(GeometryError, match='at most 30,000 triangles'):
        suggestions(tmp_path / 'missing.glb', mesh, [{'id': 'red', 'color': '#FF0000'}], {})
