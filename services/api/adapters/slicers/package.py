"""Bounded OPC/3MF readers for reviewed geometry and the pinned Bambu result."""

from collections import Counter
from dataclasses import dataclass
from io import BytesIO
import math
from pathlib import Path
import re
import stat
from xml.etree import ElementTree as ET
from zipfile import BadZipFile, ZIP_DEFLATED, ZIP_STORED, ZipFile
import zlib

from .errors import SliceError
from .presets import PROFILE_LIMIT, bounded_read, load_json

ZIP_BYTES = 64 * 1024**2
MEMBER_BYTES = 32 * 1024**2
MAX_FACES = 250_000
MODEL = "3D/3dmodel.model"
CT = "[Content_Types].xml"
ROOT_RELS = "_rels/.rels"
OWN_META = "Metadata/vocs.geometry.v1.json"
CORE = "{http://schemas.microsoft.com/3dmanufacturing/core/2015/02}"
PROD = "{http://schemas.microsoft.com/3dmanufacturing/production/2015/06}"
REL = "{http://schemas.openxmlformats.org/package/2006/relationships}"
TYPES = "{http://schemas.openxmlformats.org/package/2006/content-types}"
MODEL_REL = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"
MODEL_TYPE = "application/vnd.ms-package.3dmanufacturing-3dmodel+xml"
RELS_TYPE = "application/vnd.openxmlformats-package.relationships+xml"
_NAME = re.compile(r"[A-Za-z0-9_ .\[\]-]+\Z")
_SAFE_METADATA = {"Title", "Description", "Designer", "Application", "Copyright", "License",
                  "CreationDate", "ModificationDate"}


def need(ok, detail):
    if not ok:
        raise ValueError(detail)


def finite(value, lo, hi):
    need(type(value) in {int, float, str} and (not isinstance(value, str) or
         re.fullmatch(r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?", value)), "Invalid numeric field")
    result = float(value)
    need(math.isfinite(result) and lo <= result <= hi, "Number outside format limits")
    return result


def natural(value, lo=0, hi=MAX_FACES):
    need(type(value) is str and re.fullmatch(r"[0-9]{1,9}", value), "Invalid integer field")
    n = int(value)
    need(lo <= n <= hi, "Integer outside format limits")
    return n


def xml(data):
    text = data.decode("utf-8-sig")
    need("\x00" not in text and "<!" not in text, "Unsupported XML declaration")
    decl = re.match(r"<\?xml[^?]*encoding=['\"]([^'\"]+)['\"]", text)
    need(not decl or decl[1].lower() == "utf-8", "Non-UTF-8 XML")
    return ET.fromstring(text)


def _member_name(name):
    return (len(name) <= 200 and all(p not in {".", ".."} and _NAME.fullmatch(p)
            and p == p.strip() and not p.endswith(".") for p in name.split("/")))


class Package:
    def __init__(self, source: bytes):
        self.source = source

    def __enter__(self):
        need(self.source.startswith(b"PK\x03\x04"), "Not a ZIP package")
        self.zip = ZipFile(BytesIO(self.source))
        try:
            entries = self.zip.infolist()
            need(0 < len(entries) <= 256 and not self.zip.comment, "Unexpected ZIP layout")
            self.names = set()
            total = 0
            for info in entries:
                name = info.filename
                need(name == info.orig_filename and _member_name(name) and name.casefold() not in self.names,
                     "Unsafe or duplicate package member")
                self.names.add(name.casefold())
                mode = stat.S_IFMT(info.external_attr >> 16)
                need(mode in {0, stat.S_IFREG} and not info.external_attr & 0x410,
                     "Linked or non-file package member")
                need(not info.flag_bits & 0x1 and info.compress_type in {ZIP_STORED, ZIP_DEFLATED},
                     "Unsupported ZIP member encoding")
                need(info.file_size <= MEMBER_BYTES, "Package member too large")
                total += info.file_size
            need(total <= 128 * 1024**2, "Package expands past its byte limit")
            need(not any("/".join(name.split("/")[:i]) in self.names for name in self.names
                         for i in range(1, name.count("/") + 1)), "Conflicting ZIP members")
            self.names = {i.filename for i in entries}
            return self
        except BaseException:
            self.zip.close()
            raise

    def __exit__(self, *_):
        self.zip.close()

    def read(self, name, limit=MEMBER_BYTES):
        info = self.zip.getinfo(name)
        need(info.file_size <= limit, "Package part too large")
        with self.zip.open(info) as stream:
            data = stream.read(limit + 1)
        need(len(data) == info.file_size, "Truncated or oversized package part")
        return data

    def xml(self, name, limit=MEMBER_BYTES):
        return xml(self.read(name, limit))

    def check_relationships(self, name):
        root = self.xml(name, 128 * 1024)
        need(root.tag == REL + "Relationships" and not root.attrib, "Invalid relationships part")
        ids, links = set(), []
        for element in root:
            attrs = element.attrib
            target = attrs.get("Target", "")
            need(element.tag == REL + "Relationship" and set(attrs) == {"Id", "Target", "Type"}
                 and attrs["Id"] and attrs["Id"] not in ids and not len(element)
                 and target.startswith("/") and target[1:] in self.names,
                 "External, missing or invalid package relationship")
            ids.add(attrs["Id"])
            links.append((attrs["Type"], target[1:]))
        return links

    def check_root(self, *, input_only=False):
        types = self.xml(CT, 32 * 1024)
        need(types.tag == TYPES + "Types" and not types.attrib, "Invalid OPC content types")
        entries = {}
        for element in types:
            need(element.tag == TYPES + "Default" and set(element.attrib) == {"Extension", "ContentType"}
                 and not len(element) and element.get("Extension") not in entries, "Unexpected content type entry")
            entries[element.get("Extension")] = element.get("ContentType")
        need(entries.get("model") == MODEL_TYPE and entries.get("rels") == RELS_TYPE, "Missing required content types")
        links = self.check_relationships(ROOT_RELS)
        need([target for kind, target in links if kind == MODEL_REL] == [MODEL], "Missing or ambiguous model relationship")
        if input_only:
            expected = {"model": MODEL_TYPE, "rels": RELS_TYPE}
            if OWN_META in self.names:
                expected["json"] = "application/json"
            need(entries == expected and links == [(MODEL_REL, MODEL)], "Non-geometry payload in input package")
        else:
            need(entries.get("gcode") == "text/x.gcode", "Missing G-code content type")


@dataclass(frozen=True)
class MeshInfo:
    faces: int
    low: tuple[float, float, float]
    high: tuple[float, float, float]


def _children(node, tags):
    return [x.tag for x in node] == [CORE + tag for tag in tags]


def _model(pkg, name, *, input_only):
    root = pkg.xml(name)
    need(root.tag == CORE + "model" and root.get("unit", "millimeter") == "millimeter",
         "Only millimetre 3MF models are supported")
    if input_only:
        need(set(root.attrib) <= {"unit", "{http://www.w3.org/XML/1998/namespace}lang"},
             "Unsupported model settings or extensions")
    for metadata in root.findall(CORE + "metadata"):
        need(not input_only or (set(metadata.attrib) == {"name"} and metadata.get("name") in _SAFE_METADATA
             and not len(metadata) and len(metadata.text or "") <= 1024), "Unsupported 3MF metadata")
    children = [x for x in root if x.tag != CORE + "metadata"]
    need([x.tag for x in children] == [CORE + "resources", CORE + "build"], "Unexpected model structure")
    resources, build = children
    need(0 < len(resources) <= 128 and len(build) <= 128, "Missing or oversized model")
    objects = {}
    for node in resources:
        object_id = natural(node.get("id"), 1, 999_999_999)
        need(node.tag == CORE + "object" and object_id not in objects and node.get("type", "model") == "model",
             "Unsupported or duplicate model resource")
        if input_only:
            need(set(node.attrib) <= {"id", "type", "name", "partnumber"}, "Unsupported object settings or annotations")
        objects[object_id] = node
    return objects, build


def _transform(text):
    if text is None:
        return (1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0)
    values = text.split()
    need(len(values) == 12, "Invalid 3MF affine transform")
    return tuple(finite(x, -1e6, 1e6) for x in values)


def _apply(m, p):
    x, y, z = p
    return tuple(m[i] * x + m[i + 3] * y + m[i + 6] * z + m[i + 9] for i in range(3))


def _mesh(node, transform, remaining, *, input_only):
    need(_children(node, ("mesh",)) and _children(node[0], ("vertices", "triangles")), "Expected a triangle mesh")
    vertices, triangles = node[0]
    need(3 <= len(vertices) <= 3 * remaining and 0 < len(triangles) <= remaining, "Oversized or empty mesh")
    points = []
    for vertex in vertices:
        need(vertex.tag == CORE + "vertex" and set(vertex.attrib) == {"x", "y", "z"} and not len(vertex),
             "Invalid mesh vertex or annotation")
        points.append(transform(tuple(finite(vertex.get(axis), -1e6, 1e6) for axis in "xyz")))
    # STL-derived meshes may repeat vertex coordinates. Weld exact coordinates for topology validation only.
    indices, edge_use, used = {point: i for i, point in enumerate(points)}, Counter(), set()
    for triangle in triangles:
        need(triangle.tag == CORE + "triangle" and set(triangle.attrib) == {"v1", "v2", "v3"} and not len(triangle),
             "Invalid mesh face or annotation")
        a, b, c = (indices[points[natural(triangle.get(key), hi=len(points)-1)]] for key in ("v1", "v2", "v3"))
        need(len({a, b, c}) == 3, "A face collapses to a line or point")
        used.update((a, b, c))
        if input_only:
            for u, v in ((a, b), (b, c), (c, a)):
                edge_use[u, v] += 1
    need(not input_only or all(count == edge_use[v, u] == 1 for (u, v), count in edge_use.items()),
         "Mesh is open, non-manifold or inconsistently wound")
    axis_values = tuple(zip(*(points[i] for i in used)))
    low, high = tuple(map(min, axis_values)), tuple(map(max, axis_values))
    need(all(b - a > 0.001 for a, b in zip(low, high)), "Mesh has no 3D extent")
    return MeshInfo(len(triangles), low, high)


def meshes(pkg, *, input_only):
    objects, build = _model(pkg, MODEL, input_only=input_only)
    need(len(build) > 0, "No printable instances in the selected plate")
    seen, items, remaining = set(), [], MAX_FACES
    component_paths = set()
    for item in build:
        need(item.tag == CORE + "item" and not len(item) and item.get("printable", "1") in ("1", "true"),
             "Unsupported build item")
        if input_only:
            need(set(item.attrib) <= {"objectid", "transform", "printable"}, "Unexpected build item annotation")
        object_id = natural(item.get("objectid"), 1, 999_999_999)
        if input_only and object_id in seen:
            raise SliceError("unsupported_geometry_layout", "Export each placed instance as its own mesh before slicing.")
        seen.add(object_id)
        obj, matrix = objects[object_id], _transform(item.get("transform"))
        component_matrix = None
        if not input_only and _children(obj, ("components",)):
            need(len(obj[0]) == 1 and obj[0][0].tag == CORE + "component", "Unsupported output component layout")
            comp = obj[0][0]
            path = comp.get(PROD + "path", "")
            need(re.fullmatch(r"/3D/Objects/object_[0-9]+\.model", path) and path[1:] in pkg.names,
                 "Invalid output component path")
            component_paths.add(path[1:])
            parts, sub_build = _model(pkg, path[1:], input_only=False)
            need(not len(sub_build), "Unexpected component build")
            obj = parts[natural(comp.get("objectid"), 1, 999_999_999)]
            component_matrix = _transform(comp.get("transform"))

        def transform(point, primary=matrix, component=component_matrix):
            return _apply(primary, _apply(component, point) if component is not None else point)

        info = _mesh(obj, transform, remaining, input_only=input_only)
        remaining -= info.faces
        items.append(info)
    need(seen == set(objects), "3MF has unreferenced resources")
    if component_paths:
        links = pkg.check_relationships("3D/_rels/3dmodel.model.rels")
        need(set(links) == {(MODEL_REL, path) for path in component_paths} and len(links) == len(component_paths),
             "Output component relationships do not match the model")
    return items


FORMAT_ERRORS = (ValueError, KeyError, TypeError, AttributeError, OverflowError, OSError,
                 RuntimeError, RecursionError, BadZipFile, zlib.error, ET.ParseError)


def _check_scene_metadata(pkg, model_count):
    meta = load_json(pkg.read(OWN_META, PROFILE_LIMIT))
    if (set(meta) != {"schemaVersion", "plates", "filaments", "items", "importedSettings"}
            or type(meta.get("schemaVersion")) is not int or meta["schemaVersion"] != 1
            or meta.get("filaments") != [] or meta.get("importedSettings") != {}):
        raise SliceError("unsupported_annotations", "The geometry export contains unsupported filament assignments or imported settings.")
    plates, items = meta["plates"], meta["items"]
    need(isinstance(plates, list) and isinstance(items, list) and len(plates) == 1 and len(items) == model_count,
         "Unexpected geometry export layout")
    pid = plates[0].get("id")
    need(isinstance(pid, str) and 0 < len(pid) <= 160, "Invalid source plate ID")
    for item in items:
        need(set(item) == {"plate", "leaves"} and item["plate"] == pid and len(item["leaves"]) == 1,
             "Unexpected geometry export object layout")
        row = item["leaves"][0]
        if set(row) != {"geometryRevision", "annotations"} or row.get("annotations") != {}:
            raise SliceError("unsupported_annotations", "The geometry export contains unsupported material, paint, role or seam settings.")
        need(isinstance(row["geometryRevision"], str), "Invalid geometry revision")


def read_input(path: Path, envelope):
    try:
        data = bounded_read(path, ZIP_BYTES)
        with Package(data) as pkg:
            required = {MODEL, CT, ROOT_RELS}
            if pkg.names not in (required, required | {OWN_META}):
                raise SliceError("unsupported_annotations", "Only geometry-only 3MF is supported; embedded settings and annotations must be removed explicitly.")
            pkg.check_root(input_only=True)
            geometry = meshes(pkg, input_only=True)
            if OWN_META in pkg.names:
                _check_scene_metadata(pkg, len(geometry))
            # Repack to keep caller-supplied ZIP headers and app metadata out of the native reader.
            ct = ET.Element("Types", xmlns=TYPES[1:-1])
            for ext, mime in (("rels", RELS_TYPE), ("model", MODEL_TYPE)):
                ET.SubElement(ct, "Default", Extension=ext, ContentType=mime)
            model = pkg.read(MODEL)
            root = xml(model)
            build = root.find(CORE + "build")
            # This Bambu build interprets the valid core boolean spelling 'true' as not printable.
            # Normalize only that spelling; coordinates, transforms and topology are unchanged.
            if any(item.get("printable") == "true" for item in build):
                for item in build:
                    if item.get("printable") == "true":
                        item.set("printable", "1")
                for element in root.iter():
                    element.tag = element.tag.removeprefix(CORE)
                root.set("xmlns", CORE[1:-1])
                model = ET.tostring(root, encoding="utf-8", xml_declaration=True)
            staged = BytesIO()
            with ZipFile(staged, "w", ZIP_DEFLATED) as dest:
                dest.writestr(CT, ET.tostring(ct, encoding="utf-8", xml_declaration=True))
                dest.writestr(ROOT_RELS, pkg.read(ROOT_RELS, 128 * 1024))
                dest.writestr(MODEL, model)
    except FORMAT_ERRORS as exc:
        raise SliceError("invalid_geometry", "Expected a bounded, closed, millimetre geometry-only 3MF with no embedded settings or annotations.") from exc
    if any(not envelope.contains(p) for obj in geometry for p in (obj.low, obj.high)):
        raise SliceError("out_of_envelope", "The submitted geometry falls outside the approved build envelope.")
    return data, staged.getvalue(), geometry


def compare_meshes(expected, actual):
    remaining = list(actual)
    for obj in expected:
        match = next((i for i, item in enumerate(remaining) if obj.faces == item.faces and all(
            abs(a - b) <= 0.025 for a, b in zip(obj.low + obj.high, item.low + item.high))), None)
        need(match is not None, "An intended object was dropped, transformed or had faces removed")
        remaining.pop(match)
    need(not remaining, "Unexpected objects in output geometry")