"""Geometry boundaries, the ordered STL format, and deterministic display assets."""

from __future__ import annotations

import hashlib
import io
import json
import re
import struct
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np

from ..stored_mesh import STL_HEADER

MAX_INPUT = 64 * 1024 * 1024
MAX_FACES = 250_000
MAX_SCENE_FACES = 500_000  # counts instances, not only unique resources
MAX_OBJECTS = 128
MAX_MM = 1_000_000.0
MAX_ANNOTATIONS = 30_000  # sparse JSON annotations per scene
UNITS = {
    "micron": 0.001, "um": 0.001, "millimeter": 1.0, "mm": 1.0,
    "centimeter": 10.0, "cm": 10.0, "meter": 1000.0, "m": 1000.0,
    "inch": 25.4, "in": 25.4, "foot": 304.8, "ft": 304.8,
}
IDENTITY = np.eye(4)
STL_RECORD = np.dtype([("normal", "<f4", (3,)), ("vertices", "<f4", (3, 3)), ("attribute", "<u2")])
FACE_LAYERS = ("faceFilaments", "support", "seam", "displayColors", "vendor")
MAJOR_FILAMENTS = {"PLA", "PETG", "ABS", "ASA", "TPU", "PA", "PC", "PVA", "HIPS", "PP"}


class GeometryError(ValueError):
    """Unsupported or invalid input, without including a host path."""

    code = "GEOMETRY_INVALID"


def need(ok: Any, message: str) -> None:
    if not ok:
        raise GeometryError(message)


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def json_bytes(obj: Any) -> bytes:
    return json.dumps(obj, ensure_ascii=True, allow_nan=False, sort_keys=True, separators=(",", ":")).encode("ascii")


def read_json(data: bytes, what: str) -> Any:
    def unique(pairs):
        result = {}
        for k, v in pairs:
            need(k not in result, f"Duplicate key in {what}")
            result[k] = v
        return result

    def bad_constant(_):
        raise GeometryError(f"Non-finite number in {what}")

    try:
        return json.loads(data.decode("utf-8"), object_pairs_hook=unique, parse_constant=bad_constant)
    except (ValueError, RecursionError) as exc:
        raise GeometryError(f"Invalid {what}") from exc


def read_data(path: Path, limit: int = MAX_INPUT) -> bytes:
    # Only the parent supplies these paths; never use a filename from a model here.
    try:
        need(path.is_file() and not path.is_symlink(), "Geometry input is not a regular file")
        need(path.stat().st_size <= limit, "Geometry input exceeds byte limit")
        with path.open("rb") as stream:
            data = stream.read(limit + 1)
    except OSError as exc:
        raise GeometryError("Could not read geometry input") from exc
    need(bool(data) and len(data) <= limit, "Geometry input is empty or exceeds byte limit")
    return data


def identifier(value: Any, what: str) -> str:
    need(isinstance(value, str) and 0 < len(value) <= 160 and value.isprintable(), f"Invalid {what}")
    return value


def label(value: Any, default: str = "Object") -> str:
    if not isinstance(value, str):
        return default
    return "".join(c for c in value[:160] if c.isprintable()).strip() or default


def number(value: Any, what: str, low: float = -MAX_MM, high: float = MAX_MM) -> float:
    need(type(value) in (int, float) and low <= value <= high, f"Invalid {what}; expected {low:g} to {high:g}")
    return float(value)


def vector(value: Any, what: str, size: int = 3, low: float = -MAX_MM, high: float = MAX_MM) -> np.ndarray:
    need(isinstance(value, (list, tuple)) and len(value) == size, f"Invalid {what}; expected {size} numbers")
    return np.array([number(v, what, low, high) for v in value], dtype=np.float64)


def matrix(value: Any) -> np.ndarray:
    m = vector(value, "affine matrix", 16, -MAX_MM, MAX_MM).reshape(4, 4)
    need(np.array_equal(m[3], [0, 0, 0, 1]), "Matrix must have affine last row [0,0,0,1]")
    singular = np.linalg.svd(m[:3, :3], compute_uv=False)
    need(singular[-1] >= 1e-8 and singular[0] <= 1e4, "Singular or out-of-range instance transform")
    return m


def flat(m: np.ndarray) -> list[float]:
    return [0.0 if n == 0 else float(n) for n in m.flat]


def rgba(value: Any) -> str:
    need(isinstance(value, str) and re.fullmatch(r"#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?", value), "Invalid hex colour")
    return (value + ("FF" if len(value) == 7 else "")).upper()


def material_type(name: str) -> str:
    tokens = re.split(r"[^A-Z0-9]+", name.upper())
    return next((t for t in tokens if t in MAJOR_FILAMENTS), "unknown")


def face_index(element: Any, count: int) -> int:
    need(isinstance(element, str) and re.fullmatch(r"f:(0|[1-9][0-9]{0,5})", element), "Invalid face ID; expected f:<index>")
    i = int(element[2:])
    need(i < count, "Face ID is out of range for this geometry revision")
    return i


@dataclass(frozen=True)
class Mesh:
    vertices: np.ndarray
    faces: np.ndarray

    @classmethod
    def make(cls, vertices: Any, faces: Any, *, weld: bool = True) -> Mesh:
        v = np.asarray(vertices, dtype=np.float64)
        f = np.asarray(faces)
        need(v.ndim == f.ndim == 2 and v.shape[1] == f.shape[1] == 3, "Expected 3D vertices and triangular faces")
        need(1 <= len(f) <= MAX_FACES and 3 <= len(v) <= MAX_FACES * 3, "Mesh exceeds geometry limits or has no triangles")
        need(np.isfinite(v).all() and (np.abs(v) <= MAX_MM).all(), "Vertex coordinates exceed finite millimetre bounds")
        need(f.dtype.kind in "iu" and int(f.min()) >= 0 and int(f.max()) < len(v), "Mesh triangle references a missing vertex")
        # The authoritative STL stores float32 coordinates. Do not compute revisions,
        # bounds, or printability against higher precision than the stored artifact.
        v = v.astype("<f4")
        v[v == 0] = 0.0
        used, inverse = np.unique(f, return_inverse=True)
        v = v[used]
        f = inverse.reshape(f.shape)
        if weld:
            v, inverse = np.unique(v, return_inverse=True, axis=0)
            f = inverse[f]
        v = v.astype(np.float64)
        tri = v[f]
        cross = np.cross(tri[:, 1] - tri[:, 0], tri[:, 2] - tri[:, 0])
        need((np.linalg.norm(cross, axis=1) > 1e-12).any(), "Mesh has no non-degenerate triangles at stored precision")
        return cls(v, f.astype(np.int32))

    @classmethod
    def triangles(cls, triangles: np.ndarray) -> Mesh:
        n = len(triangles)
        return cls.make(triangles.reshape(-1, 3), np.arange(n * 3).reshape(n, 3))

    def transformed_vertices(self, transform: np.ndarray) -> np.ndarray:
        v = self.vertices @ transform[:3, :3].T + transform[:3, 3]
        need(np.isfinite(v).all() and (np.abs(v) <= MAX_MM).all(), "Transformed bounds exceed finite millimetre limits")
        return v

    def world(self, transform: np.ndarray) -> Mesh:
        f = self.faces[:, ::-1] if np.linalg.det(transform[:3, :3]) < 0 else self.faces
        return Mesh.make(self.transformed_vertices(transform), f)

    def subset(self, indices: np.ndarray) -> Mesh:
        return Mesh.make(self.vertices, self.faces[indices])


def parse_stl(data: bytes, units: str) -> Mesh:
    need(isinstance(units, str) and units.lower() in UNITS, "Unsupported STL units")
    factor = UNITS[units.lower()]
    if len(data) >= 84:
        n, = struct.unpack_from("<I", data, 80)
        if len(data) == 84 + STL_RECORD.itemsize * n:
            need(0 < n <= MAX_FACES, "STL triangle count exceeds limit or is zero")
            triangles = np.frombuffer(data, dtype=STL_RECORD, offset=84)["vertices"].astype(np.float64)
            return Mesh.triangles(triangles * factor)
    need(b"\0" not in data, "Invalid binary STL size or triangle count")
    def ascii_lines():
        stream = io.BytesIO(data)
        while raw := stream.readline(4097):
            need(len(raw) <= 4096 and raw.isascii(), "Oversized or non-ASCII STL line")
            if line := raw.decode("ascii").strip():
                yield line

    lines = ascii_lines()
    need(next(lines, "").split(maxsplit=1)[:1] == ["solid"], "Expected binary or ASCII STL")
    triangles = []
    for line in lines:
        words = line.split()
        if words[:1] == ["endsolid"]:
            need(next(lines, None) is None, "Unexpected trailing ASCII STL data")
            return Mesh.triangles(np.array(triangles, dtype=np.float64).reshape(-1, 3, 3) * factor)
        need(words[:2] == ["facet", "normal"] and len(words) == 5, "Malformed ASCII STL facet")
        need(next(lines, "").split() == ["outer", "loop"], "Malformed ASCII STL loop")
        need(len(triangles) < MAX_FACES, "STL triangle count exceeds limit")
        triangle = []
        for _ in range(3):
            words = next(lines, "").split()
            need(len(words) == 4 and words[0] == "vertex", "Malformed ASCII STL vertex")
            try:
                triangle.append([float(s) for s in words[1:]])
            except ValueError as exc:
                raise GeometryError("Invalid ASCII STL coordinate") from exc
        need(next(lines, "") == "endloop" and next(lines, "") == "endfacet", "Malformed ASCII STL facet end")
        triangles.append(triangle)
    raise GeometryError("Unterminated ASCII STL")


def triangle_normals(points: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    cross = np.cross(points[:, 1] - points[:, 0], points[:, 2] - points[:, 0])
    norm = np.linalg.norm(cross, axis=1)
    valid = norm > 1e-12
    out = np.zeros_like(cross)
    out[valid] = cross[valid] / norm[valid, None]
    # Render degenerate input triangles with a finite unit vector too.
    out[~valid, 2] = 1.0
    return out, valid


def stl_bytes(mesh: Mesh) -> bytes:
    tris = mesh.vertices[mesh.faces]
    records = np.zeros(len(tris), dtype=STL_RECORD)
    records["vertices"] = tris
    records["normal"] = triangle_normals(tris)[0]
    records["normal"][records["normal"] == 0] = 0.0
    return STL_HEADER + struct.pack("<I", len(tris)) + records.tobytes()


def edge_data(faces: np.ndarray):
    directed = faces[:, [0, 1, 1, 2, 2, 0]].reshape(-1, 2)
    keys = np.sort(directed, axis=1)
    order = np.lexsort((keys[:, 1], keys[:, 0]))
    changes = np.flatnonzero(np.any(np.diff(keys[order], axis=0), axis=1)) + 1
    starts = np.r_[0, changes]
    counts = np.diff(np.r_[starts, len(order)])
    return directed, order, starts, counts


def components(faces: np.ndarray, edges=None) -> list[np.ndarray]:
    _, order, starts, counts = edge_data(faces) if edges is None else edges
    # Connect a shared non-manifold edge too, without quadratic pair allocation.
    shared = np.diff(np.repeat(np.arange(len(counts)), counts)) == 0
    a = order[:-1][shared] // 3
    b = order[1:][shared] // 3
    r = list(range(len(faces)))

    def root(i):
        while r[i] != i:
            r[i] = r[r[i]]
            i = r[i]
        return i

    for x, y in zip(a.tolist(), b.tolist()):
        x, y = root(x), root(y)
        if x != y:
            r[max(x, y)] = min(x, y)
    groups: dict[int, list[int]] = {}
    for i in range(len(faces)):
        groups.setdefault(root(i), []).append(i)
    return [np.asarray(indices, dtype=np.int32) for indices in groups.values()]


def geometry_report(mesh: Mesh) -> dict:
    directed, order, starts, counts = edges = edge_data(mesh.faces)
    pairs = starts[counts == 2]
    consistent = bool(np.all(directed[order[pairs]] == directed[order[pairs + 1]][:, ::-1]))
    watertight = bool((counts == 2).all())
    tris = mesh.vertices[mesh.faces]
    _, valid = triangle_normals(tris)
    degenerate = int((~valid).sum())
    if degenerate:
        watertight = False
    volume = None
    if watertight and consistent:
        shifted = tris - mesh.vertices.mean(axis=0)
        value = float(np.einsum("ij,ij->i", shifted[:, 0], np.cross(shifted[:, 1], shifted[:, 2])).sum() / 6)
        volume = value if value > 1e-12 else None
    groups = components(mesh.faces, edges)
    return {
        "triangles": len(tris), "vertices": len(mesh.vertices), "components": len(groups),
        "degenerateFaces": degenerate, "boundaryEdges": int((counts == 1).sum()),
        "nonManifoldEdges": int((counts > 2).sum()), "watertight": watertight,
        "windingConsistent": consistent, "volumeMm3": volume,
        "selfIntersections": "notTested", "thinFeatures": "notTested", "supportNeeds": "notTested",
    }


def bounds_fields(mesh: Mesh, transform: np.ndarray) -> dict:
    v = mesh.transformed_vertices(transform)
    extent = np.ptp(v, axis=0)
    need(float(extent.max()) > 1e-8, "Transformed geometry has zero usable extent")
    return {"dimensions": extent.tolist(), "bounds": [v.min(axis=0).tolist(), v.max(axis=0).tolist()]}


def pack_glb(doc: dict, binary: bytes = b"") -> bytes:
    jb = json_bytes(doc)
    jb += b" " * (-len(jb) % 4)
    chunk = struct.pack("<I4s", len(jb), b"JSON") + jb
    if binary:
        binary += b"\0" * (-len(binary) % 4)
        chunk += struct.pack("<I4s", len(binary), b"BIN\0") + binary
    return struct.pack("<4sII", b"glTF", 2, len(chunk) + 12) + chunk


@dataclass(frozen=True)
class DisplayTexture:
    png: bytes
    corners: np.ndarray
    sampler: dict


def preview_positions(ordered_triangles: np.ndarray) -> np.ndarray:
    return (ordered_triangles.reshape(-1, 3)[:, [0, 2, 1]] * [0.001, 0.001, -0.001]).astype("<f4")


def preview_glb(mesh: Mesh, obj: dict, filaments: dict[str, dict], texture: DisplayTexture | None = None) -> bytes:
    def rgb(value):
        s = rgba(value)
        srgb = np.array([int(s[i:i + 2], 16) / 255 for i in (1, 3, 5)])
        return np.where(srgb <= 0.04045, srgb / 12.92, ((srgb + 0.055) / 1.055) ** 2.4)

    points = mesh.vertices[mesh.faces]
    normals = np.repeat(triangle_normals(points)[0], 3, axis=0)
    points = preview_positions(points)
    normals = (normals[:, [0, 2, 1]] * [1, 1, -1]).astype("<f4")
    default = filaments.get(obj.get("filamentId"), {}).get("color", obj.get("displayColor", "#C9CDD6"))
    default_rgb = rgb(default)
    material = {"pbrMetallicRoughness": {"baseColorFactor": [*default_rgb.tolist(), 1], "metallicFactor": 0, "roughnessFactor": 0.8}}
    primitive = {"attributes": {"POSITION": 0, "NORMAL": 1}, "material": 0, "mode": 4}
    arrays = [points, normals]
    annotation = obj.get("annotations", {})
    if annotation.get("displayColors") or annotation.get("faceFilaments"):
        colors = np.broadcast_to(default_rgb, (len(mesh.faces), 3, 3)).copy()
        cache: dict[str, np.ndarray] = {}

        def color(hex_value):
            if hex_value not in cache:
                cache[hex_value] = rgb(hex_value)
            return cache[hex_value]

        for fid, values in annotation.get("displayColors", {}).items():
            colors[face_index(fid, len(mesh.faces))] = [color(v) for v in values]
        for fid, value in annotation.get("faceFilaments", {}).items():
            colors[face_index(fid, len(mesh.faces))] = color(filaments[value]["color"])
        arrays.append(colors.reshape(-1, 3).astype("<f4"))
        primitive["attributes"]["COLOR_0"] = 2
        material["pbrMetallicRoughness"]["baseColorFactor"] = [1, 1, 1, 1]
    if texture is not None:
        primitive["attributes"]["TEXCOORD_0"] = len(arrays)
        arrays.append(texture.corners.reshape(-1, 2).astype("<f4"))
        material["pbrMetallicRoughness"]["baseColorTexture"] = {"index": 0}
    views, accessors, chunks = [], [], []
    offset = 0
    for i, a in enumerate(arrays):
        raw = a.tobytes()
        views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw), "target": 34962})
        item = {"bufferView": i, "componentType": 5126, "count": len(a), "type": f"VEC{a.shape[1]}"}
        if i == 0:
            item.update(min=a.min(axis=0).tolist(), max=a.max(axis=0).tolist())
        accessors.append(item)
        chunks.append(raw)
        offset += len(raw)
    extra = {}
    if texture is not None:
        extra = {"samplers": [texture.sampler], "textures": [{"source": 0, "sampler": 0}],
                 "images": [{"bufferView": len(views), "mimeType": "image/png"}]}
        views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(texture.png)})
        chunks.append(texture.png)
        offset += len(texture.png)
    return pack_glb({"asset": {"version": "2.0", "generator": "Vocs Geometry"}, "scene": 0,
                     "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}], "meshes": [{"primitives": [primitive]}],
                     "buffers": [{"byteLength": offset}], "bufferViews": views, "accessors": accessors,
                     "materials": [material], **extra}, b"".join(chunks))


class Artifacts:
    def __init__(self, output: Path):
        self.output = output
        self.files: dict[str, str] = {}
        self.remaining = 128 * 1024 * 1024

    def put(self, kind: str, suffix: str, data: bytes) -> str:
        key = f"{kind}-{digest(data)}"
        if key not in self.files:
            need(len(data) <= self.remaining, "Derived geometry exceeds the staging byte limit")
            self.remaining -= len(data)
            name = f"{key}.{suffix}"
            self.output.mkdir(parents=True, exist_ok=True)
            (self.output / name).write_bytes(data)
            self.files[key] = name
        return key

    def mesh(self, obj: dict, mesh: Mesh, filaments: dict[str, dict], texture: DisplayTexture | None = None) -> None:
        data = stl_bytes(mesh)
        obj["geometryRevision"] = digest(data)
        obj["meshAssetId"] = self.put("mesh", "stl", data)
        obj["geometryReport"] = geometry_report(mesh)
        obj.update(bounds_fields(mesh, matrix(obj["matrix"])))
        self.preview(obj, mesh, filaments, texture)

    def preview(self, obj: dict, mesh: Mesh, filaments: dict[str, dict], texture: DisplayTexture | None = None) -> None:
        if texture is None and "textureAssetId" in obj and not obj.get("filamentId") and not obj.get("annotations", {}).get("faceFilaments"):
            obj["previewAssetId"] = obj["textureAssetId"]
            return
        obj["previewAssetId"] = self.put("preview", "glb", preview_glb(mesh, obj, filaments, texture))
        if texture is not None:
            obj["textureAssetId"] = obj["previewAssetId"]


def mesh_asset(obj: dict, assets: dict[str, Path]) -> Mesh:
    key = obj.get("meshAssetId")
    need(isinstance(key, str) and key in assets, "Missing authoritative mesh asset")
    data = read_data(assets[key], 84 + 50 * MAX_FACES)
    need(data.startswith(STL_HEADER) and digest(data) == obj.get("geometryRevision"), "Mesh asset does not match geometry revision")
    return parse_stl(data, "mm")


def make_scene(filename: str, fmt: str) -> dict:
    return {"schemaVersion": 1, "objects": [], "plates": [{"id": "1", "objectIds": []}], "filaments": [],
            "preservation": {"schemaVersion": 1, "format": fmt, "originalFilename": label(filename, f"model.{fmt}"), "features": []}}


def finding(scene: dict, feature: str, status: str, detail: str) -> None:
    scene["preservation"]["features"].append({"feature": feature, "status": status, "detail": detail})


def new_object(object_id: str, name: str, kind: str = "mesh", transform: np.ndarray = IDENTITY) -> dict:
    return {"objectId": object_id, "name": label(name), "kind": kind, "matrix": flat(transform)}


def valid_annotations(obj: dict, count: int, filaments: dict[str, dict]) -> None:
    data = obj.get("annotations", {})
    need(isinstance(data, dict), "Invalid annotation set")
    if not data:
        return
    need(data.get("geometryRevision") == obj.get("geometryRevision"), "Stale annotation geometry revision")
    need(set(data) <= {"geometryRevision", *FACE_LAYERS}, "Unknown annotation type")
    total = 0
    for layer in FACE_LAYERS:
        items = data.get(layer, {})
        need(isinstance(items, dict) and len(items) <= MAX_ANNOTATIONS, "Invalid or oversized annotation layer")
        total += len(items)
        for k, value in items.items():
            face_index(k, count)
            if layer == "faceFilaments":
                need(isinstance(value, str) and value in filaments, "Face references a missing filament")
            elif layer in ("support", "seam"):
                need(value in ("enforce", "block"), "Unsupported face annotation value")
            elif layer == "displayColors":
                need(isinstance(value, list) and len(value) == 3, "Expected three display colours per face")
                for c in value:
                    rgba(c)
            else:
                need(isinstance(value, dict) and 0 < len(value) <= 6, "Invalid vendor annotation")
                for vendor_key, encoded in value.items():
                    need(vendor_key in VENDOR_PAINT_KEYS and isinstance(encoded, str)
                         and re.fullmatch(r"[0-9a-fA-F]{1,256}", encoded), "Invalid vendor face annotation")
    need(total <= MAX_ANNOTATIONS, "Too many annotations on mesh")


VENDOR_PAINT_KEYS = {"paint_color", "paint_supports", "paint_seam", "custom_supports", "custom_seam", "mmu_segmentation"}


def annotation_count(obj: dict) -> int:
    return sum(len(obj.get("annotations", {}).get(key, {})) for key in FACE_LAYERS)


def require_scene(scene: dict) -> tuple[dict[str, dict], dict[str, dict], dict[str, dict]]:
    need(isinstance(scene, dict) and scene.get("schemaVersion") == 1, "Unsupported scene version")
    objs, pls, fis = scene.get("objects"), scene.get("plates"), scene.get("filaments")
    need(isinstance(objs, list) and len(objs) <= MAX_OBJECTS and isinstance(pls, list) and 0 < len(pls) <= MAX_OBJECTS
         and isinstance(fis, list) and len(fis) <= 256, "Invalid or oversized scene")

    def index(seq, field):
        out = {}
        for item in seq:
            need(isinstance(item, dict), "Invalid scene item")
            key = identifier(item.get(field), field)
            need(key not in out, f"Duplicate {field}")
            out[key] = item
        return out

    objects, plates, filaments = index(objs, "objectId"), index(pls, "id"), index(fis, "id")
    managed = set()
    for p in pls:
        ids = p.get("objectIds")
        need(isinstance(ids, list) and len(ids) <= MAX_OBJECTS, "Invalid plate object IDs")
        for key in ids:
            need(isinstance(key, str) and key in objects and key not in managed, "Invalid or duplicate plate object reference")
            managed.add(key)
    need(managed == set(objects), "Every scene object must be assigned to one plate")
    for obj in objs:
        need(obj.get("kind") in ("mesh", "parametric", "imported_solid"), "Unsupported object geometry kind")
        matrix(obj.get("matrix"))
        if obj.get("filamentId") is not None:
            need(isinstance(obj["filamentId"], str) and obj["filamentId"] in filaments, "Missing object filament")
        if "displayColor" in obj:
            rgba(obj["displayColor"])
    for fi in fis:
        identifier(fi.get("material"), "filament material")
        rgba(fi.get("color"))
    return objects, plates, filaments
