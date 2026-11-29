"""Bounded 3MF/OPC reader and safe project writer (no archive extraction)."""

from __future__ import annotations

import io
import os
import re
import stat
import struct
import tempfile
import zipfile
import zlib
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from xml.etree import ElementTree as ET

import numpy as np

from ._core import (
    FACE_LAYERS, IDENTITY, MAX_ANNOTATIONS, MAX_FACES, MAX_MM, MAX_OBJECTS, MAX_SCENE_FACES,
    UNITS, VENDOR_PAINT_KEYS, Artifacts, GeometryError, Mesh, annotation_count, digest, finding, flat,
    identifier, json_bytes, label, make_scene, material_type, matrix, mesh_asset, need,
    new_object, read_json, require_scene, rgba, stl_bytes, valid_annotations,
)

CORE = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02"
PROD = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06"
MAT = "http://schemas.microsoft.com/3dmanufacturing/material/2015/02"
REL = "http://schemas.openxmlformats.org/package/2006/relationships"
MREL = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"
CT = "http://schemas.openxmlformats.org/package/2006/content-types"
BAMBU = "http://schemas.bambulab.com/package/2021"
SLIC3R = "http://schemas.slic3r.org/3mf/2017/06"
MODEL_PART = "3D/3dmodel.model"
OWN_META = "Metadata/vocs.geometry.v1.json"
VENDOR_LAYOUT = "Metadata/model_settings.config"
VENDOR_SETTINGS = "Metadata/project_settings.config"
MAX_MEMBER = 48 * 1024 * 1024
MAX_EXPANDED = 112 * 1024 * 1024
MAX_CONFIG = 2 * 1024 * 1024
MAX_DEPTH = 24
EXECUTABLES = {"exe", "dll", "com", "bat", "cmd", "msi", "ps1", "vbs", "sh", "bash", "lua", "scr", "lnk", "url",
               "js", "mjs", "jar", "py", "rb", "html", "htm", "hta", "gcode", "gco", "bgcode", "gx", "g", "ngc"}
OBJECT_TYPES = {"model", "support", "solidsupport", "surface", "other"}
NON_3MF_FEATURES = {"featureGraph": "parametricHistory", "solidAssetId": "nativeSolid", "textureAssetId": "embeddedDisplayTexture"}
XML_SPACE = "{http://www.w3.org/XML/1998/namespace}"


def q(ns, tag):
    return f"{{{ns}}}{tag}"


def c(tag):
    return q(CORE, tag)


def part_name(value: str, absolute=False) -> str:
    need(isinstance(value, str) and 0 < len(value) <= 240, "Invalid 3MF package path")
    if absolute and value.startswith("/"):
        value = value[1:]
    need(not any(ch in value for ch in ("\\", ":", "?", "#", "%")) and value.isprintable()
         and all(p and p not in (".", "..") and not p.endswith((".", " ")) for p in value.split("/")),
         "Unsafe 3MF package path")
    return value


def check_directory(data: bytes) -> None:
    # Preflight before ZipFile allocates one object per central-directory record.
    end = data.rfind(b"PK\x05\x06", max(0, len(data) - 65_557))
    need(data.startswith(b"PK\x03\x04") and 0 <= end <= len(data) - 22, "Invalid 3MF ZIP directory")
    disk, cd_disk, disk_entries, entries, size, offset, comment = struct.unpack_from("<4H2IH", data, end + 4)
    need(disk == cd_disk == 0 and 0 < disk_entries == entries <= 256 and size <= 1024 * 1024
         and offset + size == end and end + 22 + comment == len(data), "3MF ZIP directory exceeds limits or has invalid offsets")
    # ZIP counts are untrusted. Walk only the bounded directory, without allocating entries.
    pos = offset
    for _ in range(entries):
        need(pos + 46 <= end and data[pos:pos + 4] == b"PK\x01\x02", "Invalid 3MF ZIP directory entry")
        name, extra, note = struct.unpack_from("<3H", data, pos + 28)
        raw_name = data[pos + 46:pos + 46 + name]
        need(0 < name <= 960 and b"\\" not in raw_name and b"\0" not in raw_name, "Unsafe 3MF ZIP entry name")
        pos += 46 + name + extra + note
    need(pos == end, "3MF ZIP directory count mismatch")


class Package:
    def __init__(self, z: zipfile.ZipFile):
        self.z = z
        self.entries = {}
        self.used = set()
        names = set()
        total = 0
        need(0 < len(z.infolist()) <= 256, "3MF package entry count exceeds limit or is empty")
        for info in z.infolist():
            name = part_name(info.orig_filename[:-1] if info.is_dir() else info.orig_filename)
            need(name.casefold() not in names, "Duplicate 3MF package path")
            names.add(name.casefold())
            mode = stat.S_IFMT(info.external_attr >> 16) if info.create_system == 3 else 0
            need(mode in (0, stat.S_IFREG, stat.S_IFDIR) and not info.flag_bits & 1
                 and info.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED), "Unsupported 3MF archive entry type")
            need(not (info.external_attr & 0x0400), "Unsupported 3MF reparse point")
            if info.is_dir():
                need(info.file_size == 0 and mode in (0, stat.S_IFDIR), "Invalid 3MF directory entry")
                continue
            need(mode != stat.S_IFDIR, "Invalid 3MF archive entry")
            suffix = PurePosixPath(name).suffix.lower().lstrip(".")
            previous_suffix = PurePosixPath(name).stem.rsplit(".", 1)[-1].lower()
            need(suffix not in EXECUTABLES and not (suffix in ("gz", "bz2", "xz", "zip") and previous_suffix in EXECUTABLES),
                 "Executable or sliced artifacts aren't editable 3MF models")
            total += info.file_size
            need(info.file_size <= MAX_MEMBER and total <= MAX_EXPANDED
                 and info.file_size <= max(256 * info.compress_size, 512 * 1024), "3MF archive expansion exceeds limit")
            self.entries[name] = info

    def read(self, name, limit=MAX_MEMBER):
        part_name(name)
        need(name in self.entries, "Missing 3MF package part")
        info = self.entries[name]
        need(info.file_size <= limit, "3MF package part exceeds limit")
        with self.z.open(info) as stream:
            data = stream.read(limit + 1)
        need(len(data) <= limit and len(data) == info.file_size, "Invalid 3MF package part size")
        self.used.add(name)
        return data

    def discover(self):
        root_target = None
        if "[Content_Types].xml" in self.entries:
            types, _ = parse_xml(self.read("[Content_Types].xml", MAX_CONFIG))
            need(types.tag == q(CT, "Types"), "Invalid 3MF content types")
            for item in types:
                if item.tag == q(CT, "Override"):
                    need(part_name(item.get("PartName"), True) in self.entries, "Content type targets a missing package part")
        for name in self.entries:
            if not name.endswith(".rels"):
                continue
            rels, _ = parse_xml(self.read(name, MAX_CONFIG))
            need(rels.tag == q(REL, "Relationships"), "Invalid 3MF relationship list")
            parent = str(PurePosixPath(name).parent.parent)
            if name != "_rels/.rels":
                owner = PurePosixPath(name)
                source = f"{parent}/{owner.stem}" if parent != "." else owner.stem
                need(owner.parent.name == "_rels" and source in self.entries, "Relationship list has no source part")
            seen = set()
            for item in rels:
                need(item.tag == q(REL, "Relationship") and item.get("TargetMode", "Internal") == "Internal",
                     "External 3MF package relationships are not supported")
                rid = identifier(item.get("Id"), "relationship ID")
                need(rid not in seen, "Duplicate 3MF relationship ID")
                seen.add(rid)
                target = item.get("Target")
                clean = part_name(target, absolute=True)
                if not target.startswith("/") and parent != ".":
                    clean = part_name(f"{parent}/{clean}")
                need(clean in self.entries, "Relationship targets a missing 3MF package part")
                if name == "_rels/.rels" and item.get("Type") == MREL:
                    need(root_target is None, "Ambiguous 3MF start part")
                    root_target = clean
        if "_rels/.rels" in self.entries:
            need(root_target is not None, "3MF package has no model relationship")
        else:
            need(MODEL_PART in self.entries, "3MF package has no model start part")
        return root_target or MODEL_PART, root_target is None


class _Tree(ET.TreeBuilder):
    def __init__(self):
        super().__init__()
        self.depth = 0
        self.count = 0
        self.root_ns = {}

    def start_ns(self, prefix, uri):
        if self.count == 0:
            need(len(self.root_ns) < 32 and len(uri) <= 256, "Too many or oversized 3MF namespaces")
            self.root_ns[prefix] = uri

    def end_ns(self, prefix):
        pass

    def start(self, tag, attrs):
        self.depth += 1
        self.count += 1
        need(self.depth <= 40 and self.count <= 1_250_000 and len(tag) <= 400 and len(attrs) <= 32,
             "3MF XML exceeds structural limits")
        need(XML_SPACE + "base" not in attrs and all(len(k) <= 400 and len(v) <= 16_384 for k, v in attrs.items()),
             "3MF XML has unsupported or oversized attributes")
        return super().start(tag, attrs)

    def end(self, tag):
        self.depth -= 1
        return super().end(tag)

    def doctype(self, *_):
        raise GeometryError("DTD and entities are forbidden in 3MF XML")


def parse_xml(data: bytes) -> tuple[ET.Element, dict]:
    try:
        text = data.decode("utf-8-sig")
        need("\0" not in text and not re.search(r"<!\s*(?:DOCTYPE|ENTITY)\b", text, flags=re.I),
             "DTD and entities are forbidden in 3MF XML")
        builder = _Tree()
        return ET.fromstring(text, parser=ET.XMLParser(target=builder)), builder.root_ns
    except (ET.ParseError, UnicodeDecodeError) as exc:
        raise GeometryError("Invalid UTF-8 3MF XML") from exc


def uint(text, context: str, low: int = 0, high: int = 2**31 - 1) -> int:
    need(isinstance(text, str) and re.fullmatch(r"[0-9]{1,10}", text), f"Invalid 3MF {context}")
    n = int(text)
    need(low <= n <= high, f"Out-of-range 3MF {context}")
    return n


def finite(text, context: str, bound: float = MAX_MM) -> float:
    need(isinstance(text, str) and len(text) <= 64
         and re.fullmatch(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?", text), f"Invalid 3MF {context}")
    f = float(text)
    need(-bound <= f <= bound, f"Non-finite or out-of-range 3MF {context}")
    return f


def parse_transform(value, unit: float):
    if value is None:
        return IDENTITY.copy()
    fields = value.split()
    need(len(fields) == 12, "3MF transform must have 12 numbers")
    a = np.asarray([finite(v, "transform", MAX_MM / min(1, unit)) for v in fields]).reshape(4, 3).T
    a[:, 3] *= unit
    return matrix(np.vstack((a, [0, 0, 0, 1])).ravel().tolist())


def write_transform(m):
    return " ".join(format(value, ".17g") for value in m[:3, :].T.flat)


def parse_bool(value):
    need(value in ("true", "false", "0", "1"), "Invalid 3MF printable attribute")
    return value in ("true", "1")


@dataclass
class Resource:
    name: str
    role: str
    mesh: Mesh | None
    children: list
    filament: str | None
    color: str | None
    annotations: dict


class Models:
    def __init__(self, package: Package, scene: dict, root: str):
        self.package, self.scene, self.root = package, scene, root
        self.parts: dict[str, dict[int, Resource]] = {}
        self.build: list = []
        self.unsupported = set()
        self.annot_count = 0
        self.source_faces = 0
        self.comps = 0

    def annotations(self, n=1):
        self.annot_count += n
        need(self.annot_count <= MAX_ANNOTATIONS, "3MF annotations exceed limit")

    def parse_model(self, name):
        need(len(self.parts) < 32 and name.endswith(".model"), "Invalid or excessive 3MF model-part references")
        root, namespaces = parse_xml(self.package.read(name))
        need(root.tag == c("model"), "3MF model part must use the core namespace")
        for prefix in root.get("requiredextensions", "").split():
            need(namespaces.get(prefix) in (MAT, PROD), "Unsupported required 3MF extension")
        unit_label = root.get("unit", "millimeter")
        need(unit_label in UNITS, "Unsupported 3MF units")
        unit = UNITS[unit_label]
        if name == self.root:
            self.scene["preservation"]["sourceUnits"] = unit_label
        if root.findall(c("metadata")):
            self.unsupported.add("modelMetadata")
        resources = root.findall(c("resources"))
        need(len(resources) == 1 and len(resources[0]) <= 1024, "Invalid or oversized 3MF resources")
        entries = resources[0]
        ids = {}
        materials = {}
        for item in entries:
            rid = uint(item.get("id"), "resource ID", 1)
            need(rid not in ids, "Duplicate 3MF resource ID")
            ids[rid] = item.tag
            if item.tag == c("basematerials"):
                need(0 < len(item) <= 256, "Invalid 3MF base materials")
                options = []
                for base in item:
                    need(base.tag == c("base") and len(self.scene["filaments"]) < 256, "Invalid or excessive 3MF base materials")
                    title = label(base.get("name"), "Material")
                    color = rgba(base.get("displaycolor"))
                    fid = f"filament-{len(self.scene['filaments']) + 1}"
                    self.scene["filaments"].append({"id": fid, "material": material_type(title), "name": title, "color": color[:7],
                                                     **({"opacity": int(color[7:], 16)} if color[-2:] != "FF" else {})})
                    options.append(fid)
                materials[rid] = ("base", options)
            elif item.tag == q(MAT, "colorgroup"):
                need(0 < len(item) <= MAX_ANNOTATIONS, "Invalid 3MF colour group")
                need(all(v.tag == q(MAT, "color") for v in item), "Invalid 3MF colour-group entry")
                materials[rid] = ("color", [rgba(v.get("color")) for v in item])
            elif item.tag != c("object"):
                self.unsupported.add("resource:" + label(item.tag.split("}")[-1], "extension"))
                materials[rid] = ("unsupported", [None] * len(item))
                if item.tag == q(MAT, "texture2d"):
                    need(part_name(item.get("path"), absolute=True) in self.package.entries, "Missing 3MF texture image")
        for item in entries:
            if item.tag == q(MAT, "texture2dgroup"):
                tid = uint(item.get("texid"), "texture ID", 1)
                need(ids.get(tid) == q(MAT, "texture2d"), "3MF texture group references a missing texture")
            elif item.tag == q(MAT, "multiproperties"):
                need(all(uint(v, "resource ID", 1) in materials for v in item.get("pids", "").split()), "Missing 3MF property resource")

        def props(pid, p1, p2=None, p3=None):
            if pid is None:
                need(p1 is None and p2 is None and p3 is None, "3MF property index needs a property resource")
                return None, None
            resource = uint(pid, "property resource ID", 1)
            need(resource in materials, "3MF properties reference a missing material resource")
            kind, options = materials[resource]
            values = [uint(p, "property index", 0, len(options) - 1) for p in (p1, p2 if p2 is not None else p1, p3 if p3 is not None else p1)]
            if kind == "base":
                need(values[0] == values[1] == values[2], "3MF base material cannot vary across a triangle")
                return options[values[0]], None
            if kind == "color":
                return None, [options[v] for v in values]
            return None, None

        result = {}
        for item in entries:
            if item.tag != c("object"):
                continue
            rid = uint(item.get("id"), "object ID", 1)
            name_label = label(item.get("name"), f"Object {rid}")
            role = item.get("type", "model")
            need(role in OBJECT_TYPES, "Unsupported 3MF object type")
            meshes, child_lists = item.findall(c("mesh")), item.findall(c("components"))
            need(len(meshes) + len(child_lists) == 1, "3MF object must contain one mesh or one component list")
            fi, dc = props(item.get("pid"), item.get("pindex"))
            if child_lists:
                need(fi is None and dc is None, "Material defaults on 3MF component containers are unsupported")
                children = []
                for child in child_lists[0]:
                    need(child.tag == c("component") and self.comps < 4096, "Invalid or oversized 3MF component list")
                    self.comps += 1
                    target = part_name(child.get(q(PROD, "path")), True) if q(PROD, "path") in child.attrib else name
                    children.append((target, uint(child.get("objectid"), "component object ID", 1), parse_transform(child.get("transform"), unit)))
                need(bool(children), "Empty 3MF component list")
                result[rid] = Resource(name_label, role, None, children, None, None, {})
                continue
            mesh = meshes[0]
            vertices, triangles = mesh.findall(c("vertices")), mesh.findall(c("triangles"))
            need(len(vertices) == len(triangles) == 1 and 3 <= len(vertices[0]) <= MAX_FACES * 3
                 and 1 <= len(triangles[0]) <= MAX_FACES, "Invalid or oversized 3MF mesh")
            self.source_faces += len(triangles[0])
            need(self.source_faces <= MAX_SCENE_FACES, "3MF source geometry exceeds triangle budget")
            vs = np.empty((len(vertices[0]), 3), dtype=float)
            fs = np.empty((len(triangles[0]), 3), dtype=np.int32)
            for i, v in enumerate(vertices[0]):
                need(v.tag == c("vertex"), "Invalid 3MF vertex element")
                vs[i] = [finite(v.get(k), "vertex coordinate", MAX_MM / unit) * unit for k in ("x", "y", "z")]
            dcolors, fils, vendor = {}, {}, {}
            # The XML triangle order (not the vertex-array order) is the face ID order.
            for i, t in enumerate(triangles[0]):
                need(t.tag == c("triangle"), "Invalid 3MF triangle element")
                fs[i] = [uint(t.get(k), "vertex index", 0, len(vs) - 1) for k in ("v1", "v2", "v3")]
                face = f"f:{i}"
                if any(k in t.attrib for k in ("pid", "p1", "p2", "p3")):
                    # When pid is inherited, an explicit p1 still overrides pindex.
                    pid = t.get("pid", item.get("pid"))
                    p1 = t.get("p1", item.get("pindex") if "pid" not in t.attrib else None)
                    f, color = props(pid, p1, t.get("p2"), t.get("p3"))
                    if f is not None and f != fi:
                        self.annotations()
                        fils[face] = f
                    if color is not None and color != dc:
                        self.annotations()
                        dcolors[face] = color
                retained = {}
                for key, value in t.attrib.items():
                    local = key.split("}")[-1]
                    if key in ("v1", "v2", "v3", "pid", "p1", "p2", "p3"):
                        continue
                    if local in VENDOR_PAINT_KEYS and key in (local, q(BAMBU, local), q(SLIC3R, local)):
                        if re.fullmatch(r"[0-9a-fA-F]{1,256}", value) and local not in retained:
                            retained[local] = value
                        else:
                            self.unsupported.add("unrecognizedVendorPaint")
                    else:
                        self.unsupported.add("triangleExtensions")
                if retained:
                    self.annotations()
                    vendor[face] = retained
            annotations = {k: v for k, v in (("displayColors", dcolors), ("faceFilaments", fils), ("vendor", vendor)) if v}
            result[rid] = Resource(name_label, role, Mesh.make(vs, fs), [], fi, dc[0] if dc else None, annotations)
        self.parts[name] = result

        build = root.findall(c("build"))
        need(len(build) <= 1, "Duplicate 3MF build list")
        if name == self.root:
            need(len(build) == 1 and 0 < len(build[0]) <= MAX_OBJECTS, "Empty or oversized 3MF build list")
            for item in build[0]:
                need(item.tag == c("item"), "Invalid 3MF build item")
                target = part_name(item.get(q(PROD, "path")), True) if q(PROD, "path") in item.attrib else name
                self.build.append((target, uint(item.get("objectid"), "build object ID", 1), parse_transform(item.get("transform"), unit),
                                   parse_bool(item.get("printable", "true"))))
        return result

    def load(self):
        queue = [self.root]
        while queue:
            name = queue.pop()
            if name not in self.parts:
                resources = self.parse_model(name)
                queue.extend(child[0] for r in resources.values() for child in r.children)
                if name == self.root:
                    queue.extend(b[0] for b in self.build)
        verified: dict[tuple, int] = {}
        active = set()

        def visit(part, rid, depth=0):
            need(depth <= MAX_DEPTH and (part, rid) not in active, "Cyclic or too-deep 3MF component graph")
            if (part, rid) in verified:
                return verified[(part, rid)]
            need(rid in self.parts[part], "3MF component references a missing object resource")
            active.add((part, rid))
            r = self.parts[part][rid]
            height = max((1 + visit(n, i, depth + 1) for n, i, _ in r.children), default=0)
            need(depth + height <= MAX_DEPTH, "3MF component graph exceeds depth limit")
            active.remove((part, rid))
            verified[(part, rid)] = height
            return height

        for part, resources in self.parts.items():
            for rid in resources:
                visit(part, rid)
        for part, rid, _, _ in self.build:
            visit(part, rid)

    def leaves(self):
        count, faces, ann = 0, 0, 0
        for bi, (part, rid, root_m, printable) in enumerate(self.build):
            queue = [(part, rid, root_m, [])]
            while queue:
                name, obj_id, m, path = queue.pop()
                res = self.parts[name][obj_id]
                if res.mesh is not None:
                    count += 1
                    faces += len(res.mesh.faces)
                    ann += sum(len(v) for v in res.annotations.values())
                    need(count <= MAX_OBJECTS and faces <= MAX_SCENE_FACES and ann <= MAX_ANNOTATIONS, "3MF build expansion exceeds instance limits")
                    assembly = {"buildKey": f"build-{bi + 1}", "rootMatrix": flat(root_m), "rootName": self.parts[part][rid].name,
                                "sourceObjectId": str(rid), "path": path}
                    yield bi, res, m, printable, assembly, obj_id
                else:
                    for i, (child, child_id, child_m) in reversed(list(enumerate(res.children))):
                        next_m = matrix((m @ child_m).ravel().tolist())
                        step = {"index": i, "matrix": flat(child_m), "name": self.parts[child][child_id].name}
                        queue.append((child, child_id, next_m, [*path, step]))


def declarative_settings(raw) -> dict:
    if not isinstance(raw, dict):
        return {}
    safe = {}
    bounds = {"layer_height": (0.01, 2), "initial_layer_print_height": (0.01, 2), "wall_loops": (0, 32),
              "sparse_infill_density": (0, 100), "enable_support": (0, 1), "brim_width": (0, 50)}
    for key, (lo, hi) in bounds.items():
        val = raw.get(key)
        if isinstance(val, str) and re.fullmatch(r"[0-9]{1,4}(?:\.[0-9]{1,5})?%?", val):
            if val.endswith("%") and key != "sparse_infill_density":
                continue
            val = float(val.rstrip("%"))
        if type(val) in (int, float) and lo <= val <= hi:
            if key in ("wall_loops", "enable_support"):
                if int(val) != val:
                    continue
                val = int(val)
            safe[key] = val
    return safe


def metadata_keys(element):
    out = {}
    for m in element.findall("metadata"):
        k, v = m.get("key"), m.get("value")
        need(k not in out, "Duplicate Bambu/Orca metadata key")
        out[k] = v
    return out


def vendor_layout(pack: Package, model: Models, scene: dict):
    """Translate only allowlisted Bambu/Orca model settings; raw config stays original-only."""
    mapping, parts, objects, source_filaments, roles = {}, {}, {}, [], set()
    if VENDOR_SETTINGS in pack.entries:
        raw = pack.read(VENDOR_SETTINGS, MAX_CONFIG)
        if raw.lstrip().startswith(b"{"):
            cfg = read_json(raw, "3MF project settings JSON")
            if isinstance(cfg, dict):
                safe = declarative_settings(cfg)
                if safe:
                    scene["importedSettings"] = safe
                    finding(scene, "declarativeSettings", "transformed", "Allowlisted values retained for inspection only, not adopted.")
                colors, materials = cfg.get("filament_colour"), cfg.get("filament_type")
                if isinstance(colors, list) and isinstance(materials, list) and len(colors) == len(materials) <= 16:
                    for clr, mat in zip(colors, materials):
                        try:
                            color = rgba(clr)[:7]
                        except GeometryError:
                            source_filaments.append(None)
                            continue
                        need(len(scene["filaments"]) < 256, "Too many logical filaments")
                        fid = f"filament-{len(scene['filaments']) + 1}"
                        scene["filaments"].append({"id": fid, "material": material_type(label(mat, "unknown")), "color": color})
                        source_filaments.append(fid)
        finding(scene, "machineAndExecutableSettings", "unsupported", "Raw slicer settings and printer scripts are original-only; not applied or exported.")
    if VENDOR_LAYOUT not in pack.entries:
        return mapping, parts, objects, source_filaments, roles
    raw = pack.read(VENDOR_LAYOUT, MAX_CONFIG)
    if not raw.lstrip().startswith(b"<"):
        finding(scene, "vendorLayout", "unsupported", "Unrecognized model-settings version; original-only.")
        return mapping, parts, objects, source_filaments, roles
    cfg, _ = parse_xml(raw)
    if cfg.tag != "config":
        finding(scene, "vendorLayout", "unsupported", "Unrecognized model-settings root; original-only.")
        return mapping, parts, objects, source_filaments, roles
    known: dict[int, list[int]] = defaultdict(list)
    for i, (_, rid, _, _) in enumerate(model.build):
        known[rid].append(i)
    for entry in cfg.findall("object"):
        rid = uint(entry.get("id"), "vendor object ID", 1)
        need(rid not in objects, "Duplicate vendor object metadata")
        md = metadata_keys(entry)
        objects[rid] = {k: md[k] for k in ("name", "extruder") if k in md}
        for part in entry.findall("part"):
            pid = uint(part.get("id"), "vendor part ID", 1)
            need((rid, pid) not in parts, "Duplicate vendor part metadata")
            md = metadata_keys(part)
            parts[(rid, pid)] = {k: md[k] for k in ("name", "extruder") if k in md}
            role = part.get("subtype", "normal_part")
            if role != "normal_part":
                roles.add((rid, pid, label(role, "unknown")))
    plates = []
    for plate in cfg.findall("plate"):
        md = metadata_keys(plate)
        plate_id = str(uint(md.get("plater_id", str(len(plates) + 1)), "vendor plate ID", 0, 10000))
        need(all(plate_id != p["id"] for p in plates) and len(plates) < MAX_OBJECTS, "Duplicate or excessive vendor plates")
        plates.append({"id": plate_id, "objectIds": [], "name": label(md.get("plater_name"), f"Plate {plate_id}")})
        for instance in plate.findall("model_instance"):
            md = metadata_keys(instance)
            rid = uint(md.get("object_id"), "vendor instance object ID", 1)
            ordinal = uint(md.get("instance_id", "0"), "vendor instance index", 0, MAX_OBJECTS)
            need(rid in known and ordinal < len(known[rid]), "Vendor plate refers to a missing build instance")
            bi = known[rid][ordinal]
            need(bi not in mapping, "Vendor build instance is assigned to multiple plates")
            mapping[bi] = plate_id
    if plates:
        fallback = "unassigned"
        if len(mapping) < len(model.build):
            need(len(plates) < MAX_OBJECTS, "Too many 3MF plates")
            plates.append({"id": fallback, "name": "Unassigned", "objectIds": []})
            mapping.update({bi: fallback for bi in range(len(model.build)) if bi not in mapping})
        scene["plates"] = plates
        finding(scene, "vendorPlates", "transformed", "Known Bambu/Orca plate/instance records mapped to scene plates.")
    finding(scene, "vendorModelSettings", "transformed", "Names and known logical filament assignments are supported; unknown settings and assemble data are original-only.")
    return mapping, parts, objects, source_filaments, roles


def unresolved(value):
    need(isinstance(value, list) and len(value) <= 32, "Invalid unresolved annotations")
    result = []
    for rec in value:
        need(isinstance(rec, dict) and isinstance(rec.get("geometryRevision"), str)
             and re.fullmatch(r"[0-9a-f]{64}", rec["geometryRevision"]), "Invalid unresolved annotation revision")
        counts = rec.get("counts")
        need(isinstance(counts, dict) and 0 < len(counts) <= len(FACE_LAYERS) and all(k in FACE_LAYERS and type(n) is int
             and 0 < n <= MAX_ANNOTATIONS for k, n in counts.items()), "Invalid unresolved annotation counts")
        result.append({"geometryRevision": rec["geometryRevision"], "counts": counts, "reason": label(rec.get("reason"), "topology changed")})
    return result


def own_metadata(pkg, scene, build_count):
    doc = read_json(pkg.read(OWN_META, MAX_CONFIG), "Vocs 3MF metadata")
    need(isinstance(doc, dict) and doc.get("schemaVersion") == 1, "Unsupported Vocs 3MF metadata version")
    pls, fis, items = doc.get("plates"), doc.get("filaments"), doc.get("items")
    need(isinstance(pls, list) and 0 < len(pls) <= MAX_OBJECTS and isinstance(fis, list) and len(fis) <= 256
         and isinstance(items, list) and len(items) == build_count and all(isinstance(i, dict) for i in items), "Invalid Vocs 3MF metadata")
    scene["plates"] = []
    for p in pls:
        need(isinstance(p, dict), "Invalid Vocs 3MF plate")
        key = identifier(p.get("id"), "plate ID")
        need(all(key != other["id"] for other in scene["plates"]), "Duplicate Vocs 3MF plate ID")
        scene["plates"].append({"id": key, "name": label(p.get("name"), f"Plate {key}"), "objectIds": []})
    scene["filaments"] = []
    for f in fis:
        need(isinstance(f, dict), "Invalid Vocs 3MF filament")
        fid = identifier(f.get("id"), "filament ID")
        opacity = f.get("opacity", 255)
        need(type(opacity) is int and 0 <= opacity <= 255, "Invalid filament opacity")
        scene["filaments"].append({"id": fid, "material": identifier(f.get("material"), "filament material"),
                                   "color": rgba(f.get("color"))[:7], **({"opacity": opacity} if opacity != 255 else {}),
                                   "name": label(f.get("name"), f["material"])})
    scene["importedSettings"] = declarative_settings(doc.get("importedSettings"))
    if not scene["importedSettings"]:
        scene.pop("importedSettings")
    finding(scene, "safeProjectMetadata", "retained", "Version 1 plates, logical filaments, face annotations and declarative settings restored.")
    return items


def import_3mf(data: bytes, filename: str, artifacts: Artifacts) -> dict:
    scene = make_scene(filename, "3mf")
    check_directory(data)
    try:
        with zipfile.ZipFile(io.BytesIO(data), "r") as z:
            pkg = Package(z)
            root, inferred = pkg.discover()
            if inferred:
                finding(scene, "packageRelationship", "transformed", "Standard model path used because package has no root relationship list.")
            model = Models(pkg, scene, root)
            model.load()
            own = own_metadata(pkg, scene, len(model.build)) if OWN_META in pkg.entries else None
            layout, parts, names, vendor_filaments, roles = ({}, {}, {}, [], set()) if own is not None else vendor_layout(pkg, model, scene)
            roles = {(r, p): v for r, p, v in roles}
            _, plates, fis = require_scene(scene)
            ordinal: dict[int, int] = defaultdict(int)
            total_annotations = 0
            for bi, res, m, printable, assembly, rid in model.leaves():
                ref = (int(assembly["sourceObjectId"]), rid)
                obj = new_object(f"obj-{len(scene['objects']) + 1:04d}", res.name, transform=m)
                obj["assembly"] = assembly
                obj["partId"] = f"part-{obj['objectId']}"
                obj["objectType"] = res.role
                obj["printable"] = printable
                if ref in roles:
                    obj["vendorPartRole"] = roles[ref]
                    obj["printable"] = False  # never reinterpret an unrecognized modifier as positive model geometry
                patch = {**names.get(ref[0], {}), **parts.get(ref, {})}
                if "name" in patch and (ref in parts or not assembly["path"]):
                    obj["name"] = label(patch["name"], res.name)
                obj["geometryRevision"] = digest(stl_bytes(res.mesh))
                if own is None:
                    plate_id = layout.get(bi, scene["plates"][0]["id"])
                    fi, dc = res.filament, res.color
                    tool = patch.get("extruder")
                    if isinstance(tool, str) and re.fullmatch(r"[1-9][0-9]?", tool) and int(tool) <= len(vendor_filaments):
                        fi = vendor_filaments[int(tool) - 1] or fi
                    annotations = res.annotations.copy()
                else:
                    item = own[bi]
                    plate_id = identifier(item.get("plate"), "plate ID")
                    leaves = item.get("leaves")
                    need(isinstance(leaves, list) and ordinal[bi] < len(leaves) <= MAX_OBJECTS, "Vocs 3MF metadata leaf alignment mismatch")
                    meta = leaves[ordinal[bi]]
                    need(isinstance(meta, dict) and meta.get("geometryRevision") == obj["geometryRevision"], "Stale Vocs 3MF metadata geometry revision")
                    fi, dc = meta.get("filamentId"), meta.get("displayColor")
                    annotations = meta.get("annotations", {})
                    need(isinstance(annotations, dict), "Invalid Vocs 3MF annotation set")
                    if "printable" in meta:
                        need(type(meta["printable"]) is bool, "Invalid Vocs 3MF printable flag")
                        obj["printable"] = meta["printable"] and printable
                    omitted = meta.get("omittedFeatures", [])
                    need(isinstance(omitted, list) and len(omitted) <= len(NON_3MF_FEATURES) and
                         all(k in NON_3MF_FEATURES.values() for k in omitted), "Invalid Vocs 3MF omission report")
                    model.unsupported.update(omitted)
                    if "vendorPartRole" in meta:
                        obj["vendorPartRole"] = label(meta["vendorPartRole"], "unknown")
                        obj["printable"] = False
                    if "unresolvedAnnotations" in meta:
                        obj["unresolvedAnnotations"] = unresolved(meta["unresolvedAnnotations"])
                ordinal[bi] += 1
                if fi is not None:
                    need(isinstance(fi, str) and fi in fis, "3MF object references a missing logical filament")
                    obj["filamentId"] = fi
                if dc is not None:
                    obj["displayColor"] = rgba(dc)
                if annotations:
                    obj["annotations"] = {**annotations, "geometryRevision": obj["geometryRevision"]}
                need(plate_id in plates, "3MF build item references a missing plate")
                valid_annotations(obj, len(res.mesh.faces), fis)
                total_annotations += annotation_count(obj)
                need(total_annotations <= MAX_ANNOTATIONS, "3MF annotations exceed scene limit")
                artifacts.mesh(obj, res.mesh, fis)
                scene["objects"].append(obj)
                plates[plate_id]["objectIds"].append(obj["objectId"])
            if own is not None:
                for bi, item in enumerate(own):
                    need(isinstance(item.get("leaves"), list) and len(item["leaves"]) == ordinal[bi], "Vocs 3MF metadata leaf alignment mismatch")
            if roles or any("vendorPartRole" in o for o in scene["objects"]):
                finding(scene, "vendorModifiers", "unsupported", "Unmapped vendor part roles are retained nonprintable, not emitted as positive model geometry.")
            if any(o.get("annotations", {}).get("vendor") for o in scene["objects"]):
                finding(scene, "vendorTrianglePaint", "retained", "Recognized encodings retained as inert face metadata; engine-specific painting is not verified.")
            for k in sorted(model.unsupported)[:32]:
                finding(scene, k, "unsupported", "Only the supported geometry and properties were converted; remainder stays in original.")
            other = sorted(set(pkg.entries) - pkg.used)
            if other:
                scene["preservation"]["originalOnlyParts"] = other
                finding(scene, "additionalParts", "unsupported", "Unparsed archive parts are original-only, never copied into derived archives.")
            finding(scene, "geometryComponentsAndTransforms", "transformed", "Core build and component instances retained as an editable hierarchy in millimetres.")
            if scene["filaments"]:
                finding(scene, "logicalMaterials", "transformed", "Supported base materials mapped to logical filaments; no physical spool assigned.")
                if own is None:
                    # Native project files keep stable logical IDs; derived IDs for
                    # standard/vendor imports must not collide with another palette.
                    prefix = digest(data)[:16]
                    rename = {f["id"]: f"{prefix}-{f['id']}" for f in scene["filaments"]}
                    for f in scene["filaments"]:
                        f["id"] = rename[f["id"]]
                    for obj in scene["objects"]:
                        if "filamentId" in obj:
                            obj["filamentId"] = rename[obj["filamentId"]]
                        face_filaments = obj.get("annotations", {}).get("faceFilaments")
                        if face_filaments:
                            obj["annotations"]["faceFilaments"] = {index: rename[fid] for index, fid in face_filaments.items()}
            return scene
    except (zipfile.BadZipFile, NotImplementedError, OSError, EOFError, RuntimeError, UnicodeDecodeError, zlib.error) as exc:
        raise GeometryError("Malformed or unsupported 3MF package") from exc


def write_3mf(scene: dict, assets: dict[str, Path], path: Path, plate: str | None = None) -> None:
    """Write editable project data, never executable slicer settings or toolpaths."""
    objects, plates, filaments = require_scene(scene)
    if plate is not None:
        need(isinstance(plate, str) and plate in plates, "Unknown plate")
    chosen = list(plates.values()) if plate is None else [plates[plate]]
    # Declare namespaces on the root, without changing ElementTree's global registry.
    root = ET.Element("model", {"xmlns": CORE, "xmlns:m": MAT, "unit": "millimeter", XML_SPACE + "lang": "en-US"})
    resources, build = ET.SubElement(root, "resources"), ET.SubElement(root, "build")
    if filaments:
        base = ET.SubElement(resources, "basematerials", id="1")
        for fi in filaments.values():
            color = rgba(fi["color"])
            if "opacity" in fi:
                opacity = fi["opacity"]
                need(type(opacity) is int and 0 <= opacity <= 255, "Invalid filament opacity")
                color = color[:7] + f"{opacity:02X}"
            ET.SubElement(base, "base", name=label(fi.get("name"), fi["material"]), displaycolor=color)
    fi_indices = {f: str(i) for i, f in enumerate(filaments)}
    cg = ET.SubElement(resources, "m:colorgroup", id="2")
    color_indices = {}
    next_id = 3
    cached = {}
    groups: dict[tuple, dict] = {}
    budget, abudget = MAX_SCENE_FACES, MAX_ANNOTATIONS

    def color_index(val):
        color = rgba(val)
        if color not in color_indices:
            color_indices[color] = str(len(color_indices))
            ET.SubElement(cg, "m:color", color=color)
        return color_indices[color]

    def layout(o):
        a = o.get("assembly")
        world = matrix(o["matrix"])
        if a is None:
            return ("individual", o["objectId"]), world, label(o.get("name")), [], world
        need(isinstance(a, dict) and isinstance(a.get("path"), list) and len(a["path"]) <= MAX_DEPTH, "Invalid scene assembly path")
        key = identifier(a.get("buildKey"), "assembly build key")
        if not a["path"]:
            return ("individual", o["objectId"]), world, label(o.get("name")), [], world
        return ("assembly", key), matrix(a.get("rootMatrix")), label(a.get("rootName")), a["path"], world

    for p in chosen:
        for oid in p["objectIds"]:
            obj = objects[oid]
            mesh = mesh_asset(obj, assets)
            budget -= len(mesh.faces)
            valid_annotations(obj, len(mesh.faces), filaments)
            abudget -= annotation_count(obj)
            need(budget >= 0 and abudget >= 0, "3MF output exceeds scene geometry limits")
            key, root_m, root_name, route, world = layout(obj)
            printable = obj.get("printable", True)
            need(type(printable) is bool, "Invalid printable flag")
            # Do not place a modifier or other disabled leaf inside a printable build item.
            # Mixed-printability hierarchies are split into separate logical build instances.
            key = (p["id"], key, printable)
            group = groups.setdefault(key, {"matrix": root_m, "name": root_name, "children": {}, "plate": p["id"], "printable": printable})
            need(np.array_equal(root_m, group["matrix"]), "Inconsistent assembly root transform")
            branch = group
            parent_m = root_m
            for step_index, step in enumerate(route):
                need(isinstance(step, dict) and type(step.get("index")) is int and 0 <= step["index"] <= 4095, "Invalid assembly index")
                local = matrix(step.get("matrix"))
                composed = parent_m @ local
                if step_index == len(route) - 1 and not np.allclose(composed, world, rtol=0, atol=1e-12):
                    local = np.linalg.inv(parent_m) @ world
                    local[3] = [0, 0, 0, 1]
                    matrix(flat(local))
                branch = branch["children"].setdefault(step["index"], {"matrix": local, "name": label(step.get("name")), "children": {}})
                need(np.array_equal(local, branch["matrix"]), "Inconsistent assembly component transform")
                parent_m = composed
            need(not branch["children"] and "mesh" not in branch, "Duplicate assembly path")
            branch.update(mesh=mesh, obj=obj)

    need(groups, "No geometry on the selected plates")

    def emit(branch, leaves):
        nonlocal next_id
        if "mesh" in branch:
            need(not branch["children"], "A scene assembly leaf also has children")
            obj, mesh = branch["obj"], branch["mesh"]
            name = label(obj.get("name"))
            role = obj.get("objectType", "model")
            need(isinstance(role, str) and role in OBJECT_TYPES, "Invalid core 3MF object type")
            fi = obj.get("filamentId")
            disp = obj.get("displayColor")
            ann = {k: v for k, v in obj.get("annotations", {}).items() if k in FACE_LAYERS and v}
            meta = {"geometryRevision": obj["geometryRevision"], "annotations": ann}
            if fi is not None:
                meta["filamentId"] = fi
            if disp is not None:
                meta["displayColor"] = rgba(disp)
            if "unresolvedAnnotations" in obj:
                meta["unresolvedAnnotations"] = unresolved(obj["unresolvedAnnotations"])
            if "vendorPartRole" in obj:
                meta["vendorPartRole"] = label(obj["vendorPartRole"], "unknown")
            omitted = [code for field, code in NON_3MF_FEATURES.items() if field in obj]
            if omitted:
                meta["omittedFeatures"] = omitted
            leaves.append(meta)
            key = ("mesh", obj["geometryRevision"], name, role, fi, disp,
                   digest(json_bytes([ann.get("faceFilaments", {}), ann.get("displayColors", {})])))
            if key not in cached:
                rid = str(next_id)
                next_id += 1
                cached[key] = rid
                element = ET.SubElement(resources, "object", id=rid, name=name, type=role)
                if fi is not None:
                    element.attrib.update(pid="1", pindex=fi_indices[fi])
                elif disp is not None:
                    element.attrib.update(pid="2", pindex=color_index(disp))
                node = ET.SubElement(element, "mesh")
                vs, fs = ET.SubElement(node, "vertices"), ET.SubElement(node, "triangles")
                for xyz in mesh.vertices:
                    vals = [format(x, ".9g") for x in xyz]
                    ET.SubElement(vs, "vertex", dict(zip(("x", "y", "z"), vals)))
                for i, f in enumerate(mesh.faces):
                    t = dict(zip(("v1", "v2", "v3"), [str(v) for v in f]))
                    face = f"f:{i}"
                    if face in ann.get("faceFilaments", {}):
                        t.update(pid="1", p1=fi_indices[ann["faceFilaments"][face]])
                    elif face in ann.get("displayColors", {}) and fi is None:
                        colors = ann["displayColors"][face]
                        t.update(pid="2", p1=color_index(colors[0]), p2=color_index(colors[1]), p3=color_index(colors[2]))
                    ET.SubElement(fs, "triangle", t)
            return cached[key]
        children = [(emit(child, leaves), write_transform(child["matrix"])) for _, child in sorted(branch["children"].items())]
        need(children, "Empty assembly group")
        key = ("group", branch["name"], tuple(children))
        if key not in cached:
            rid = str(next_id)
            next_id += 1
            cached[key] = rid
            element = ET.SubElement(resources, "object", id=rid, name=branch["name"], type="model")
            comp = ET.SubElement(element, "components")
            for objid, trans in children:
                ET.SubElement(comp, "component", objectid=objid, transform=trans)
        return cached[key]

    layout_items = []
    for group in groups.values():
        leaves = []
        rid = emit(group, leaves)
        ET.SubElement(build, "item", objectid=rid, transform=write_transform(group["matrix"]), printable="true" if group["printable"] else "false")
        layout_items.append({"plate": group["plate"], "leaves": leaves})
    if len(cg) == 0:
        resources.remove(cg)
        root.attrib.pop("xmlns:m")
    need(len(resources) <= 1024, "3MF output exceeds resource limit")
    ct = ET.Element("Types", xmlns=CT)
    for ext, mime in (("rels", "application/vnd.openxmlformats-package.relationships+xml"),
                      ("model", "application/vnd.ms-package.3dmanufacturing-3dmodel+xml"), ("json", "application/json")):
        ET.SubElement(ct, "Default", Extension=ext, ContentType=mime)
    rel = ET.Element("Relationships", xmlns=REL)
    ET.SubElement(rel, "Relationship", Target="/" + MODEL_PART, Id="model", Type=MREL)
    meta = {"schemaVersion": 1, "plates": [{"id": p["id"], "name": label(p.get("name"), f"Plate {p['id']}")} for p in chosen],
            "filaments": [{k: f[k] for k in ("id", "material", "name", "color", "opacity") if k in f} for f in filaments.values()],
            "items": layout_items, "importedSettings": declarative_settings(scene.get("importedSettings"))}
    model_xml = ET.tostring(root, encoding="utf-8", xml_declaration=True)
    own_json = json_bytes(meta)
    need(len(model_xml) <= MAX_MEMBER and len(own_json) <= MAX_CONFIG, "3MF export exceeds byte limits")
    members = {"[Content_Types].xml": ET.tostring(ct, encoding="utf-8", xml_declaration=True),
               "_rels/.rels": ET.tostring(rel, encoding="utf-8", xml_declaration=True), MODEL_PART: model_xml, OWN_META: own_json}
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".tmp", delete=False) as handle:
            temp = Path(handle.name)
            with zipfile.ZipFile(handle, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
                for name, data in members.items():
                    info = zipfile.ZipInfo(name)
                    info.compress_type = zipfile.ZIP_DEFLATED
                    archive.writestr(info, data)
        os.replace(temp, path)
    finally:
        if temp is not None:
            temp.unlink(missing_ok=True)
