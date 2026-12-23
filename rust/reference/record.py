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

from services.workers.geometry import GeometryError, edit_scene, import_model  # noqa: E402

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

    expected = HERE / "expected"
    if check:
        found = {p.relative_to(expected).as_posix(): p.read_text(encoding="utf-8") for p in expected.rglob("*.json")}
        stale = sorted(name for name in found.keys() | answers.keys() if found.get(name) != answers.get(name))
        if stale:
            sys.exit("Out of date: " + ", ".join(stale))
    else:
        for path in expected.rglob("*.json"):
            path.unlink()
        (expected / "edits").mkdir(parents=True, exist_ok=True)
        for name, answer in answers.items():
            (expected / name).write_text(answer, encoding="utf-8", newline="\n")
    refused = sum('"refused"' in answer for answer in answers.values())
    print(f"{len(inputs)} models and {len(EDITS)} edits, {refused} refused")


if __name__ == "__main__":
    main()
