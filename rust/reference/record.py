"""Record what the Python version makes of each test model, for the Rust app to match.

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

from services.workers.geometry import GeometryError, import_model  # noqa: E402

MODELS = (".stl", ".step", ".stp", ".3mf", ".glb", ".gltf")
# An STL file doesn't say which unit it uses, so these name the one the user picked.
UNITS = {"cube-inches.stl": "inch"}
# The files that come with an object. Their names come from their exact bytes, which Rust doesn't
# have to reproduce, so only which ones exist is recorded.
STORED = {"mesh": "meshAssetId", "preview": "previewAssetId", "solid": "solidAssetId", "texture": "textureAssetId"}
DERIVED = (*STORED.values(), "geometryRevision", "solidRevision")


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


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="compare with the recorded answers instead of writing them")
    check = parser.parse_args().check
    inputs = sorted(p for folder in (ROOT / "tests/fixtures", HERE / "inputs") for p in folder.iterdir() if p.suffix in MODELS)
    if len({p.name for p in inputs}) != len(inputs):
        sys.exit("Two test models have the same name.")
    answers = {f"{p.name}.json": json.dumps(record(p), indent=1, sort_keys=True, allow_nan=False) + "\n" for p in inputs}

    expected = HERE / "expected"
    if check:
        found = {p.name: p.read_text(encoding="utf-8") for p in expected.glob("*.json")}
        stale = sorted(name for name in found.keys() | answers.keys() if found.get(name) != answers.get(name))
        if stale:
            sys.exit("Out of date: " + ", ".join(stale))
    else:
        for path in expected.glob("*.json"):
            path.unlink()
        for name, text in answers.items():
            (expected / name).write_text(text, encoding="utf-8", newline="\n")
    print(f"{len(answers)} models, {sum('\"refused\"' in text for text in answers.values())} refused")


if __name__ == "__main__":
    main()
