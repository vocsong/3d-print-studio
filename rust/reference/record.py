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


def record_chain(name, model, steps):
    recorded = []
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        files = {}
        if model is None:
            scene = {"schemaVersion": 1, "objects": [], "plates": [{"id": "1", "objectIds": []}], "filaments": []}
        else:
            path = HERE / "inputs" / model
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
                       "operation": operation, "selections": picks, "parameters": parameters}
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

    expected = HERE / "expected"
    if check:
        found = {p.relative_to(expected).as_posix(): p.read_text(encoding="utf-8") for p in expected.rglob("*.json")}
        stale = sorted(name for name in found.keys() | answers.keys() if found.get(name) != answers.get(name))
        if stale:
            sys.exit("Out of date: " + ", ".join(stale))
    else:
        for path in expected.rglob("*.json"):
            path.unlink()
        for folder in ("edits", "chains"):
            (expected / folder).mkdir(parents=True, exist_ok=True)
        for name, answer in answers.items():
            (expected / name).write_text(answer, encoding="utf-8", newline="\n")
    refused = sum(answer.count('"refused"') for answer in answers.values())
    steps = sum(len(steps) for _, steps in CHAINS.values())
    print(f"{len(inputs)} models, {len(EDITS)} edits and {steps} steps, {refused} refused")


if __name__ == "__main__":
    main()
