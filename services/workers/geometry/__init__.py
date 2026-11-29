"""Data-only geometry worker contract; the caller owns persistence and isolation."""

from pathlib import Path

from ._catalog import operations
from ._core import UNITS, Artifacts, GeometryError, digest, finding, label, make_scene, need, new_object, parse_stl, read_data
from ._edit import edit_scene, validate_slice_scene
from ._gltf import import_gltf
from ._step import STEP_LIMIT, import_step, write_step
from ._three_mf import import_3mf, write_3mf

__all__ = ["GeometryError", "import_model", "edit_scene", "operations", "write_3mf", "write_step", "validate_slice_scene"]


def import_model(path: Path, filename: str, out: Path, units: str = "mm") -> dict:
    """Read a bounded supported model and emit the immutable asset staging map."""
    need(isinstance(filename, str) and 0 < len(filename) <= 512, "Invalid input filename")
    display_name = filename.replace("\\", "/").rsplit("/", 1)[-1]
    ext = Path(display_name).suffix.lower()
    need(ext in (".stl", ".step", ".stp", ".glb", ".gltf", ".3mf"), "Only STL, STEP, embedded GLB/glTF and editable 3MF are supported")
    artifacts = Artifacts(out)
    data = read_data(path, STEP_LIMIT) if ext in (".step", ".stp") else read_data(path)
    if ext == ".stl":
        scene = make_scene(display_name, "stl")
        mesh = parse_stl(data, units)
        obj = new_object("obj-0001", label(Path(display_name).stem))
        artifacts.mesh(obj, mesh, {})
        scene["objects"].append(obj)
        scene["plates"][0]["objectIds"].append(obj["objectId"])
        scene["preservation"].update(sourceUnits=units.lower(), unitsAssumed=True)
        finding(scene, "units", "transformed", "STL is unitless; the declared input unit was converted to millimetres.")
        if obj["geometryReport"]["volumeMm3"] is None:
            finding(scene, "meshDefects", "retained", "Source defects are reported, not automatically repaired.")
    elif ext == ".3mf":
        scene = import_3mf(data, display_name, artifacts)
    elif ext in (".glb", ".gltf"):
        scene = import_gltf(data, display_name, artifacts, binary=ext == ".glb")
    else:
        scene = import_step(data, display_name, artifacts)
    # Local ordinals are scoped to the source bytes, not the parent project. This
    # allows different imports to coexist while keeping replays deterministic.
    tag = digest(data)[:20]
    if ext == ".stl":
        tag = digest(f"{tag}:{UNITS[units.lower()]}".encode("ascii"))[:20]
    ids = {}
    for i, obj in enumerate(scene["objects"], 1):
        oid = f"obj-{tag}-{i:04d}"
        ids[obj["objectId"]] = oid
        obj["objectId"] = oid
        if "partId" in obj:
            obj["partId"] = f"part-{oid}"
        if "assembly" in obj:
            obj["assembly"]["buildKey"] = f"{tag}-{obj['assembly']['buildKey']}"
    for plate in scene["plates"]:
        plate["objectIds"] = [ids[oid] for oid in plate["objectIds"]]
    scene["_files"] = artifacts.files
    return scene
