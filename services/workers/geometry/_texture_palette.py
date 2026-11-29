"""Bounded face-colour suggestions from Studio's own ordered texture preview."""

import io

import numpy as np
from PIL import Image

from ._core import MAX_ANNOTATIONS, GeometryError, need, preview_positions, read_data, rgba
from ._gltf import Buffers, Textures, glb_container, local_document

# Sample the centre and three interior points near the corners. No triangle
# splits, texture filtering, display lighting or sub-face printability claim.
_SAMPLES = np.array([[1 / 3, 1 / 3, 1 / 3], [.6, .2, .2], [.2, .6, .2], [.2, .2, .6]])


def _wrap(coord, mode):
    if mode == 33071:  # CLAMP_TO_EDGE
        return np.clip(coord, 0, 1)
    if mode == 33648:  # MIRRORED_REPEAT
        return 1 - np.abs(coord % 2 - 1)
    return coord % 1  # REPEAT (including the glTF default)


def _embedded_texture(path, mesh):
    # The service resolves this trusted, content-addressed asset from the
    # scene. Don't re-import a provider GLB or resolve any texture reference.
    doc, blob = glb_container(read_data(path, 20 * 1024 * 1024))
    local_document(doc)
    try:
        need(doc['asset'].get('generator') == 'Vocs Geometry' and not doc.get('extensionsUsed'),
             'Texture mapping needs a Studio-derived texture preview')
        item, = doc['meshes']
        prim, = item['primitives']
        material, = doc['materials']
        texture, = doc['textures']
        image, = doc['images']
        sampler, = doc['samplers']
        need(prim.get('mode') == 4 and 'indices' not in prim and prim.get('material') == 0 and
             material['pbrMetallicRoughness']['baseColorTexture'] == {'index': 0} and
             texture == {'source': 0, 'sampler': 0} and image['mimeType'] == 'image/png',
             'Unsupported derived texture structure')
        buffers = Buffers(doc, blob)
        # Apply the importer sampler allowlist without re-encoding the PNG.
        Textures([image], [texture], [sampler], buffers)
        pcomp, pkind, pnorm, positions = buffers.get(prim['attributes']['POSITION'])
        ucomp, ukind, unorm, uv = buffers.get(prim['attributes']['TEXCOORD_0'])
        need((pcomp, pkind, pnorm) == (5126, 'VEC3', False) and np.array_equal(positions, preview_positions(mesh.vertices[mesh.faces])),
             'Texture preview triangle order does not match the selected geometry revision')
        need((ucomp, ukind, unorm) == (5126, 'VEC2', False) and len(uv) == len(positions) and
             np.isfinite(uv).all() and (np.abs(uv) <= 10_000).all(), 'Invalid derived texture coordinates')
        ref = image['bufferView']
        need(type(ref) is int and 0 <= ref < len(buffers.views), 'Invalid derived texture image view')
        start, size, stride = buffers.views[ref]
        need(stride is None and size <= 13 * 1024 * 1024, 'Derived texture image exceeds its byte budget')
    except GeometryError:
        raise
    except (AttributeError, KeyError, IndexError, TypeError, ValueError) as exc:
        raise GeometryError('Invalid derived texture preview') from exc

    try:
        with Image.open(io.BytesIO(blob[start:start + size]), formats=['PNG']) as img:
            need(img.mode == 'RGB' and 0 < img.width <= 2048 and 0 < img.height <= 2048 and
                 not getattr(img, 'is_animated', False), 'Invalid opaque derived texture image')
            pixels = np.array(img)
    except (OSError, SyntaxError, Image.DecompressionBombError) as exc:
        raise GeometryError('Invalid derived texture image') from exc
    return uv.reshape(-1, 3, 2), pixels, sampler


def suggestions(path, mesh, palette, protected):
    """Return {ordered face id: logical ID} and a small coverage report."""
    need(len(mesh.faces) <= MAX_ANNOTATIONS, f'Texture-to-palette accepts at most {MAX_ANNOTATIONS:,} triangles per object')
    uv, pixels, sampler = _embedded_texture(path, mesh)
    sample_uv = _SAMPLES @ uv
    h, w, _ = pixels.shape
    x = np.minimum((_wrap(sample_uv[:, :, 0], sampler.get('wrapS')) * w).astype(int), w - 1)
    y = np.minimum((_wrap(sample_uv[:, :, 1], sampler.get('wrapT')) * h).astype(int), h - 1)
    # The derived GLB uses glTF's top-left image origin; sRGB nearest-colour
    # squared distance is a heuristic, not calibrated filament colour.
    samples = pixels[y, x].astype(np.int32)
    colours = [rgba(item['color']) for item in palette]
    swatches = np.array([[int(c[i:i + 2], 16) for i in (1, 3, 5)] for c in colours], dtype=np.int32)
    d = ((samples[:, :, None, :] - swatches) ** 2).sum(axis=-1)
    best = d.argmin(axis=-1)
    ties = ((d == d.min(axis=-1, keepdims=True)).sum(axis=-1) > 1).any(axis=-1)
    stable = ~ties & (best == best[:, :1]).all(axis=1)
    points = mesh.vertices[mesh.faces]
    nondegenerate = np.linalg.norm(np.cross(points[:, 1] - points[:, 0], points[:, 2] - points[:, 0]), axis=1) > 1e-12
    open_faces = np.ones(len(mesh.faces), dtype=bool)
    for fid in protected:
        open_faces[int(fid[2:])] = False  # validated by Edit.mesh against the same revision
    selected = open_faces & nondegenerate & stable
    result = {f'f:{i}': palette[best[i, 0]]['id'] for i in np.flatnonzero(selected)}
    need(result, 'No unpainted face had an unambiguous palette match; use Paint Faces to assign these areas manually')
    return result, {'totalFaces': len(mesh.faces), 'mappedFaces': len(result), 'preservedPaintedFaces': len(protected),
                    'ambiguousFaces': int((open_faces & nondegenerate & ~stable).sum()),
                    'degenerateFaces': int((open_faces & ~nondegenerate).sum())}
