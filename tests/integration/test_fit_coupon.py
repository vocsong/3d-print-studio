"""Fit-coupon worker contracts, measured from the staged STL and imported STEP."""

import copy

import numpy as np
import pytest
import trimesh
from OCP.BRepAdaptor import BRepAdaptor_Surface
from OCP.GeomAbs import GeomAbs_Cylinder
from test_geometry_edits import Harness, empty, select

from services.workers.geometry import GeometryError, operations, write_step
from services.workers.geometry._core import mesh_asset
from services.workers.geometry._step import load_solid


NOMINAL = {"pegDiameter": 8, "diametralClearance": 0.30}
STL_ATOL = 1e-5  # Float32 STL corners, well below a hundredth of a millimetre.
STEP_ATOL = 1e-7


def _create(h, scene=None, **parameters):
    return h.edit(empty() if scene is None else scene, "createFitCoupon", {**NOMINAL, **parameters})


def _assert_facts(obj, peg, hole, clearance):
    assert obj["geometryReport"]["fitCoupon"] == pytest.approx({
        "pegDiameterMm": peg, "holeDiameterMm": hole, "diametralClearanceMm": clearance, "centerSpacingMm": 20,
    }, rel=0, abs=1e-10)


def _shells(h, obj):
    ordered = mesh_asset(obj, h.assets)  # Validate and read the revision-bound STL, not the preview or report.
    mesh = trimesh.Trimesh(vertices=ordered.vertices, faces=ordered.faces, process=False)
    peg, ring = sorted(mesh.split(only_watertight=False, repair=False), key=lambda shell: shell.bounds[0, 0])
    return peg, ring


def _section_circles(shell, z):
    """Return (diameter, center x, center y) for each closed contour, smallest first."""
    section = shell.section(plane_normal=(0, 0, 1), plane_origin=(0, 0, z))
    assert section is not None and section.is_closed
    circles = []
    for loop in section.discrete:
        xy = loop[:-1, :2]  # The last point repeats the first.
        edges = np.roll(xy, -1, axis=0) - xy
        directions = edges / np.linalg.norm(edges, axis=1)[:, None]
        # Cutting triangles inserts extra points on straight chords; only turns lie on the circle.
        corners = xy[np.linalg.norm(directions - np.roll(directions, 1, axis=0), axis=1) > 1e-4]
        fit, _, rank, _ = np.linalg.lstsq(np.c_[2 * corners, np.ones(len(corners))], (corners**2).sum(axis=1), rcond=None)
        assert rank == 3
        radii = np.linalg.norm(corners - fit[:2], axis=1)
        np.testing.assert_allclose(radii, radii.mean(), rtol=0, atol=STL_ATOL)
        circles.append((2 * radii.mean(), *fit[:2]))
    return sorted(circles)


def _placed_cylinders(solid):
    """Exact (radius, axis y, axis z, x-min, x-max) for each X-aligned cylindrical face."""
    walls = []
    for face in solid.Faces():
        surface = BRepAdaptor_Surface(face.wrapped)
        if surface.GetType() == GeomAbs_Cylinder:
            cylinder = surface.Cylinder()
            axis = cylinder.Axis()
            # Mirror may reverse the parametrization. The transverse axis coordinates cannot change.
            np.testing.assert_allclose(np.abs(axis.Direction().Coord()), [1, 0, 0], rtol=0, atol=STEP_ATOL)
            _, y, z = axis.Location().Coord()
            x0, x1 = sorted(surface.Value(surface.FirstUParameter(), v).X()
                            for v in (surface.FirstVParameter(), surface.LastVParameter()))
            walls.append((cylinder.Radius(), y, z, x0, x1))
    assert len(walls) == 2
    return sorted(walls)


def test_fit_coupon_catalogue_declares_two_explicit_dimensions():
    entry, = [entry for entry in operations() if entry["operation"] == "createFitCoupon"]
    assert (entry["minimumSelections"], entry["maximumSelections"]) == (0, 0)
    schema = entry["parameterSchema"]
    assert schema["additionalProperties"] is False
    assert set(schema["required"]) == set(NOMINAL)
    assert set(schema["properties"]) == {*NOMINAL, "origin", "name", "plateId"}
    for field, limits in (("pegDiameter", (4, 10)), ("diametralClearance", (0, 2))):
        prop = schema["properties"][field]
        assert (prop["type"], prop["minimum"], prop["maximum"], prop["multipleOf"]) == ("number", *limits, 0.01)


def test_fit_coupon_ordered_stl_measures_two_disjoint_closed_shells(tmp_path):
    h = Harness(tmp_path)
    scene = _create(h)
    obj, = scene["objects"]
    assert scene["plates"][0]["objectIds"] == [obj["objectId"]]
    assert obj["kind"] == "parametric"
    assert obj["featureGraph"] == {
        "schemaVersion": 1, "base": "template", "type": "fitCoupon", "parameters": NOMINAL, "features": [],
    }
    _assert_facts(obj, 8, 8.30, 0.30)
    report = obj["geometryReport"]
    assert report["watertight"] and report["components"] == 2

    peg, ring = _shells(h, obj)
    assert peg.is_volume and ring.is_volume
    assert (peg.euler_number, ring.euler_number) == (2, 0)  # Unpierced peg; a through-hole in the ring.
    # Local bbox [0,0,0]–[36,16,8], with a 4 mm separation along X.
    np.testing.assert_allclose([peg.bounds, ring.bounds], [[[0, 0, 0], [16, 16, 8]], [[20, 0, 0], [36, 16, 3]]],
                               rtol=0, atol=STL_ATOL)
    base_z = peg.vertices[np.linalg.norm(peg.vertices[:, :2] - (8, 8), axis=1) > 6, 2]
    assert base_z.max() == pytest.approx(3, rel=0, abs=STL_ATOL)
    np.testing.assert_allclose(_section_circles(peg, 1.5), [(16, 8, 8)], rtol=0, atol=STL_ATOL)
    np.testing.assert_allclose(_section_circles(peg, 5.5), [(8, 8, 8)], rtol=0, atol=STL_ATOL)
    np.testing.assert_allclose(_section_circles(ring, 1.5), [(8.30, 28, 8), (16, 28, 8)], rtol=0, atol=STL_ATOL)


@pytest.mark.parametrize(("peg_diameter", "clearance", "hole_diameter"), [
    pytest.param(4, 0, 4, id="minimum-peg-zero-clearance"),
    pytest.param(10, 2, 12, id="maximum-peg-and-clearance"),
])
def test_fit_coupon_accepts_inclusive_bounds(tmp_path, peg_diameter, clearance, hole_diameter):
    h = Harness(tmp_path)
    obj, = _create(h, pegDiameter=peg_diameter, diametralClearance=clearance)["objects"]
    _assert_facts(obj, peg_diameter, hole_diameter, clearance)
    peg, ring = _shells(h, obj)
    np.testing.assert_allclose(_section_circles(peg, 5.5), [(peg_diameter, 8, 8)], rtol=0, atol=STL_ATOL)
    np.testing.assert_allclose(_section_circles(ring, 1.5), [(hole_diameter, 28, 8), (16, 28, 8)], rtol=0, atol=STL_ATOL)


@pytest.mark.parametrize("parameters", [
    pytest.param({"diametralClearance": 0.30}, id="peg-missing"),
    pytest.param({"pegDiameter": 8}, id="clearance-missing"),
    pytest.param({**NOMINAL, "pegDiameter": "8.00"}, id="numeric-string"),
    pytest.param({**NOMINAL, "diametralClearance": True}, id="boolean"),
    pytest.param({**NOMINAL, "pegDiameter": float("nan")}, id="non-finite"),
    pytest.param({**NOMINAL, "holeDiameter": 8.30}, id="unexpected-derived-dimension"),
])
def test_fit_coupon_rejects_malformed_create_parameters(tmp_path, parameters):
    with pytest.raises(GeometryError):
        Harness(tmp_path).edit(empty(), "createFitCoupon", parameters)


@pytest.mark.parametrize(("field", "value"), [
    pytest.param("pegDiameter", 3.99, id="peg-below-minimum"),
    pytest.param("pegDiameter", 10.01, id="peg-above-maximum"),
    pytest.param("diametralClearance", -0.01, id="clearance-below-zero"),
    pytest.param("diametralClearance", 2.01, id="clearance-above-maximum"),
    pytest.param("pegDiameter", 8.000000000000002, id="peg-just-off-grid"),
    pytest.param("diametralClearance", 0.305, id="clearance-between-grid-points"),
])
def test_fit_coupon_enforces_ranges_and_exact_hundredths_on_create_and_edit(tmp_path, field, value):
    h = Harness(tmp_path)
    scene = _create(h)
    obj, = scene["objects"]
    patch = {field: value}
    with pytest.raises(GeometryError):
        _create(h, **patch)
    with pytest.raises(GeometryError):
        h.edit(scene, "setParameters", {"parameters": patch}, [select(obj)])


def test_fit_coupon_named_parameter_edits_rebuild_without_mutating_input(tmp_path):
    h = Harness(tmp_path)
    scene = _create(h, origin=[2, 3, 4])
    original = copy.deepcopy(scene)
    obj, = scene["objects"]
    path = h.assets[obj["meshAssetId"]]
    original_stl = path.read_bytes()
    original_peg, original_ring = _shells(h, obj)

    changed = h.edit(scene, "setParameters", {"parameters": {"diametralClearance": 0.57}}, [select(obj)])
    updated, = changed["objects"]
    assert updated["objectId"] == obj["objectId"] and updated["matrix"] == obj["matrix"]
    assert updated["geometryRevision"] != obj["geometryRevision"]
    assert updated["featureGraph"]["parameters"] == {"pegDiameter": 8, "diametralClearance": 0.57}
    _assert_facts(updated, 8, 8.57, 0.57)
    peg, ring = _shells(h, updated)
    # A clearance-only edit keeps every peg triangle, independent of face/corner order.
    def local_triangles(shell):
        return {tuple(sorted(map(tuple, triangle))) for triangle in shell.triangles}

    assert local_triangles(peg) == local_triangles(original_peg)
    np.testing.assert_allclose(ring.bounds, original_ring.bounds, rtol=0, atol=STL_ATOL)
    np.testing.assert_allclose(_section_circles(ring, 1.5), [(8.57, 28, 8), (16, 28, 8)], rtol=0, atol=STL_ATOL)

    resized, = h.edit(changed, "setParameters", {"parameters": {"pegDiameter": 8.28}}, [select(updated)])["objects"]
    assert resized["featureGraph"]["parameters"] == {"pegDiameter": 8.28, "diametralClearance": 0.57}
    _assert_facts(resized, 8.28, 8.85, 0.57)
    peg, ring = _shells(h, resized)
    np.testing.assert_allclose(_section_circles(peg, 5.5), [(8.28, 8, 8)], rtol=0, atol=STL_ATOL)
    np.testing.assert_allclose(_section_circles(ring, 1.5), [(8.85, 28, 8), (16, 28, 8)], rtol=0, atol=STL_ATOL)

    # holeDiameter is a valid named dimension for other templates, but is derived here.
    with pytest.raises(GeometryError):
        h.edit(scene, "setParameters", {"parameters": {"holeDiameter": 9}}, [select(obj)])
    assert scene == original and path.read_bytes() == original_stl


def test_fit_coupon_move_keeps_local_facts_but_split_bakes_them_away(tmp_path):
    h = Harness(tmp_path)
    start = empty()
    start["plates"].append({"id": "test-plate", "objectIds": []})
    scene = _create(h, start, origin=[5, 9, 2], name="Bench coupon", plateId="test-plate")
    obj, = scene["objects"]
    assert obj["name"] == "Bench coupon"
    assert [plate["objectIds"] for plate in scene["plates"]] == [[], [obj["objectId"]]]
    np.testing.assert_allclose(obj["bounds"], [[5, 9, 2], [41, 25, 10]], rtol=0, atol=STL_ATOL)

    moved = h.edit(scene, "move", {"offset": [10, -3, 1]}, [select(obj)])
    placed, = moved["objects"]
    assert placed["geometryRevision"] == obj["geometryRevision"] and moved["_files"] == {}
    assert placed["featureGraph"] == obj["featureGraph"]
    assert placed["geometryReport"]["fitCoupon"] == obj["geometryReport"]["fitCoupon"]
    np.testing.assert_allclose(placed["bounds"], [[15, 6, 3], [51, 22, 11]], rtol=0, atol=STL_ATOL)

    split = h.edit(moved, "splitComponents", selected=[select(placed)])
    left, right = sorted(split["objects"], key=lambda part: part["bounds"][0][0])
    for part in (left, right):
        assert part["kind"] == "mesh" and "featureGraph" not in part
        assert part["geometryReport"]["components"] == 1 and "fitCoupon" not in part["geometryReport"]
    np.testing.assert_allclose([left["bounds"], right["bounds"]],
                               [[[15, 6, 3], [31, 22, 11]], [[35, 6, 3], [51, 22, 6]]], rtol=0, atol=STL_ATOL)
    with pytest.raises(GeometryError):
        write_step(split, left["objectId"], h.assets, tmp_path / "baked.step")


def test_fit_coupon_native_step_round_trips_two_placed_analytic_solids(tmp_path):
    h = Harness(tmp_path)
    scene = _create(h)
    obj, = scene["objects"]
    # (x,y,z) -> (10 + 2z, 90 - 2x, 4 + 2y): tilted, mirrored, and uniformly scaled.
    matrix = [0, 0, 2, 10, -2, 0, 0, 90, 0, 2, 0, 4, 0, 0, 0, 1]
    placed = h.edit(scene, "setTransform", {"matrix": matrix}, [select(obj)])
    path = tmp_path / "placed.step"
    write_step(placed, obj["objectId"], h.assets, path)

    imported = h.import_file(path)
    assert len(imported["objects"]) == 2
    measured = []
    for item in imported["objects"]:
        assert item["kind"] == "imported_solid" and "featureGraph" not in item
        assert "fitCoupon" not in item["geometryReport"]
        _, solid = load_solid(item, h.assets)
        assert solid.isValid() and len(solid.Solids()) == 1
        measured.append(_placed_cylinders(solid))
    # Sort the solids by their measured axis Y so STEP transfer order is immaterial.
    peg, ring = sorted(measured, key=lambda walls: walls[0][1], reverse=True)
    np.testing.assert_allclose([peg, ring], [
        [(8, 74, 20, 16, 26), (16, 74, 20, 10, 16)],
        [(8.30, 34, 20, 10, 16), (16, 34, 20, 10, 16)],
    ], rtol=0, atol=STEP_ATOL)

    stretched = h.edit(placed, "scale", {"factors": [1, 2, 1]}, [select(obj)])
    with pytest.raises(GeometryError, match="uniformly scaled"):
        write_step(stretched, obj["objectId"], h.assets, tmp_path / "stretched.step")
