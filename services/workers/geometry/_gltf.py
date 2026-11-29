"""Read the embedded, static triangle subset of binary glTF 2.0.

This intentionally does not use an importer with a URI resolver.
"""

from __future__ import annotations

import base64
import binascii
import io
import math
import struct

import numpy as np

from ._core import (
    MAX_ANNOTATIONS, MAX_FACES, MAX_INPUT, MAX_OBJECTS, MAX_SCENE_FACES,
    Artifacts, DisplayTexture, GeometryError, Mesh, finding, json_bytes, label, make_scene, matrix, need, new_object, read_json, vector,
)

# glTF to project: +Y up -> +Z up, preserve right handedness, metres -> millimetres.
BASIS = np.array([[1000, 0, 0, 0], [0, 0, -1000, 0], [0, 1000, 0, 0], [0, 0, 0, 1]], dtype=float)
BASIS_INV = np.linalg.inv(BASIS)
COMPONENTS = {5120: "i1", 5121: "u1", 5122: "<i2", 5123: "<u2", 5125: "<u4", 5126: "<f4"}
WIDTH = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}


def integer(value, what: str, minimum: int, maximum: int) -> int:
    need(type(value) is int and minimum <= value <= maximum, f"Invalid glTF {what}")
    return value


def list_field(doc: dict, name: str, limit: int) -> list:
    arr = doc.get(name, [])
    need(isinstance(arr, list) and len(arr) <= limit, f"Invalid or oversized glTF {name}")
    return arr


def arr_ref(array: list, i, what: str):
    return array[integer(i, f"{what} reference", 0, len(array) - 1)]


def glb_container(data: bytes) -> tuple[dict, bytes]:
    need(len(data) >= 20 and struct.unpack_from("<4sII", data) == (b"glTF", 2, len(data)), "Invalid GLB v2 header")
    pos = 12
    chunks = []
    while pos < len(data):
        need(pos + 8 <= len(data) and len(chunks) < 2, "Unexpected GLB chunk")
        size, kind = struct.unpack_from("<I4s", data, pos)
        pos += 8
        need(size > 0 and size % 4 == 0 and pos + size <= len(data), "Invalid GLB chunk length")
        chunks.append((kind, data[pos:pos + size]))
        pos += size
    need(chunks[0][0] == b"JSON" and len(chunks[0][1]) <= 4 * 1024 * 1024, "Missing or oversized GLB JSON chunk")
    doc = read_json(chunks[0][1], "GLB JSON")
    need(len(chunks) == 2 and chunks[1][0] == b"BIN\0", "GLB must have an embedded BIN chunk")
    return doc, chunks[1][1]


def local_document(doc: dict) -> None:
    need(isinstance(doc, dict) and isinstance(doc.get("asset"), dict)
         and doc["asset"].get("version") == "2.0", "Unsupported glTF asset version")
    todo = [(doc, 0)]
    seen = 0
    while todo:
        entry, depth = todo.pop()
        seen += 1
        need(seen <= 600_000 and depth <= 48, "glTF JSON exceeds structural limits")
        if isinstance(entry, dict):
            need(not any(k.lower() == "uri" for k in entry), "External glTF URI references are not supported")
            todo.extend((value, depth + 1) for value in entry.values())
        elif isinstance(entry, list):
            todo.extend((value, depth + 1) for value in entry)
        elif isinstance(entry, float):
            need(math.isfinite(entry), "Non-finite glTF JSON number")


def embedded_data(uri, allowed: set[str], maximum: int) -> tuple[str, bytes]:
    need(isinstance(uri, str), "glTF requires an embedded data URI")
    comma = uri.find(",", 0, 80)
    tag = uri[:comma] if comma != -1 else ""
    need(tag.startswith("data:") and tag.endswith(";base64") and tag[5:-7] in allowed,
         "glTF requires allowlisted inline base64 data; external paths and URLs are not supported")
    need(0 < len(uri) - comma - 1 <= ((maximum + 2) // 3) * 4, "Embedded glTF data exceeds its byte limit")
    try:
        raw = base64.b64decode(uri[comma + 1:], validate=True)
    except (ValueError, binascii.Error) as exc:
        raise GeometryError("Invalid base64 glTF data") from exc
    need(0 < len(raw) <= maximum, "Embedded glTF data exceeds its byte limit or is empty")
    return tag[5:-7], raw


def gltf_container(data: bytes) -> tuple[dict, bytes]:
    doc = read_json(data, "glTF JSON")
    need(isinstance(doc, dict), "Invalid glTF JSON root")
    buffers = list_field(doc, "buffers", 1)
    need(len(buffers) == 1 and isinstance(buffers[0], dict), "glTF requires exactly one embedded buffer")
    record = buffers[0]
    declared = integer(record.get("byteLength"), "buffer byteLength", 1, MAX_INPUT)
    _, base = embedded_data(record.pop("uri", None), {"application/octet-stream", "application/gltf-buffer"}, declared)
    need(len(base) == declared, "Embedded glTF buffer byteLength does not match its data")
    chunks = [base]
    size = declared
    views = list_field(doc, "bufferViews", 4096)
    doc["bufferViews"] = views
    for view in views:
        need(isinstance(view, dict), "Invalid glTF buffer view")
        start = integer(view.get("byteOffset", 0), "view offset", 0, declared)
        integer(view.get("byteLength"), "view length", 1, declared - start)
    for img in list_field(doc, "images", 256):
        need(isinstance(img, dict), "Invalid glTF image")
        if "uri" not in img:
            continue
        need("bufferView" not in img, "glTF image cannot mix data URI and buffer view")
        mime, src = embedded_data(img.pop("uri"), {"image/png", "image/jpeg"}, 8 * 1024 * 1024)
        need(img.get("mimeType", mime) == mime, "glTF image MIME does not match its data URI")
        padding = b"\0" * (-size % 4)
        size += len(padding)
        need(size + len(src) <= MAX_INPUT and len(views) < 4096, "Embedded glTF data exceeds aggregate limits")
        img.update(mimeType=mime, bufferView=len(views))
        views.append({"buffer": 0, "byteOffset": size, "byteLength": len(src)})
        chunks.extend((padding, src))
        size += len(src)
    record["byteLength"] = size
    local_document(doc)
    need(len(json_bytes(doc)) <= 4 * 1024 * 1024, "glTF JSON metadata exceeds limit")
    return doc, b"".join(chunks)


class Buffers:
    def __init__(self, doc: dict, blob: bytes):
        buffers = list_field(doc, "buffers", 1)
        need(len(buffers) == 1 and isinstance(buffers[0], dict), "GLB requires a single embedded buffer")
        n = integer(buffers[0].get("byteLength"), "buffer byteLength", 1, len(blob))
        need(0 <= len(blob) - n <= 3, "GLB binary size does not match its buffer")
        self.blob = blob
        self.views = []
        for view in list_field(doc, "bufferViews", 4096):
            need(isinstance(view, dict) and type(view.get("buffer")) is int and view["buffer"] == 0,
                 "Invalid glTF buffer view")
            start = integer(view.get("byteOffset", 0), "view offset", 0, n)
            size = integer(view.get("byteLength"), "view length", 1, n - start)
            stride = None
            if "byteStride" in view:
                stride = integer(view["byteStride"], "byteStride", 4, 252)
                need(stride % 4 == 0, "Unaligned glTF stride")
            self.views.append((start, size, stride))
        self.accessors = []
        for item in list_field(doc, "accessors", 8192):
            need(isinstance(item, dict) and "sparse" not in item, "Sparse glTF accessors are unsupported")
            start, length, stride = arr_ref(self.views, item.get("bufferView"), "bufferView")
            component, shape = item.get("componentType"), item.get("type")
            need(type(component) is int and component in COMPONENTS and isinstance(shape, str) and shape in WIDTH,
                 "Unsupported glTF accessor element type")
            typ, width = np.dtype(COMPONENTS[component]), WIDTH[shape]
            count = integer(item.get("count"), "accessor count", 1, MAX_FACES * 3)
            offset = integer(item.get("byteOffset", 0), "accessor offset", 0, length)
            normalized = item.get("normalized", False)
            need(type(normalized) is bool and (not normalized or component in (5120, 5121, 5122, 5123)),
                 "Invalid glTF normalized accessor")
            packed = width * typ.itemsize
            stride = stride or packed
            need(stride >= packed and offset % typ.itemsize == (start + offset) % typ.itemsize == 0
                 and offset + (count - 1) * stride + packed <= length, "glTF accessor exceeds view bounds or alignment")
            self.accessors.append((component, shape, normalized, count, width, typ, start + offset, stride))

    def get(self, index: int) -> tuple[int, str, bool, np.ndarray]:
        component, shape, normalized, count, width, typ, start, stride = arr_ref(self.accessors, index, "accessor")
        return (component, shape, normalized,
                np.ndarray((count, width), dtype=typ, buffer=self.blob, offset=start, strides=(stride, typ.itemsize)))


class Textures:
    """Sanitize only core base-colour PNG/JPEG, with a separate decode budget."""

    def __init__(self, images, textures, samplers, buffers):
        self.images, self.textures, self.samplers, self.buffers = images, textures, samplers, buffers
        self.cache = {}
        self.pixel_budget = 16_777_216
        self.used = set()
        for sampler in samplers:
            need(isinstance(sampler, dict), "Invalid glTF sampler")
            for key, options in (("magFilter", (9728, 9729)), ("minFilter", (9728, 9729, 9984, 9985, 9986, 9987)),
                                 ("wrapS", (33071, 33648, 10497)), ("wrapT", (33071, 33648, 10497))):
                if key in sampler:
                    need(type(sampler[key]) is int and sampler[key] in options, "Invalid glTF sampler option")

    def image(self, index: int) -> bytes | None:
        if index in self.cache:
            return self.cache[index]
        item = arr_ref(self.images, index, "embedded image")
        fmt = {"image/png": "PNG", "image/jpeg": "JPEG"}.get(item["mimeType"])
        start, size, stride = arr_ref(self.buffers.views, item["bufferView"], "image view")
        if not fmt:
            return None
        need(stride is None and size <= 8 * 1024 * 1024, "Embedded glTF image exceeds byte limits or uses a strided view")
        from PIL import Image

        out = io.BytesIO()
        try:
            with Image.open(io.BytesIO(self.buffers.blob[start:start + size]), formats=[fmt]) as img:
                w, h = img.size
                need(0 < w <= 2048 and 0 < h <= 2048 and w * h <= self.pixel_budget and not getattr(img, "is_animated", False),
                     "Embedded glTF image exceeds pixel limits or is animated")
                self.pixel_budget -= w * h
                # Recreate from pixels instead of exposing source bitstreams/metadata.
                rgb = img.convert("RGB")
                Image.frombytes("RGB", img.size, rgb.tobytes()).save(out, format="PNG", compress_level=6)
        except (OSError, SyntaxError, Image.DecompressionBombError) as exc:
            raise GeometryError("Invalid embedded GLB texture image") from exc
        self.cache[index] = out.getvalue()
        return self.cache[index]

    def binding(self, binding: dict | None, attrs: dict, faces: np.ndarray) -> DisplayTexture | None:
        if binding is None or binding.get("extensions"):
            return None
        ix = binding["index"]
        tex = self.textures[ix]
        if "source" not in tex:
            # Optional extension-only encodings are not decoded.
            return None
        coord = integer(binding.get("texCoord", 0), "texture coordinate set", 0, 15)
        need(f"TEXCOORD_{coord}" in attrs, "glTF base-colour texture has no assigned coordinates")
        component, shape, normalized, uv = self.buffers.get(attrs[f"TEXCOORD_{coord}"])
        need(shape == "VEC2" and (component == 5126 or (normalized and component in (5121, 5123))),
             "Invalid glTF texture coordinate accessor")
        corners = uv[faces].astype("<f4")
        if normalized:
            corners /= np.iinfo(uv.dtype).max
        need(np.isfinite(corners).all() and (np.abs(corners) <= 10_000).all(), "Invalid or out-of-range glTF texture coordinates")
        png = self.image(tex["source"])
        if png is None:
            return None
        self.used.add(tex["source"])
        sampler = self.samplers[tex["sampler"]] if "sampler" in tex else {}
        return DisplayTexture(png, corners, {k: sampler[k] for k in ("magFilter", "minFilter", "wrapS", "wrapT") if k in sampler})


def rgba_linear(values: np.ndarray) -> np.ndarray:
    rgb = np.where(values[:, :3] <= 0.0031308, 12.92 * values[:, :3],
                   1.055 * values[:, :3] ** (1 / 2.4) - 0.055)
    alpha = values[:, 3] if values.shape[1] == 4 else np.ones(len(values))
    return np.rint(np.column_stack((rgb, alpha)).clip(0, 1) * 255).astype(np.uint8)


def hex_rgba(row) -> str:
    return "#" + bytes(row).hex().upper()


def node_matrix(node: dict) -> np.ndarray:
    if "matrix" in node:
        need(not any(k in node for k in ("translation", "rotation", "scale")), "glTF node mixes matrix and TRS")
        g = vector(node["matrix"], "glTF matrix", 16).reshape(4, 4).T
    else:
        g = np.eye(4)
        g[:3, 3] = vector(node.get("translation", [0, 0, 0]), "glTF translation")
        q = vector(node.get("rotation", [0, 0, 0, 1]), "glTF quaternion", 4, -1.001, 1.001)
        norm = np.linalg.norm(q)
        need(abs(norm - 1) <= 0.001, "glTF quaternion must be normalized")
        x, y, z, w = q / norm
        r = np.array([[1 - 2*(y*y + z*z), 2*(x*y - z*w), 2*(x*z + y*w)],
                      [2*(x*y + z*w), 1 - 2*(x*x + z*z), 2*(y*z - x*w)],
                      [2*(x*z - y*w), 2*(y*z + x*w), 1 - 2*(x*x + y*y)]])
        g[:3, :3] = r @ np.diag(vector(node.get("scale", [1, 1, 1]), "glTF scale"))
    return matrix((BASIS @ g @ BASIS_INV).ravel().tolist())


def axis_mm(points: np.ndarray) -> np.ndarray:
    return points[:, [0, 2, 1]].astype(np.float64) * [1000.0, -1000.0, 1000.0]


def import_gltf(data: bytes, filename: str, artifacts: Artifacts, *, binary: bool) -> dict:
    if binary:
        doc, blob = glb_container(data)
        local_document(doc)
    else:
        doc, blob = gltf_container(data)
    # Geometry-affecting extensions are not interpreted. Required unknown ones
    # cannot be silently ignored; optional cosmetic extensions stay in the original.
    need(not doc.get("extensionsRequired"), "Required glTF extensions are not supported")
    need(not any(doc.get(k) for k in ("skins", "animations")), "Animated/skinned glTF is not supported")
    b = Buffers(doc, blob)
    materials = list_field(doc, "materials", 1024)
    images = list_field(doc, "images", 256)
    for img in images:
        need(isinstance(img, dict) and img.get("mimeType") in ("image/png", "image/jpeg", "image/webp", "image/ktx2"),
             "Unsupported GLB image declaration")
        arr_ref(b.views, img.get("bufferView"), "image bufferView")
    textures = list_field(doc, "textures", 256)
    samplers = list_field(doc, "samplers", 256)
    for tex in textures:
        need(isinstance(tex, dict), "Invalid glTF texture")
        if "source" in tex:
            arr_ref(images, tex["source"], "image")
        if "sampler" in tex:
            arr_ref(samplers, tex["sampler"], "sampler")
    image_reader = Textures(images, textures, samplers, b)
    base_colors, base_textures = [], []
    has_material_extras = bool(doc.get("extensionsUsed"))
    for material in materials:
        need(isinstance(material, dict), "Invalid glTF material")
        pbr = material.get("pbrMetallicRoughness", {})
        need(isinstance(pbr, dict), "Invalid glTF PBR material")
        base_colors.append(vector(pbr.get("baseColorFactor", [1, 1, 1, 1]), "glTF base colour", 4, 0, 1))
        for parent, field in ((pbr, "baseColorTexture"), (pbr, "metallicRoughnessTexture"),
                              (material, "normalTexture"), (material, "emissiveTexture"), (material, "occlusionTexture")):
            if field in parent:
                need(isinstance(parent[field], dict), "Invalid glTF texture binding")
                arr_ref(textures, parent[field].get("index"), "texture")
        base_textures.append(pbr.get("baseColorTexture"))
        has_material_extras |= any(k in material for k in ("alphaMode", "emissiveFactor", "extensions", "doubleSided", "normalTexture", "emissiveTexture", "occlusionTexture")) or "metallicRoughnessTexture" in pbr
    meshes: list[list[tuple[Mesh, str | None, dict, DisplayTexture | None]]] = []
    source_faces = 0
    for item in list_field(doc, "meshes", MAX_OBJECTS):
        need(isinstance(item, dict) and "weights" not in item, "Unsupported glTF mesh")
        parts = []
        for p in list_field(item, "primitives", MAX_OBJECTS):
            need(isinstance(p, dict) and p.get("mode", 4) == 4 and "targets" not in p,
                 "GLB requires static TRIANGLES primitives")
            attrs = p.get("attributes")
            need(isinstance(attrs, dict) and len(attrs) <= 24 and "POSITION" in attrs, "glTF primitive has no POSITION accessor")
            _, _, _, points = b.get(attrs["POSITION"])
            for k, ref in attrs.items():
                comp, shape, normalized, values = b.get(ref)
                need(len(values) == len(points), "glTF attribute count does not match positions")
                if k == "POSITION":
                    need(comp == 5126 and shape == "VEC3" and not normalized, "Invalid glTF POSITION accessor")
            if "indices" in p:
                comp, shape, normalized, indices = b.get(p["indices"])
                need(comp in (5121, 5123, 5125) and shape == "SCALAR" and not normalized and len(indices) % 3 == 0,
                     "Invalid glTF triangle indices")
                faces = indices.reshape(-1, 3)
            else:
                need(len(points) % 3 == 0, "GLB non-indexed triangles need three vertices per face")
                faces = np.arange(len(points), dtype=np.int32).reshape(-1, 3)
            source_faces += len(faces)
            need(source_faces <= MAX_SCENE_FACES, "GLB exceeds total triangle limit")
            mesh = Mesh.make(axis_mm(points), faces)
            base = arr_ref(base_colors, p["material"], "material") if "material" in p else np.ones(4)
            base_hex = hex_rgba(rgba_linear(base[None, :])[0]) if "material" in p else None
            colors = {}
            if "COLOR_0" in attrs:
                comp, shape, normalized, values = b.get(attrs["COLOR_0"])
                need(shape in ("VEC3", "VEC4") and (comp == 5126 or (normalized and comp in (5121, 5123))),
                     "Unsupported glTF COLOR_0 accessor")
                if len(faces) <= MAX_ANNOTATIONS:
                    normalized_values = values.astype(np.float64) / (np.iinfo(values.dtype).max if normalized else 1)
                    need(np.isfinite(normalized_values).all() and (normalized_values >= 0).all()
                         and (normalized_values <= 1).all(), "Invalid glTF vertex colours")
                    c = rgba_linear(normalized_values * base[:values.shape[1]])
                    colors = {f"f:{i}": [hex_rgba(c[j]) for j in f] for i, f in enumerate(faces)}
                else:
                    has_material_extras = True
            tex = image_reader.binding(base_textures[p["material"]], attrs, faces) if "material" in p else None
            parts.append((mesh, base_hex, colors, tex))
        need(bool(parts), "glTF mesh has no primitives")
        meshes.append(parts)

    nodes = list_field(doc, "nodes", 1024)
    transforms, parents, children = [], {}, []
    for i, node in enumerate(nodes):
        need(isinstance(node, dict) and "skin" not in node and "weights" not in node, "Unsupported glTF node")
        transforms.append(node_matrix(node))
        children.append(list_field(node, "children", 1024))
        if "mesh" in node:
            arr_ref(meshes, node["mesh"], "mesh")
        for child in children[-1]:
            arr_ref(nodes, child, "child node")
            need(child not in parents, "glTF nodes may not have more than one parent")
            parents[child] = i
    for i in range(len(nodes)):
        ancestors = {i}
        current = i
        while current in parents:
            current = parents[current]
            need(current not in ancestors and len(ancestors) < 32, "Cyclic or excessively deep glTF node graph")
            ancestors.add(current)
    scenes = list_field(doc, "scenes", 128)
    roots = [i for i in range(len(nodes)) if i not in parents]
    for s in scenes:
        need(isinstance(s, dict), "Invalid glTF scene")
        seen = set()
        for i in list_field(s, "nodes", 1024):
            arr_ref(nodes, i, "scene root")
            need(i not in parents and i not in seen, "glTF scene must reference unique root nodes")
            seen.add(i)
    if scenes or "scene" in doc:
        roots = list_field(arr_ref(scenes, doc.get("scene", 0), "active scene"), "nodes", 1024)

    scene = make_scene(filename, "glb" if binary else "gltf")
    scene["preservation"]["sourceUnits"] = "m"
    pending = [(i, np.eye(4)) for i in reversed(roots)]
    face_budget, color_budget = MAX_SCENE_FACES, MAX_ANNOTATIONS
    displayed_texture = False
    while pending:
        i, parent = pending.pop()
        transform = matrix((parent @ transforms[i]).ravel().tolist())
        node = nodes[i]
        if "mesh" in node:
            for j, (mesh, base, colors, tex) in enumerate(meshes[node["mesh"]]):
                need(len(scene["objects"]) < MAX_OBJECTS and len(mesh.faces) <= face_budget, "GLB instance limits exceeded")
                face_budget -= len(mesh.faces)
                obj = new_object(f"obj-{len(scene['objects']) + 1:04d}", label(node.get("name"), f"Node {i + 1}"), transform=transform)
                obj["sourceNode"] = i
                obj["sourcePrimitive"] = j
                if base is not None:
                    obj["displayColor"] = base
                if colors:
                    if len(colors) <= color_budget:
                        obj["annotations"] = {"displayColors": colors}
                        color_budget -= len(colors)
                    else:
                        has_material_extras = True
                artifacts.mesh(obj, mesh, {}, tex)
                displayed_texture |= tex is not None
                if "annotations" in obj:
                    obj["annotations"]["geometryRevision"] = obj["geometryRevision"]
                scene["objects"].append(obj)
                scene["plates"][0]["objectIds"].append(obj["objectId"])
        pending.extend((child, transform) for child in reversed(children[i]))
    need(bool(scene["objects"]), "GLB active scene contains no printable geometry")
    finding(scene, "coordinateFrame", "transformed", "Active scene hierarchy converted from Y-up/metres to Z-up/millimetres.")
    if displayed_texture:
        finding(scene, "baseColorTextures", "transformed", "Supported embedded PNG/JPEG textures regenerated as opaque PNG in display GLBs. No printable filament inferred.")
    if len(images) > len(image_reader.used) or (textures and not displayed_texture):
        finding(scene, "otherTextures", "unsupported", "Unused or non-baseline textures are original-only.")
    if has_material_extras:
        finding(scene, "rendering", "unsupported", "Non-baseline appearance, alpha rendering or over-budget vertex colours are original-only.")
    if len(scenes) > 1:
        finding(scene, "otherScenes", "unsupported", "Only the active glTF scene is imported.")
    return scene
