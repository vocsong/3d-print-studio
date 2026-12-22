"""Bound one saved STEP occurrence from its retained, verified B-rep."""

from __future__ import annotations

from math import isclose, isfinite, tau
import re

import numpy as np

from ._core import MAX_FACES, MAX_MM, STL_HEADER, GeometryError, digest, matrix, read_data, stl_bytes
from ._step import brep_mesh, load_solid

MODE = "brepBounds"
METHOD = "occt-brep-optimal-v1"
FAMILIES = ("straight-edged-planar", "capped-cylinder")
TIMEOUT = 25
MEMORY = 1536 * 1024**2
_CONFUSION_MM = 1e-7
_HASH = re.compile(r"[0-9a-f]{64}\Z")


class SolidBoundsUnavailable(GeometryError):
    code = "SOLID_BOUNDS_UNAVAILABLE"


class StaleSolidRevision(GeometryError):
    code = "STALE_SOLID_REVISION"


def _require(ok, message):
    if not ok:
        raise SolidBoundsUnavailable(message)


def binding(scene, command):
    """Use only the saved object/plate; never accept a caller path or asset ID."""
    parameters = command["parameters"]
    claimed = parameters.get("solidRevision")
    _require(set(parameters) == {"mode", "solidRevision"} and isinstance(claimed, str) and _HASH.fullmatch(claimed),
             "Solid bounds requires a reviewed solid revision, without points or bed settings.")
    return occurrence_binding(scene, command, claimed)


def occurrence_binding(scene, command, claimed):
    selections = command.get("selections", [])
    _require(command.get("source") == "user", "Measure the solid directly in Workspace.")
    _require(isinstance(selections, list) and len(selections) == 1 and isinstance(selections[0], dict),
             "Select exactly one whole imported STEP solid.")
    select = selections[0]
    _require(select.get("kind") == "object" and not select.get("elementIds"), "Solid measurement requires a whole-object selection.")
    obj = next((o for o in scene["objects"] if o["objectId"] == select.get("objectId")), None)
    _require(obj is not None and obj["geometryRevision"] == select.get("geometryRevision") and obj["kind"] == "imported_solid"
             and isinstance(obj.get("solidAssetId"), str) and bool(obj["solidAssetId"]),
             "Select a current imported STEP solid with retained B-rep geometry.")
    if claimed != obj.get("solidRevision"):
        raise StaleSolidRevision("The retained solid changed. Reselect the current solid before measuring.")
    plates = [p["id"] for p in scene["plates"] if obj["objectId"] in p["objectIds"]]
    _require(len(plates) == 1, "The selected solid does not belong to exactly one saved plate.")
    return {"objectId": obj["objectId"], "plate": plates[0], "geometryRevision": obj["geometryRevision"],
            "solidRevision": claimed, "matrix": obj["matrix"]}


def _near_parallel(axis, other):
    return float(np.linalg.norm(np.cross(axis, other.Coord()))) <= 1e-12


def _capped_cylinder(body, caps):
    from OCP.BRep import BRep_Tool
    from OCP.BRepAdaptor import BRepAdaptor_Curve, BRepAdaptor_Surface

    surface = BRepAdaptor_Surface(body.wrapped, True)
    if not isclose(surface.LastUParameter() - surface.FirstUParameter(), tau, rel_tol=0, abs_tol=1e-12):
        return False
    cylinder = surface.Cylinder()
    axis, origin = np.asarray(cylinder.Axis().Direction().Coord()), np.asarray(cylinder.Location().Coord())
    edges = body.Edges()
    if len(edges) != 3 or sorted(e.geomType() for e in edges) != ["CIRCLE", "CIRCLE", "LINE"]:
        return False
    positions, circles = [], []
    for cap in caps:
        wires = cap.Wires()
        if len(wires) != 1 or len(wires[0].Edges()) != 1:
            return False
        edge, = wires[0].Edges()
        if edge.geomType() != "CIRCLE" or not BRep_Tool.IsClosed_s(edge.wrapped) or not any(e.wrapped.IsSame(edge.wrapped) for e in edges):
            return False
        curve = BRepAdaptor_Curve(edge.wrapped)
        circle = curve.Circle()
        normal = BRepAdaptor_Surface(cap.wrapped, True).Plane().Axis().Direction()
        if not (isclose(curve.LastParameter() - curve.FirstParameter(), tau, rel_tol=0, abs_tol=1e-12)
                and isclose(circle.Radius(), cylinder.Radius(), rel_tol=0, abs_tol=_CONFUSION_MM)
                and _near_parallel(axis, normal) and _near_parallel(axis, circle.Axis().Direction())):
            return False
        delta = np.asarray(circle.Location().Coord()) - origin
        if float(np.linalg.norm(np.cross(axis, delta))) > _CONFUSION_MM:
            return False
        positions.append(float(axis @ delta))
        circles.append(edge)
    return (abs(positions[0] - positions[1]) > _CONFUSION_MM and not circles[0].wrapped.IsSame(circles[1].wrapped))


def _family(shape):
    from OCP.BRep import BRep_Tool

    _require(shape.ShapeType() == "Solid", "Solid bounds requires one closed B-rep solid.")
    faces, shells = shape.Faces(), shape.Shells()
    _require(0 < len(faces) <= 4096 and len(shells) == 1 and BRep_Tool.IsClosed_s(shells[0].wrapped) and shape.isValid(),
             "Solid bounds requires one valid, bounded closed shell.")
    types = [face.geomType() for face in faces]
    if all(kind == "PLANE" for kind in types) and all(edge.geomType() == "LINE" for edge in shape.Edges()):
        return FAMILIES[0]
    if sorted(types) == ["CYLINDER", "PLANE", "PLANE"]:
        body, = (face for face, kind in zip(faces, types, strict=True) if kind == "CYLINDER")
        if _capped_cylinder(body, [face for face, kind in zip(faces, types, strict=True) if kind == "PLANE"]):
            return FAMILIES[1]
    raise SolidBoundsUnavailable("Solid bounds supports straight-edged planar solids and full circular cylinders with perpendicular caps.")


def verified_solid(obj, assets):
    """Return verified local/placed shapes, family and saved affine. No cached points are authority."""
    from OCP.gp import gp_Trsf

    transform = matrix(obj["matrix"])
    singular = np.linalg.svd(transform[:3, :3], compute_uv=False)
    _require(np.allclose(singular, singular[0], rtol=1e-10, atol=0),
             "Solid measurement requires rigid, mirrored or uniformly scaled placement. Use mesh measurement for shear or nonuniform scale.")
    cq, native = load_solid(obj, assets)
    family = _family(native)
    native_volume = native.Volume()
    _require(isfinite(native_volume) and native_volume > 1e-12, "The retained B-rep does not have a valid local volume.")
    mesh = read_data(assets[obj["meshAssetId"]], 84 + 50 * MAX_FACES)
    _require(mesh.startswith(STL_HEADER) and digest(mesh) == obj["geometryRevision"],
             "The stored mesh does not match the saved geometry revision.")
    _require(digest(stl_bytes(brep_mesh(native))) == obj["geometryRevision"],
             "The retained solid does not reproduce this saved mesh revision.")

    trsf = gp_Trsf()
    trsf.SetValues(*transform[:3].ravel().tolist())
    normalized = np.asarray([[trsf.Value(i, j) for j in range(1, 5)] for i in range(1, 4)])
    _require(np.max(np.abs(normalized[:, :3] - transform[:3, :3])) <= singular[0] * 1e-10
             and np.array_equal(normalized[:, 3], transform[:3, 3]), "OCCT could not preserve the reviewed placement.")
    placed = native.transformShape(cq.Matrix(trsf))
    volume = placed.Volume()
    _require(placed.isValid() and isfinite(volume) and volume > 0, "The placed solid is not a valid positive-volume B-rep.")
    return native, placed, family, transform


def placed_bounds(placed):
    """Check the analytic extremities, not the (possibly narrower) STL or centroids."""
    from OCP.Bnd import Bnd_Box
    from OCP.BRepBndLib import BRepBndLib

    box = Bnd_Box()
    box.SetGap(0)
    BRepBndLib.AddOptimal_s(placed.wrapped, box, False, False)
    _require(not box.IsVoid() and not box.IsOpen(), "OCCT could not determine finite solid bounds.")
    extents = box.Get()
    lo, hi = list(extents[:3]), list(extents[3:])
    dims = [b - a for a, b in zip(lo, hi, strict=True)]
    _require(all(-MAX_MM <= x <= MAX_MM for x in extents) and all(x > 0 for x in dims),
             "The placed solid is outside the supported millimetre bounds.")
    return [lo, hi], dims


def measure(obj, assets):
    """Pair the solid with the saved ordered mesh; measure only the placed B-rep."""
    try:
        _, placed, family, _ = verified_solid(obj, assets)
        bounds, dims = placed_bounds(placed)
        return {"surface": "brep", "family": family, "bounds": bounds, "dimensions": dims}
    except SolidBoundsUnavailable:
        raise
    except Exception:
        # Do not forward OCCT diagnostics, paths, or unverified measurement numbers.
        raise SolidBoundsUnavailable("Could not verify the saved B-rep. Use mesh bounds or restore the original STEP solid.") from None
