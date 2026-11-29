"""STEP boundary: local P21 data only, no external documents or CAD source code."""

from __future__ import annotations

import io
import os
import re
import tempfile
from pathlib import Path

import numpy as np

from ._core import (
    MAX_MM, MAX_OBJECTS, MAX_SCENE_FACES, Artifacts, GeometryError, Mesh, digest, finding,
    bounds_fields, label, make_scene, matrix, mesh_asset, need, new_object, read_data, require_scene,
)

STEP_LIMIT = 24 * 1024 * 1024
_ENTITY_LIMIT = 160_000
# Quoted strings/comments are tokenized before interpreting a reference or keyword.
_TOKEN = re.compile(r"\s+|/\*[\s\S]*?\*/|'(?:[^']|'')*'|\"[0-9A-F]*\"|#[0-9]{1,10}|"
                    r"\.[A-Z_][A-Z0-9_]*\.|[A-Z_][A-Z0-9_-]*|"
                    r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?|[=(),$*;]", re.ASCII)
_SAFE_ID = re.compile(r"#[0-9]+\Z")
_ENTITY = re.compile(r"[A-Z_][A-Z0-9_]*\Z")


def _valid_text(data: bytes) -> str:
    need(len(data) <= STEP_LIMIT, "STEP input exceeds byte limit")
    try:
        s = data.decode("ascii")
    except UnicodeDecodeError as exc:
        raise GeometryError("Only STEP Part 21 ASCII with STEP escape sequences is accepted") from exc
    need("\0" not in s, "Invalid STEP encoding")
    return s


def checked_step(data: bytes) -> dict[int, tuple[str, ...]]:
    text = _valid_text(data)
    position, token_total, depth = 0, 0, 0
    record: list[str] = []
    stage = 0
    header = set()
    entities: dict[int, tuple[str, ...]] = {}
    refs: set[int] = set()
    while position < len(text):
        token = _TOKEN.match(text, position)
        need(token is not None, "Invalid or unsupported STEP token")
        word = token[0]
        position = token.end()
        if word[0].isspace() or word.startswith("/*"):
            continue
        token_total += 1
        need(token_total <= 2_200_000 and len(record) < 8192 and len(word) <= 16_384, "STEP lexical limits exceeded")
        if word == "(":
            depth += 1
            need(depth <= 32, "STEP aggregate nesting exceeds limit")
        elif word == ")":
            depth -= 1
            need(depth >= 0, "Invalid STEP aggregate")
        if word != ";":
            record.append(word)
            continue
        need(depth == 0 and bool(record), "Invalid STEP record")
        if stage == 0:
            need(record == ["ISO-10303-21"], "Expected ISO-10303-21 STEP file")
            stage = 1
        elif stage == 1:
            need(record == ["HEADER"], "Missing STEP header")
            stage = 2
        elif stage == 2:
            if record == ["ENDSEC"]:
                need(header == {"FILE_DESCRIPTION", "FILE_NAME", "FILE_SCHEMA"}, "Incomplete STEP header")
                stage = 3
            else:
                keyword = record[0]
                need(keyword in {"FILE_DESCRIPTION", "FILE_NAME", "FILE_SCHEMA"} and keyword not in header
                     and len(record) >= 3 and record[1] == "(" and record[-1] == ")", "Unsupported STEP header")
                header.add(keyword)
        elif stage == 3:
            need(record == ["DATA"], "Only a single local STEP DATA section is supported; references are forbidden")
            stage = 4
        elif stage == 4:
            if record == ["ENDSEC"]:
                stage = 5
            else:
                need(len(record) >= 5 and _SAFE_ID.fullmatch(record[0]) and record[1] == "=" and record[-1] == ")"
                     and (record[2] == "(" or _ENTITY.fullmatch(record[2])), "Invalid STEP entity record")
                key = int(record[0][1:])
                need(0 < key <= 2**31 - 1 and key not in entities and len(entities) < _ENTITY_LIMIT, "Invalid, duplicate or too many STEP entity IDs")
                for item in record[2:]:
                    if _ENTITY.fullmatch(item):
                        need("EXTERNAL" not in item and "DOCUMENT" not in item and item not in {"REFERENCE", "ANCHOR"},
                             "External STEP documents and references are not supported")
                    elif item.startswith("#"):
                        refs.add(int(item[1:]))
                    elif item.startswith("'"):
                        need(not re.match(r"(?i)'(?:[/\\]{1,2}|\.\.?[/\\]|[A-Z]:[/\\]|[a-z][a-z0-9+.-]*://|file:)", item),
                             "STEP path references are not supported")
                entities[key] = tuple(record[2:])
        elif stage == 5:
            need(record == ["END-ISO-10303-21"], "Invalid STEP trailer")
            stage = 6
        else:
            raise GeometryError("Unexpected data after STEP terminator")
        record = []
    need(stage == 6 and not record and entities and refs <= entities.keys(), "Incomplete STEP file or unresolved entity reference")
    return entities


def cadquery():
    try:
        import cadquery as cq
    except (ImportError, OSError):
        return None
    return cq


def brep_mesh(shape) -> Mesh:
    need(shape.isValid() and len(shape.Faces()) <= 4096, "Invalid or overly complex STEP/BREP solid")
    v, faces = shape.tessellate(0.05, 0.15)
    return Mesh.make([p.toTuple() for p in v], np.asarray(faces))


def store_solid(obj: dict, shape, artifacts: Artifacts) -> None:
    stream = io.BytesIO()
    shape.exportBrep(stream)
    data = stream.getvalue()
    need(0 < len(data) <= STEP_LIMIT, "Solid asset exceeds byte limit")
    obj["solidRevision"] = digest(data)
    obj["solidAssetId"] = artifacts.put("solid", "brep", data)


def load_solid(obj: dict, assets: dict[str, Path]):
    cq = cadquery()
    need(cq is not None, "CadQuery/OCCT is unavailable for this solid operation")
    ref = obj.get("solidAssetId")
    need(isinstance(ref, str) and ref in assets, "Missing referenced solid asset")
    raw = read_data(assets[ref], STEP_LIMIT)
    need(digest(raw) == obj.get("solidRevision") and raw.startswith((b"DBRep_DrawableShape", b"\nCASCADE Topology")),
         "BREP asset does not match the generated solid revision")
    return cq, cq.Shape.importBrep(io.BytesIO(raw))


def faceted_meshes(entities: dict[int, tuple[str, ...]]) -> list[tuple[str, Mesh]]:
    """Offline fallback: explicit metric FACETED_BREP with convex planar loops."""
    kinds = {r[0] for r in entities.values()}
    need("FACETED_BREP" in kinds and not (kinds & {"ITEM_DEFINED_TRANSFORMATION", "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION",
         "NEXT_ASSEMBLY_USAGE_OCCURRENCE", "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION", "ADVANCED_BREP_SHAPE_REPRESENTATION",
         "DRAUGHTING_MODEL"}), "CadQuery/OCCT is required for non-faceted STEP, assemblies and curved solids")
    scales = set()
    for values in entities.values():
        if "LENGTH_UNIT" not in values:
            continue
        need("SI_UNIT" in values and "CONVERSION_BASED_UNIT" not in values, "Faceted fallback requires explicit SI length units")
        i = values.index("SI_UNIT")
        units = {".MICRO.": 0.001, ".MILLI.": 1.0, ".CENTI.": 10.0, "$": 1000.0}
        need(values[i + 1:i + 2] == ("(",) and i + 4 < len(values) and values[i + 4] == ".METRE."
             and values[i + 2] in units, "Unsupported STEP faceted length unit")
        scales.add(units[values[i + 2]])
    need(len(scales) == 1, "Faceted STEP requires one explicit metric length unit")
    scale, = scales

    def parsed(token, allowed):
        need(_SAFE_ID.fullmatch(token), "Expected a STEP entity reference")
        row = entities[int(token[1:])]
        need(row[0] in allowed and row[1] == "(" and row[-1] == ")" and row[2].startswith("'") and row[3] == ",",
             "Unsupported STEP faceted entity")
        return row[4:-1]

    def refs(row, minimum, maximum):
        need(len(row) >= 3 and row[0] == "(" and row[-1] == ")", "Malformed STEP reference list")
        fields = row[1:-1]
        need(minimum <= len(fields[::2]) <= maximum and len(fields) % 2 == 1 and all(t == "," for t in fields[1::2]),
             "Unsupported STEP faceted reference list")
        return fields[::2]

    result = []
    for row in entities.values():
        if row[0] != "FACETED_BREP":
            continue
        need(len(row) == 6 and row[1] == "(" and row[2].startswith("'") and row[3] == "," and len(result) < MAX_OBJECTS,
             "Malformed or excessive STEP faceted solids")
        shell = parsed(row[4], {"CLOSED_SHELL"})
        triangles = []
        for f_ref in refs(shell, 4, 50_000):
            f = parsed(f_ref, {"FACE"})
            bound, = refs(f, 1, 1)
            loop = parsed(bound, {"FACE_OUTER_BOUND", "FACE_BOUND"})
            need(len(loop) == 3 and loop[1] == "," and loop[2] in (".T.", ".F."), "Invalid STEP face bounds")
            points = []
            for p_ref in refs(parsed(loop[0], {"POLY_LOOP"}), 3, 64):
                coords = parsed(p_ref, {"CARTESIAN_POINT"})
                need(len(coords) == 7 and coords[0] == "(" and coords[-1] == ")" and coords[2] == coords[4] == ",",
                     "Invalid STEP point coordinates")
                try:
                    points.append([float(v) * scale for v in coords[1:-1:2]])
                except ValueError as exc:
                    raise GeometryError("Invalid STEP point coordinates") from exc
            poly = np.asarray(points if loop[2] == ".T." else points[::-1])
            need(np.isfinite(poly).all() and (np.abs(poly) <= MAX_MM).all(), "Out-of-range STEP coordinate")
            vectors = np.roll(poly, -1, axis=0) - poly
            cross = np.cross(vectors, np.roll(vectors, -1, axis=0))
            norm = np.linalg.norm(cross[0])
            need(norm > 1e-12, "Degenerate STEP polygon")
            normal = cross[0] / norm
            need((cross @ normal > 1e-12).all() and np.max(np.abs((poly - poly[0]) @ normal)) < 1e-6,
                 "Faceted fallback supports only convex planar polygons")
            # Convexity requires all the other vertices to lie inside every directed edge;
            # this also rejects star polygons whose local turn signs are all the same.
            for origin, direction in zip(poly, vectors):
                need((np.cross(direction, poly - origin) @ normal >= -1e-9).all(), "Non-convex or crossed STEP polygon")
            need(len(triangles) + len(poly) - 2 <= 250_000, "STEP faceted mesh exceeds triangle limit")
            triangles.extend([poly[[0, i, i + 1]] for i in range(1, len(poly) - 1)])
        result.append((label(row[2][1:-1].replace("''", "'"), f"Solid {len(result)+1}"), Mesh.triangles(np.asarray(triangles))))
    return result


def import_step(data: bytes, filename: str, artifacts: Artifacts) -> dict:
    entities = checked_step(data)
    cq = cadquery()
    scene = make_scene(filename, "step")
    scene["preservation"]["sourceUnits"] = "embedded"
    if cq is None:
        parts = [(name, mesh, None) for name, mesh in faceted_meshes(entities)]
        finding(scene, "nativeSolid", "unsupported", "CadQuery/OCCT unavailable; validated faceted STEP represented as an ordered mesh.")
    else:
        # STEPControl_Reader (CadQuery importers), not STEPCAFControl's external
        # document loader. Only these prevalidated bytes are passed to a temp file.
        del entities
        artifacts.output.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=artifacts.output) as directory:
            path = Path(directory) / "local.step"
            path.write_bytes(data)
            try:
                imported = cq.importers.importStep(str(path))
                solids = [solid for shape in imported.vals() for solid in shape.Solids()]
            except Exception as exc:
                raise GeometryError("CadQuery could not transfer this STEP model") from exc
        need(0 < len(solids) <= MAX_OBJECTS, "STEP has no supported solid or too many solid occurrences")
        parts = ((f"Solid {i + 1}", brep_mesh(shape), shape) for i, shape in enumerate(solids))
        finding(scene, "nativeSolid", "retained", "OCCT BREP occurrence retained alongside a 0.05 mm / 0.15 rad tessellation.")
        finding(scene, "assemblyFeatures", "unsupported", "Solid positions are retained; STEP assembly labels, mates and original CAD history are not recovered.")
    face_budget = MAX_SCENE_FACES
    for i, (name, mesh, solid) in enumerate(parts):
        obj = new_object(f"obj-{i + 1:04d}", name, "imported_solid" if solid is not None else "mesh")
        if solid is not None:
            store_solid(obj, solid, artifacts)
        face_budget -= len(mesh.faces)
        need(face_budget >= 0, "STEP tessellation exceeds scene triangle limit")
        artifacts.mesh(obj, mesh, {})
        need(obj["geometryReport"]["volumeMm3"] is not None, "STEP solid has no valid closed tessellation")
        scene["objects"].append(obj)
        scene["plates"][0]["objectIds"].append(obj["objectId"])
    need(bool(scene["objects"]), "STEP has no supported closed solids")
    finding(scene, "units", "transformed", "Embedded STEP length units converted to millimetres.")
    return scene


def write_step(scene: dict, obj: str | dict, assets: dict[str, Path], path: Path) -> None:
    """Export one selected placed native solid or authored graph, not faceted STL."""
    objects, _, _ = require_scene(scene)
    oid = obj.get("objectId") if isinstance(obj, dict) else obj
    need(isinstance(oid, str) and oid in objects, "Unknown STEP export object")
    item = objects[oid]
    need(item["kind"] in ("imported_solid", "parametric"), "STEP export requires an imported solid or authored parametric object")
    transform = matrix(item["matrix"])
    bounds_fields(mesh_asset(item, assets), transform)
    singular = np.linalg.svd(transform[:3, :3], compute_uv=False)
    need(np.allclose(singular, singular[0], rtol=1e-10, atol=0), "STEP export requires rigid, mirrored or uniformly scaled placement")
    try:
        expected_solids = 1
        if item["kind"] == "imported_solid":
            cq, shape = load_solid(item, assets)
        else:
            from ._solids import graph_shape, is_fit_coupon

            cq = cadquery()
            need(cq is not None, "CadQuery/OCCT is unavailable for STEP export")
            graph = item.get("featureGraph")
            shape = graph_shape(graph, cq)
            # The only authored graph that deliberately makes two disjoint
            # solids. Graph evaluation has already refused extra features.
            if is_fit_coupon(graph):
                expected_solids = 2
        from OCP.gp import gp_Trsf

        trsf = gp_Trsf()
        trsf.SetValues(*transform[:3].ravel().tolist())
        shape = shape.transformShape(cq.Matrix(trsf))
        solids = shape.Solids()
        need(shape.isValid() and len(solids) == expected_solids and all(p.Volume() > 1e-12 for p in solids)
             and len(shape.Faces()) <= 4096, "STEP export did not produce the expected number of valid bounded solids")
        if expected_solids == 1:
            shape = solids[0]
        bbox = shape.BoundingBox()
        need(all(-MAX_MM <= v <= MAX_MM for v in (bbox.xmin, bbox.ymin, bbox.zmin, bbox.xmax, bbox.ymax, bbox.zmax)),
             "STEP solid exceeds placed millimetre bounds")
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent) as directory:
            staged = Path(directory) / "export.step"
            shape.exportStep(str(staged), unit="MM", outputUnit="MM")
            raw = read_data(staged, STEP_LIMIT)
            # OCCT emits a timestamp and a process-global product counter;
            # neither is part of the solid or its placement.
            raw = re.sub(rb"(FILE_NAME\('[^']*',\s*')\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:Z|[+-]\d{2}:\d{2})?'",
                         rb"\g<1>1980-01-01T00:00:00'", raw, count=1)
            raw = re.sub(rb"'Open CASCADE STEP translator [0-9.]+ [0-9]+'", b"'Vocs Geometry Solid'", raw)
            checked_step(raw)
            staged.write_bytes(raw)
            os.replace(staged, path)
    except GeometryError:
        raise
    except Exception as exc:
        raise GeometryError("Could not export a valid bounded STEP solid") from exc
