"""Record what the Python version makes of each test model and edit, for the Rust app to match.

Run from the repository root with the Python version's environment:

    python rust/reference/record.py           write rust/reference/expected
    python rust/reference/record.py --check   fail if the recorded answers are out of date
"""

import argparse
import hashlib
import io
import json
import struct
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT))

import cadquery as cq  # noqa: E402
import numpy as np  # noqa: E402

from services.api.adapters.sources.catalogue import model_reference  # noqa: E402
from services.api.adapters.sources.egress import ExternalFailure  # noqa: E402
from services.api.domain.horizontal_review import scope_reason  # noqa: E402
from services.api.domain.source_attribution import bookmark_fields  # noqa: E402
from services.workers.geometry import GeometryError, _solid_bounds, _solid_faces, edit_scene, import_model  # noqa: E402
from services.workers.geometry._printability import inspect_plate  # noqa: E402
from services.workers.mesh_review_limits import MAX_OBJECTS, MAX_TRIANGLES  # noqa: E402

MODELS = (".stl", ".step", ".stp", ".3mf", ".glb", ".gltf")
# An STL file doesn't say which unit it uses, so these name the one the user picked.
UNITS = {"cube-inches.stl": "inch"}
# The files that come with an object. Their names come from their exact bytes, which Rust doesn't
# have to reproduce, so only which ones exist is recorded.
STORED = {"mesh": "meshAssetId", "preview": "previewAssetId", "solid": "solidAssetId", "texture": "textureAssetId"}
DERIVED = (*STORED.values(), "geometryRevision", "solidRevision")
# Each edit's name, model, chosen objects, operation and settings.
CUT = {"point": [9, 13, 20], "normal": [1, 2, 3]}
EDITS = [
    ("join", "overlapping-parts.3mf", [0, 1], "boolean", {"type": "union"}),
    ("subtract", "overlapping-parts.3mf", [0, 1], "boolean", {"type": "difference"}),
    ("subtract-swapped", "overlapping-parts.3mf", [1, 0], "boolean", {"type": "difference"}),
    ("intersect", "overlapping-parts.3mf", [0, 1], "boolean", {"type": "intersection"}),
    ("join-three", "overlapping-parts.3mf", [0, 1, 2], "boolean", {"type": "union"}),
    ("refused-intersect-apart", "overlapping-parts.3mf", [0, 2], "boolean", {"type": "intersection"}),
    ("cut", "overlapping-parts.3mf", [1], "planeCut", CUT),
    ("cut-keep-front", "overlapping-parts.3mf", [1], "planeCut", {**CUT, "keep": "positive"}),
    ("cut-keep-back", "overlapping-parts.3mf", [1], "planeCut", {**CUT, "keep": "negative"}),
    ("refused-cut-beside", "overlapping-parts.3mf", [1], "planeCut", {**CUT, "point": [90, 90, 90]}),
    ("refused-cut-no-direction", "overlapping-parts.3mf", [1], "planeCut", {**CUT, "normal": [0, 0, 0]}),
    ("refused-cut-open", "cube-open.stl", [0], "planeCut", {"point": [0.5, 0.5, 0.5], "normal": [0, 0, 1]}),
    ("simplify-a-little", "overlapping-parts.3mf", [1], "remesh", {"tolerance": 0.01}),
    ("simplify-a-lot", "overlapping-parts.3mf", [1], "remesh", {"tolerance": 1}),
    ("refused-simplify-open", "cube-open.stl", [0], "remesh", {"tolerance": 0.1}),
    ("refused-simplify-inside-out", "cube-inside-out.stl", [0], "remesh", {"tolerance": 0.1}),
    ("repair-tidy-only", "ball-damaged.stl", [0], "repair", {"fixNormals": False}),
    ("repair-directions", "ball-damaged.stl", [0], "repair", {}),
    ("repair-everything", "ball-damaged.stl", [0], "repair", {"fillSmallHoles": True, "minComponentFaces": 2}),
    ("repair-inside-out", "cube-inside-out.stl", [0], "repair", {}),
    ("repair-one-face", "cube-one-face-reversed.stl", [0], "repair", {}),
    ("repair-hole", "cube-open.stl", [0], "repair", {"fillSmallHoles": True}),
    ("refused-repair-all-small", "cube-binary.stl", [0], "repair", {"minComponentFaces": 13}),
    ("split", "two-cubes.stl", [0], "splitComponents", {}),
    ("refused-split-one", "cube-binary.stl", [0], "splitComponents", {}),
    ("remove-piece", "two-cubes.stl", [0], "removeComponents", {"componentIds": ["c:0"]}),
    ("refused-remove-missing", "two-cubes.stl", [0], "removeComponents", {"componentIds": ["c:2"]}),
    ("refused-remove-all", "two-cubes.stl", [0], "removeComponents", {"componentIds": ["c:0", "c:1"]}),
]


def triangles(path):
    """The corner coordinates in order, as the app stores them. Painted faces rely on this order."""
    data = path.read_bytes()
    count, = struct.unpack_from("<I", data, 80)
    return b"".join(data[84 + 50 * i + 12:84 + 50 * i + 48] for i in range(count))


def stored_files(item, files, output):
    """Which files the object has. Stops if one is named but missing or empty."""
    names = {kind: files[item[key]] for kind, key in STORED.items() if key in item}
    for name in names.values():
        if not (output / name).stat().st_size:
            raise ValueError(f"{name} is empty")
    return names


def solid_facts(path):
    """Read back the exact solid, so losing or damaging it shows up."""
    solid = cq.Shape.importBrep(io.BytesIO(path.read_bytes()))
    return {"valid": solid.isValid(), "solids": len(solid.Solids()), "faces": len(solid.Faces()), "volumeMm3": solid.Volume()}


def record(path):
    units = UNITS.get(path.name, "mm")
    answer = {"input": path.relative_to(ROOT).as_posix(), "units": units,
              "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
    with tempfile.TemporaryDirectory() as folder:
        output = Path(folder)
        try:
            scene = import_model(path, path.name, output, units)
        except GeometryError as error:
            return {**answer, "refused": str(error)}
        files = scene.pop("_files")
        for item in scene["objects"]:
            # A curved STEP surface may be split into different triangles by another OCCT version.
            stored = stored_files(item, files, output)
            if item["kind"] == "mesh":
                item["trianglesSha256"] = hashlib.sha256(triangles(output / stored["mesh"])).hexdigest()
            if "solid" in stored:
                item["solid"] = solid_facts(output / stored["solid"])
            item["storedFiles"] = sorted(stored)
            for key in DERIVED:
                item.pop(key, None)
            item.get("annotations", {}).pop("geometryRevision", None)
    return {**answer, "scene": scene}


ALL = list(range(128))
# A project changed step by step. Each step is an operation, the chosen objects by position, and
# its settings. A refused step changes nothing. `ALL` means every object there is.
CHAINS = {
    "placing": ("overlapping-parts.3mf", [
        ("move", [0], {"offset": [3, -4, 5.5]}),
        ("rotate", [0], {"degrees": [10, 20, 30]}),
        ("rotate", [1, 2], {"degrees": [0, -90, 45], "pivot": [50, 50, 0]}),
        ("scale", [0], {"factors": [2, 1, 0.5]}),
        ("scale", [1], {"factors": [1.5, 1.5, 1.5], "pivot": [0, 0, 0]}),
        ("mirror", [0], {"axis": "x"}),
        ("mirror", [1, 2], {"axis": "z", "pivot": [0, 0, 10]}),
        ("setTransform", [2], {"matrix": [0, -2, 0, 10, 1, 0, 0, 20, 0, 0, 1.5, 0, 0, 0, 0, 1]}),
        ("duplicate", [0, 1], {}),
        ("duplicate", [2], {"offset": [0, 40, 1], "name": "Spare"}),
        ("center", [0, 1], {}),
        ("center", ALL, {"point": [128, 128]}),
        ("dropToBed", [0, 1, 2], {}),
        ("arrange", ALL, {"bedSize": [256, 256]}),
        ("arrange", ALL, {"bedSize": [120, 200], "spacing": 5.5, "margin": 0}),
        ("delete", [1, 4], {}),
        ("arrange", ALL, {"bedSize": [30, 30]}),
        ("arrange", [0], {"bedSize": [256, 256]}),
        ("move", [0], {"offset": [1000000, 0, 0]}),
        ("move", [0], {"offset": [1000001, 0, 0]}),
        ("rotate", [0], {"degrees": [0, 0, 3601]}),
        ("scale", [0], {"factors": [0, 1, 1]}),
        ("scale", [0], {"factors": [1, 1, 1001]}),
        ("scale", [0], {"factors": [1000, 1000, 1000]}),
        ("scale", [0], {"factors": [1000, 1000, 1000]}),
        ("setTransform", [0], {"matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]}),
        ("move", [], {"offset": [1, 0, 0]}),
    ]),
    "plates": ("bambu-project.3mf", [
        ("move", [0, 3, 6], {"offset": [1, 2, 3]}),
        ("center", [0, 1, 2, 3], {"point": [100, 50]}),
        ("arrange", [2, 3], {"bedSize": [256, 256]}),
        ("arrange", [0, 2], {"bedSize": [256, 256]}),
        ("duplicate", [0], {"plateId": "4"}),
        ("duplicate", [0], {"plateId": "9"}),
        ("delete", [0, 1, 6], {}),
        ("delete", ALL, {}),
    ]),
    "making": (None, [
        ("createPrimitive", [], {"shape": "box", "dimensions": {"width": 10, "depth": 20, "height": 30}}),
        ("createPrimitive", [], {"shape": "cylinder", "dimensions": {"diameter": 12.5, "height": 8}, "origin": [40, 0, 1]}),
        ("createPrimitive", [], {"shape": "sphere", "dimensions": {"diameter": 15}, "origin": [80, 0, 0], "name": "Ball"}),
        ("extrude", [], {"sketch": "rectangle", "dimensions": {"width": 5, "depth": 6, "height": 7}}),
        ("extrude", [], {"sketch": "circle", "dimensions": {"diameter": 5, "height": 7}}),
        *[("createTemplate", [], {"template": kind}) for kind in ("box", "enclosure", "tray", "bracket", "spacer", "mountingPlate", "label")],
        ("createTemplate", [], {"template": "tray", "parameters": {"width": 90, "wall": 1.2, "dividers": 0}}),
        ("createTemplate", [], {"template": "tray", "parameters": {"dividers": 8}}),
        ("createFitCoupon", [], {"pegDiameter": 6.35, "diametralClearance": 0.2}),
        ("createFitCoupon", [], {"pegDiameter": 10, "diametralClearance": 2}),
        ("createFitCoupon", [], {"pegDiameter": 6.355, "diametralClearance": 0.2}),
        ("createFitCoupon", [], {"pegDiameter": 3.99, "diametralClearance": 0.2}),
        ("createPrimitive", [], {"shape": "sphere", "dimensions": {"diameter": 0.01}}),
        ("createPrimitive", [], {"shape": "sphere", "dimensions": {"diameter": 10001}}),
        ("createTemplate", [], {"template": "box", "parameters": {"wall": 15}}),
        ("createTemplate", [], {"template": "box", "parameters": {"wall": 14.98}}),
        ("createTemplate", [], {"template": "spacer", "parameters": {"holeDiameter": 11.97}}),
        ("createTemplate", [], {"template": "tray", "parameters": {"dividers": 9}}),
        ("createTemplate", [], {"template": "bracket", "parameters": {"holeDiameter": 23}}),
        ("createTemplate", [], {"template": "label", "parameters": {"inset": 1.5}}),
        ("createTemplate", [], {"template": "mountingPlate", "parameters": {"inset": 14}}),
    ]),
    "dimensions": (None, [
        ("createPrimitive", [], {"shape": "box", "dimensions": {"width": 40, "depth": 30, "height": 10}, "origin": [5, 6, 7]}),
        ("setParameters", [0], {"parameters": {"height": 12.5}}),
        ("edgeTreatment", [0], {"type": "fillet", "size": 4}),
        ("patternHoles", [0], {"start": [10, 15, -1], "axis": [0, 0, 1], "diameter": 5, "depth": 20, "count": 3, "offset": [10, 0, 0]}),
        ("setParameters", [0], {"parameters": {"width": 50}}),
        ("patternHoles", [0], {"start": [25, -1, 6], "axis": [0, 1, 0], "diameter": 3, "depth": 5, "count": 1, "offset": [0, 0, 0]}),
        ("patternHoles", [0], {"start": [500, 0, 0], "axis": [0, 0, 1], "diameter": 3, "depth": 5, "count": 2, "offset": [1, 0, 0]}),
        ("patternHoles", [0], {"start": [25, 15, 0], "axis": [0, 0, 0], "diameter": 3, "depth": 5, "count": 1, "offset": [0, 0, 0]}),
        ("setParameters", [0], {"parameters": {"diameter": 5}}),
        ("setParameters", [0], {"parameters": {"width": 7}}),
        ("edgeTreatment", [0], {"type": "chamfer", "size": 1}),
        ("move", [0], {"offset": [1, 1, 1]}),
        ("createPrimitive", [], {"shape": "box", "dimensions": {"width": 20, "depth": 20, "height": 20}}),
        ("edgeTreatment", [1], {"type": "chamfer", "size": 2.5}),
        ("edgeTreatment", [1], {"type": "chamfer", "size": 10}),
        ("createTemplate", [], {"template": "spacer"}),
        ("edgeTreatment", [2], {"type": "fillet", "size": 1}),
        ("patternHoles", [2], {"start": [4, 0, -1], "axis": [0, 0, 2], "diameter": 1, "depth": 10, "count": 2, "offset": [-8, 0, 0]}),
        ("setParameters", [2], {"parameters": {"diameter": 14, "height": 3}}),
        ("createFitCoupon", [], {"pegDiameter": 5, "diametralClearance": 0.3}),
        ("setParameters", [3], {"parameters": {"diametralClearance": 0.35}}),
        ("patternHoles", [3], {"start": [8, 8, -1], "axis": [0, 0, 1], "diameter": 1, "depth": 20, "count": 1, "offset": [0, 0, 0]}),
        ("splitComponents", [3], {}),
    ]),
    "shaping": ("overlapping-parts.3mf", [
        ("planeCut", [2], {"point": [110, 10, 8], "normal": [0, 0, 1]}),
        ("planeCut", [2], {"point": [110, 10, 8], "normal": [1, 1, 0], "keep": "negative"}),
        ("boolean", [0, 1], {"type": "difference", "keepTools": True}),
        ("addHole", [1], {"start": [8.5, 14.25, 40], "axis": [0, 0, -3], "diameter": 6, "depth": 60}),
        ("cutout", [1], {"origin": [-50, 12, 15], "dimensions": {"width": 100, "depth": 4, "height": 4}}),
        ("addBase", [1], {"thickness": 2}),
        ("addBase", [0], {"thickness": 0.05, "margin": 0, "overlap": 5}),
        ("addText", [3], {"text": "ab-1", "pixelSize": 0.5, "depth": 1.5, "origin": [101, 5, 7.5]}),
        ("addRelief", [3], {"rows": ["11", "10"], "pixelSize": 1, "depth": 2, "origin": [116, 17.9, 7]}),
        ("boolean", [3, 2], {"type": "union"}),
        ("addText", [2], {"text": "Hi.", "pixelSize": 0.5, "depth": 1, "origin": [107, 14, 7.2], "mode": "recess"}),
        ("addText", [], {"text": "STUDIO_9", "pixelSize": 1, "depth": 2, "origin": [0, 0, 0]}),
        ("addText", [], {"text": "Named", "pixelSize": 1, "depth": 2, "name": "Tag"}),
        ("addRelief", [], {"rows": ["1010", "0101", "1111"], "pixelSize": 2, "depth": 3, "origin": [5, 5, 5]}),
        ("addText", [0], {"text": "Far", "pixelSize": 1, "depth": 2, "origin": [500, 0, 0]}),
        ("addText", [], {"text": "Bad", "pixelSize": 1, "depth": 2, "mode": "recess"}),
        ("addText", [], {"text": "caf\u00e9", "pixelSize": 1, "depth": 2}),
        ("addText", [], {"text": " ", "pixelSize": 1, "depth": 2}),
        ("addRelief", [], {"rows": ["11", "1"], "pixelSize": 1, "depth": 2}),
        ("addHole", [0], {"start": [500, 0, 0], "axis": [0, 0, 1], "diameter": 2, "depth": 5}),
        ("addHole", [0], {"start": [8, 8, 0], "axis": [0, 0, 0], "diameter": 2, "depth": 5}),
        ("cutout", [0], {"origin": [500, 0, 0], "dimensions": {"width": 1, "depth": 1, "height": 1}}),
        ("addBase", [0], {"thickness": 2, "margin": 101}),
        ("boolean", [0], {"type": "union"}),
        ("boolean", [0, 1], {"type": "intersection"}),
        ("remesh", [0], {"tolerance": 0.5}),
        ("repair", [0], {"fillSmallHoles": True}),
        ("splitComponents", [0], {}),
        ("splitComponents", [3], {}),
        ("removeComponents", [4], {"componentIds": ["c:0", "c:3"]}),
        ("removeComponents", [4], {"componentIds": ["c:3"]}),
    ]),
    "drilling": ("solid-bounds-cylinder.step", [
        ("addHole", [0], {"start": [4, -3, 0], "axis": [0, 0, 1], "diameter": 10, "depth": 100}),
        ("rotate", [0], {"degrees": [90, 0, 30]}),
        ("scale", [0], {"factors": [2, 2, 2]}),
        ("addHole", [0], {"start": [4, -100, 25], "axis": [0, 1, 0], "diameter": 6, "depth": 200}),
        ("addHole", [0], {"start": [500, 0, 0], "axis": [0, 0, 1], "diameter": 6, "depth": 10}),
        ("scale", [0], {"factors": [1, 1, 1.5]}),
        ("addHole", [0], {"start": [4, -100, 25], "axis": [0, 1, 0], "diameter": 6, "depth": 200}),
        ("planeCut", [0], {"point": [4, -3, 30], "normal": [0, 0, 1], "keep": "positive"}),
    ]),
    # A number instead of a filament's name is its place in the list. 99 isn't there.
    "painting": ("bambu-project.3mf", [
        ("assignFilament", [0, 1], {"filamentId": 2}),
        ("assignFilament", [1], {"filamentId": None}),
        ("assignFilament", [1], {"filamentId": 99}),
        ("upsertFilament", [], {"filamentId": 1, "material": "PETG", "color": "#123456", "name": "Night"}),
        ("upsertFilament", [], {"filamentId": "soft", "material": "TPU 95A", "color": "#abcdef80"}),
        ("upsertFilament", [], {"filamentId": "bad", "material": "PLA", "color": "red"}),
        ("upsertFilament", [], {"filamentId": "bad", "material": "", "color": "#000000"}),
        ("paintFaces", [0], {"layer": "filament", "filamentId": 4}, [0, 3, 5]),
        ("paintFaces", [0], {"layer": "support", "value": "enforce"}, [1, 2]),
        ("paintFaces", [0], {"layer": "support", "value": "block"}, [2, 3]),
        ("paintFaces", [0], {"layer": "seam", "value": "enforce"}, [11]),
        ("paintFaces", [0], {"layer": "support", "clear": True}, [1]),
        ("paintFaces", [0], {"layer": "filament", "clear": True}, [0, 1]),
        ("paintFaces", [0], {"layer": "filament", "filamentId": 99}, [0]),
        ("paintFaces", [0], {"layer": "filament", "filamentId": 1}, [12]),
        ("paintFaces", [0], {"layer": "filament"}, [0]),
        ("reducePalette", ALL, {"filamentIds": [4]}),
        ("reducePalette", ALL, {"filamentIds": [0, 0]}),
        ("reducePalette", ALL, {"filamentIds": [0, 1, 2, 3, 4]}),
        ("reducePalette", [0, 1, 2], {"filamentIds": [0, 3], "allowMaterialChange": True}),
        ("reducePalette", ALL, {"filamentIds": [2, 1], "allowMaterialChange": True}),
        ("paintFaces", [1], {"layer": "seam", "value": "block"}, [0, 7]),
        ("planeCut", [0], {"point": [5, 5, 5], "normal": [0, 0, 1]}),
        ("planeCut", [1], {"point": [15, 5, 5], "normal": [0, 0, 1], "keep": "negative"}),
        ("discardUnresolvedAnnotations", [0, 1], {}),
        ("discardUnresolvedAnnotations", [2], {}),
    ]),
    "display-colours": ("assembly.glb", [
        ("upsertFilament", [], {"filamentId": "a", "material": "PLA", "color": "#FF0000"}),
        ("upsertFilament", [], {"filamentId": "b", "material": "pla", "color": "#00FF00"}),
        ("upsertFilament", [], {"filamentId": "c", "material": "PETG", "color": "#5050A0"}),
        ("reducePalette", ALL, {"filamentIds": [0, 1]}),
        ("paintFaces", [0], {"layer": "filament", "filamentId": 1}, [0, 1]),
        ("reducePalette", [0, 1], {"filamentIds": [0, 1, 2], "mapDisplayColors": True}),
        ("reducePalette", ALL, {"filamentIds": [2, 0], "mapDisplayColors": True}),
        ("reducePalette", ALL, {"filamentIds": [2, 0], "mapDisplayColors": True, "allowMaterialChange": True}),
        ("reducePalette", ALL, {"filamentIds": [2, 1], "mapDisplayColors": True, "allowMaterialChange": True}),
        ("mapTexturePalette", [2], {"filamentIds": [0]}),
    ]),
    "pictures": ("textured.glb", [
        ("upsertFilament", [], {"filamentId": "red", "material": "PLA", "color": "#E02020"}),
        ("upsertFilament", [], {"filamentId": "green", "material": "PLA Silk", "color": "#20c040", "name": "Grass"}),
        ("upsertFilament", [], {"filamentId": "blue", "material": "PLA+", "color": "#2040D0FF"}),
        ("upsertFilament", [], {"filamentId": "grey", "material": "PETG", "color": "#808080"}),
        ("upsertFilament", [], {"filamentId": "wood", "material": "Wood", "color": "#A07040"}),
        ("mapTexturePalette", [0], {"filamentIds": [0, 1, 2]}),
        ("mapTexturePalette", [1], {"filamentIds": [0, 1, 2]}),
        ("paintFaces", [2], {"layer": "filament", "filamentId": 0}, [0, 1, 2, 3]),
        ("mapTexturePalette", [2], {"filamentIds": [2, 1]}),
        ("mapTexturePalette", [2], {"filamentIds": [2, 0]}),
        ("mapTexturePalette", [2], {"filamentIds": [2, 0]}),
        ("mapTexturePalette", [2], {"filamentIds": [2, 0, 3]}),
        ("mapTexturePalette", [2], {"filamentIds": [4]}),
        ("mapTexturePalette", [0, 1], {"filamentIds": [0, 1, 2]}),
        ("mapTexturePalette", [2], {"filamentIds": [2, 0, 1]}),
        ("reducePalette", [0], {"filamentIds": [2]}),
        ("reducePalette", [0], {"filamentIds": [2, 0, 1], "allowMaterialChange": True}),
        ("reducePalette", [0], {"filamentIds": [2], "allowMaterialChange": True}),
    ]),
}


def describe_scene(scene, folder_of):
    """What Rust should end up with. Python's IDs become positions."""
    order = {item["objectId"]: position for position, item in enumerate(scene["objects"])}
    filaments = {item["id"]: position for position, item in enumerate(scene["filaments"])}
    objects = []
    for item in scene["objects"]:
        made = {key: item[key] for key in ("name", "kind", "matrix", "bounds", "geometryReport", "displayColor", "featureGraph") if key in item}
        made["trianglesSha256"] = hashlib.sha256(triangles(folder_of(item["meshAssetId"]))).hexdigest()
        if item.get("filamentId") is not None:
            made["filament"] = filaments[item["filamentId"]]
        paint = {key: value for key, value in item.get("annotations", {}).items() if key != "geometryRevision"}
        if "faceFilaments" in paint:
            paint["faceFilaments"] = {face: filaments[value] for face, value in paint["faceFilaments"].items()}
        if paint:
            made["paint"] = paint
        lost = {}
        for record in item.get("unresolvedAnnotations", []):
            for layer, count in record["counts"].items():
                lost[layer] = lost.get(layer, 0) + count
        if lost:
            made["lostPaint"] = lost
        made["texture"] = "textureAssetId" in item
        objects.append(made)
    return {"objects": objects,
            "plates": [{"id": plate["id"], "objects": [order[key] for key in plate["objectIds"]]} for plate in scene["plates"]],
            "filaments": [{key: item[key] for key in ("material", "color", "name") if key in item} for item in scene["filaments"]]}


def filament_names(parameters, scene):
    """Python calls filaments by name and Rust by number, so steps give their place in the list."""
    names = [item["id"] for item in scene["filaments"]]

    def name(value):
        return value if type(value) is not int else names[value] if value < len(names) else "missing"
    return {key: [name(one) for one in value] if key == "filamentIds" else name(value) if key == "filamentId" else value
            for key, value in parameters.items()}


def record_chain(name, model, steps):
    recorded = []
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        files = {}
        if model is None:
            scene = {"schemaVersion": 1, "objects": [], "plates": [{"id": "1", "objectIds": []}], "filaments": []}
        else:
            path = next(p for p in (HERE / "inputs" / model, ROOT / "tests/fixtures" / model) if p.exists())
            scene = import_model(path, path.name, folder / "start", "mm")
            files.update({key: folder / "start" / file for key, file in scene.pop("_files").items()})
        for number, step in enumerate(steps):
            operation, chosen, parameters, *faces = step
            items = [item for position, item in enumerate(scene["objects"]) if position in chosen]
            # Some operations depend on which object comes first.
            items.sort(key=lambda item: chosen.index(scene["objects"].index(item)))
            faces = [f"f:{face}" for face in faces[0]] if faces else []
            picks = [{"objectId": item["objectId"], "geometryRevision": item["geometryRevision"],
                      "kind": "face_set" if faces else "object", "elementIds": faces} for item in items]
            command = {"commandId": f"{name}-{number}", "projectId": "reference", "expectedRevision": 1, "source": "user",
                       "operation": operation, "selections": picks, "parameters": filament_names(parameters, scene)}
            entry = {"operation": operation, "parameters": parameters, "objects": [scene["objects"].index(item) for item in items]}
            if faces:
                entry["faces"] = step[3]
            out = folder / str(number)
            try:
                result = edit_scene(scene, command, files, out)
            except GeometryError as error:
                recorded.append({**entry, "refused": str(error)})
                continue
            files.update({key: out / file for key, file in result.pop("_files").items()})
            scene = {key: value for key, value in result.items() if key not in ("changes", "invalidated", "diagnostics", "measurements", "paletteReview")}
            recorded.append({**entry, "scene": describe_scene(scene, files.__getitem__)})
    return {"model": model, "steps": recorded}


def record_edit(name, model, chosen, operation, parameters):
    answer = {"model": model, "objects": chosen, "operation": operation, "parameters": parameters}
    with tempfile.TemporaryDirectory() as folder:
        before, after = Path(folder) / "before", Path(folder) / "after"
        path = HERE / "inputs" / model
        scene = import_model(path, path.name, before, "mm")
        assets = {key: before / file for key, file in scene.pop("_files").items()}
        picks = [{"objectId": item["objectId"], "geometryRevision": item["geometryRevision"], "kind": "object", "elementIds": []}
                 for item in (scene["objects"][index] for index in chosen)]
        command = {"commandId": name, "projectId": "reference", "expectedRevision": 1, "source": "user",
                   "operation": operation, "selections": picks, "parameters": parameters}
        try:
            result = edit_scene(scene, command, assets, after)
        except GeometryError as error:
            return {**answer, "refused": str(error)}
        changed = {change["objectId"] for change in result["changes"] if change["change"] != "deleted"}
        made = []
        for item in result["objects"]:
            if item["objectId"] in changed:
                data = triangles(after / result["_files"][item["meshAssetId"]])
                made.append({"trianglesSha256": hashlib.sha256(data).hexdigest(), **{
                    key: item[key] for key in ("dimensions", "bounds", "geometryReport", "matrix")}})
        summary = [d for d in result["diagnostics"] if d["code"] == "GEOMETRY_CHANGE"][0]
        counts = {key: summary[key] for key in ("addedFaces", "removedFaces") if key in summary}
    return {**answer, "made": made, **counts}


# A 0.2 mm first layer and 0.42 mm lines, on a 256 mm bed.
HINTS = {"firstLayerHeightMm": 0.2, "outerWallWidthMm": 0.42}
BED = {"min": [0, 0, 0], "max": [256, 256, 256]}


def record_checks(path):
    """The mesh review of everything in a model on one plate, or None if it takes no such model."""
    with tempfile.TemporaryDirectory() as folder:
        try:
            scene = import_model(path, path.name, Path(folder), UNITS.get(path.name, "mm"))
        except GeometryError:
            return None
        objects = scene["objects"]
        if len(objects) > MAX_OBJECTS or sum(o["geometryReport"]["triangles"] for o in objects) > MAX_TRIANGLES:
            return None
        paths = {key: Path(folder) / file for key, file in scene["_files"].items()}
        review = inspect_plate(objects, paths, HINTS, bed_reference=BED, horizontal_skip=scope_reason(objects, BED))
    places = {item["objectId"]: position for position, item in enumerate(objects)}

    def tidy(value):
        """Objects by position. Their fingerprints are recorded with the model already."""
        if isinstance(value, list):
            return [tidy(one) for one in value]
        if not isinstance(value, dict):
            return value
        left_out = ("geometryRevision", "matrix", "method")
        return {"object" if key == "objectId" else key: places[one] if key == "objectId" else tidy(one)
                for key, one in value.items() if key not in left_out}
    return {"model": path.name, "hints": HINTS, "bed": BED, **tidy(review)}


def places():
    """Where solids are measured: unchanged, turned and moved, mirrored, and one and a half times as large."""
    x, y, z = np.array([2, 1, -0.5]) / np.linalg.norm([2, 1, -0.5])
    cross = np.array([[0, -z, y], [z, 0, -x], [-y, x, 0]])
    turn = np.eye(4)
    turn[:3, :3] += np.sin(1.1) * cross + (1 - np.cos(1.1)) * cross @ cross
    moved = np.eye(4)
    moved[:3, 3] = [120, 90, 40]
    return {"unchanged": np.eye(4), "turned": moved @ turn, "mirrored": moved @ turn @ np.diag([-1, 1, 1, 1]),
            "larger": moved @ turn @ np.diag([1.5, 1.5, 1.5, 1])}


def record_measures(path):
    """The exact size and flat sides of a STEP file's solid, or None if there's none that Python can measure."""
    if path.suffix not in (".step", ".stp"):
        return None
    with tempfile.TemporaryDirectory() as folder:
        try:
            scene = import_model(path, path.name, Path(folder), "mm")
        except GeometryError:
            return None
        solid, = (item for item in scene["objects"] if item["kind"] == "imported_solid")
        assets = {key: Path(folder) / file for key, file in scene["_files"].items()}
        measured = []
        for name, matrix in places().items():
            matrix = matrix @ np.asarray(solid["matrix"]).reshape(4, 4)
            item = {**solid, "matrix": matrix.ravel().tolist()}
            native, placed, _, transform = _solid_bounds.verified_solid(item, assets)
            bounds, _ = _solid_bounds.placed_bounds(placed)
            sides = []
            for number, face in enumerate(native.Faces()):
                if face.geomType() == "PLANE":
                    row, area = _solid_faces._face_row(face, number, "", transform)
                    del row["handle"], row["ordinal"]
                    sides.append({**row, "areaMm2": area})
            measured.append({"place": name, "matrix": item["matrix"], "bounds": bounds, "sides": sides})
    return {"model": path.name, "places": measured}


# Every way to write a link to a model page, and links that are only nearly like that.
LINKS = [
    "https://makerworld.com/en/models/123456", "https://www.makerworld.com/de/models/123456-cable-clip/",
    "http://makerworld.com/zh-cn/models/7-a_b-c?from=search#profileId-9", "HTTPS://MakerWorld.com/en/models/8",
    "https://makerworld.com/models/123456", "https://makerworld.com/xx/models/1", "https://makerworld.com/en/models/0123",
    "https://makerworld.com/en/models/1-", "https://makerworld.com/en/models/1--a", "https://makerworld.com/en/models/1-_a",
    "https://makerworld.com/en/models/1//", "https://makerworld.com/EN/models/1", "https://makerworld.com/en/collections/1",
    "https://makerworld.com/en/models/1/download", "https://makerworld.com/en/models/1234567890123456789",
    "https://makerworld.com/en/models/123456789012345678", "https://makerworld.com/en/models/1-a.b",
    "https://www.printables.com/model/99-lid", "https://printables.com/de/model/99/files", "https://printables.com/model/99/",
    "https://www.printables.com/model/99-lid/comments/", "https://www.printables.com/model/99/makes?x",
    "https://www.printables.com/model/99/remixes", "https://www.printables.com/model/99/related",
    "https://www.printables.com/en/de/model/99", "https://www.printables.com/@somebody", "https://www.printables.com/model/",
    "https://www.thingiverse.com/thing:42", "https://thingiverse.com/thing:42/files", "https://www.thingiverse.com/thing:42/zip",
    "https://www.thingiverse.com/thing:042", "https://www.thingiverse.com/thing:42-a", "https://www.thingiverse.com/things:42",
    "https://www.thingiverse.com/en/thing:42", "https://cdn.thingiverse.com/thing:42",
    "https://cults3d.com/en/3d-model/tool/Cable-Clip_2", "https://cults3d.com/fr/3d-model/tool/clip/", "https://cults3d.com/3d-model/tool/clip",
    "https://cults3d.com/en/3d-model/Tool/clip", "https://cults3d.com/en/3d-model/t/clip", "https://cults3d.com/en/3d-model/tool/-clip",
    "https://cults3d.com/en/3d-model/tool/clip/files", "https://cults3d.com/en/3d-model/abcdefghijklmnopqrstuvwxy/clip",
    "https://cults3d.com/en/3d-model/various/" + "a" * 300, "https://cults3d.com/en/3d-model/various/" + "a" * 301,
    "https://www.myminifactory.com/object/3d-print-Small-Dragon-777", "https://myminifactory.com/object/3d-print-777",
    "https://www.myminifactory.com/object/3d-print-a--5", "https://www.myminifactory.com/object/3d-print-5-7",
    "https://www.myminifactory.com/object/3d-print--5", "https://www.myminifactory.com/object/3d-print-dragon",
    "https://www.myminifactory.com/object/dragon-777", "https://www.myminifactory.com/object/3D-print-777",
    "https://www.myminifactory.com/object/3d-print-777/download", "https://www.myminifactory.com/api/v2/objects/777",
    "https://thangs.com/designer/Some%20Body/3d-model/Low%20Profile%20Clip-31415", "https://thangs.com/designer/a/3d-model/b-1/",
    "https://thangs.com/designer/J%C3%BCrgen/3d-model/%E6%81%90%E9%BE%99-2", "https://thangs.com/designer/a/3d-model/b--c-2",
    "https://thangs.com/designer/a%2Fb/3d-model/c-1", "https://thangs.com/designer/%2e%2E/3d-model/c-1",
    "https://thangs.com/designer/a/3d-model/%20-1", "https://thangs.com/designer/a%E2%80%8Bb/3d-model/c-1",
    "https://thangs.com/designer/a%zz/3d-model/c-1", "https://thangs.com/designer/%ff/3d-model/c-1",
    "https://thangs.com/designer/a!b/3d-model/c'(d)-1", "https://thangs.com/designer/a/3d-model/c", "https://thangs.com/designer/a/3d-model/-1",
    "https://thangs.com/designer/" + "%41" * 240 + "/3d-model/" + "%42" * 700 + "-1", "https://thangs.com/designer/" + "a" * 241 + "/3d-model/b-1",
    "https://thangs.com/m/31415", "https://thangs.com/designer/a%25b/3d-model/c-1", "https://thangs.com/designer/a%0Ab/3d-model/c-1",
    "", "makerworld.com/en/models/1", "ftp://makerworld.com/en/models/1", "https://makerworld.com:443/en/models/1",
    "https://user@makerworld.com/en/models/1", "https://makerworld.com.example.org/en/models/1", "https://example.org/en/models/1",
    "https://makerworld.com./en/models/1", " https://makerworld.com/en/models/1", "https://makerworld.com/en/models/1 2",
    "https://makerworld.com\\@example.org/en/models/1", "https://m\u0430kerworld.com/en/models/1", "https://127.0.0.1/en/models/1",
    "https://makerworld.com", "https://makerworld.com?/en/models/1", "https://makerworld.com/en/models/1;a", "https://makerworld.com/en%2Fmodels/1",
]
# What somebody could write or paste as a title, a name or a licence.
TEXTS = [
    "Cable clip", "  Cable \t clip\n\nfor desks ", "", "   ", "See https://example.org/a?b for more", "Clip,www.example.org and more",
    "CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)", "javascript:alert(1)", "xJavaScript:alert(1) x", "metadata: none",
    "steam://run/1 now", "a+steam://run/1", "(steam://run/1)", "1ftp://a b", "a//b c", "and/or", "file:///C:/a.stl", "Mailto:a@example.org",
    "10:30", "https:/one", "http//two", "blob:x data:y", "J\u00fcrgen \u6050\u9f99 \U0001f996", "a\u200bb\u00adc", "a\u202egnp.exe", "bell\u0007s",
    "a\u001cb\u0085c", "one\u00a0two\u2003three", "\ue000private", "x" * 239 + " y", "x" * 240 + "y", "x" * 238 + " https://example.org",
    "https://www.printables.com/de/model/99-lid/files", " https://thingiverse.com/thing:42 ", "y" * 1001, "<b>bold</b> & more", "a_https://b", "\u00e4http://b",
    "\u00e4ftp://b", "-ftp://b",
]


def record_links():
    answers = []
    for link in LINKS:
        try:
            page = model_reference(link)
        except ExternalFailure:
            page = None
        answers.append({"link": link, "page": page})
    return {"links": answers}


def record_texts():
    return {"texts": [{"text": text, **bookmark_fields({"title": text, "licenseEvidence": text})} for text in TEXTS]}


def text(answer):
    return json.dumps(answer, indent=1, sort_keys=True, allow_nan=False) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="compare with the recorded answers instead of writing them")
    check = parser.parse_args().check
    inputs = sorted(p for folder in (ROOT / "tests/fixtures", HERE / "inputs") for p in folder.iterdir() if p.suffix in MODELS)
    if len({p.name for p in inputs}) != len(inputs):
        sys.exit("Two test models have the same name.")
    answers = {f"{p.name}.json": text(record(p)) for p in inputs}
    answers |= {f"edits/{edit[0]}.json": text(record_edit(*edit)) for edit in EDITS}
    answers |= {f"chains/{name}.json": text(record_chain(name, *chain)) for name, chain in CHAINS.items()}
    checks = {f"checks/{p.name}.json": record_checks(p) for p in inputs}
    checks = {name: text(answer) for name, answer in checks.items() if answer is not None}
    measures = {f"measures/{p.name}.json": record_measures(p) for p in inputs}
    measures = {name: text(answer) for name, answer in measures.items() if answer is not None}
    answers |= checks | measures
    answers |= {"web/links.json": text(record_links()), "web/texts.json": text(record_texts())}

    expected = HERE / "expected"
    if check:
        found = {p.relative_to(expected).as_posix(): p.read_text(encoding="utf-8") for p in expected.rglob("*.json")}
        stale = sorted(name for name in found.keys() | answers.keys() if found.get(name) != answers.get(name))
        if stale:
            sys.exit("Out of date: " + ", ".join(stale))
    else:
        for path in expected.rglob("*.json"):
            path.unlink()
        for folder in ("edits", "chains", "checks", "measures", "web"):
            (expected / folder).mkdir(parents=True, exist_ok=True)
        for name, answer in answers.items():
            (expected / name).write_text(answer, encoding="utf-8", newline="\n")
    refused = sum(answer.count('"refused"') for answer in answers.values())
    steps = sum(len(steps) for _, steps in CHAINS.values())
    print(f"{len(inputs)} models, {len(EDITS)} edits, {steps} steps, {len(checks)} checks and {len(measures)} measured, "
          f"{refused} refused, {len(LINKS)} links and {len(TEXTS)} texts")


if __name__ == "__main__":
    main()
