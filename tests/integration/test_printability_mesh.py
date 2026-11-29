"""Plate mesh review against synthetic ordered STL files, without a worker or slicer launch."""

import copy
import json
import struct
from types import SimpleNamespace

import manifold3d
import numpy as np
import pytest

from services.workers.geometry import _printability as review
from services.workers.geometry._core import STL_HEADER, GeometryError, Mesh, digest, new_object, stl_bytes
from services.workers.mesh_review_limits import MAX_COMPONENT_DETAILS, MAX_OBJECTS, MAX_SECTION_VERTICES, MAX_TRIANGLES

_HINTS = {"outerWallWidthMm": 0.4, "firstLayerHeightMm": 0.2, "supportsEnabled": False}
_BOX_VERTICES = np.array([(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0),
                          (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)])
_BOX_FACES = np.array([(0, 2, 1), (0, 3, 2), (4, 5, 6), (4, 6, 7), (0, 1, 5), (0, 5, 4),
                       (1, 2, 6), (1, 6, 5), (2, 3, 7), (2, 7, 6), (3, 0, 4), (3, 4, 7)])
_STL_PREFIX = len(STL_HEADER) + 4


def _box(size=(5, 4, 8), origin=(0, 0, 0)):
    return (_BOX_VERTICES * size + origin)[_BOX_FACES]


def _placement(scale=(1, 1, 1), origin=(0, 0, 0)):
    matrix = np.diag([*scale, 1.0])
    matrix[:3, 3] = origin
    return matrix


def _asset_bytes(tmp_path, name, data, placement=None):
    path = tmp_path / f"{name}.stl"
    path.write_bytes(data)
    revision = digest(data)
    obj = new_object(name, name, transform=placement if placement is not None else np.eye(4))
    # Stale scene metadata must not drive either topology or the work budget.
    obj.update(meshAssetId=f"mesh-{revision}", geometryRevision=revision,
               geometryReport={"triangles": 1, "components": 99, "watertight": True})
    return obj, {obj["meshAssetId"]: path}


def _asset(tmp_path, name, triangles, placement=None):
    return _asset_bytes(tmp_path, name, stl_bytes(Mesh.triangles(triangles)), placement)


def _read_one(obj, paths, hints=_HINTS):
    item, = review.inspect_plate([obj], paths, hints)["objects"]
    return item


def _sampled(narrow, examined=7):
    return {"state": "sampled", "planes": 7, "examinedIslands": examined, "narrowIslands": narrow}


def _unavailable(reason):
    return {"state": "unavailable", "reason": reason}


def _must_not_run(*args, **kwargs):
    pytest.fail("Called work that should have been gated")


@pytest.mark.parametrize(("width", "narrow"), [(0.28, 7), (0.397, 7), (0.399, 0), (0.4, 0), (0.7, 0), (5.0, 0)])
def test_sections_use_whole_coupon_and_conservative_width_band(tmp_path, width, narrow):
    obj, paths = _asset(tmp_path, "coupon", _box((width, 4, 8)))
    item = _read_one(obj, paths)
    assert item["sectionReview"] == _sampled(narrow)
    assert item["componentCount"] == 1
    assert item["components"][0]["triangles"] == 12
    assert item["aboveFirstLayerCount"] == 0


def _arch():
    # A single closed shell, joined above all seven planes. Each plane has one narrow and one wide leg.
    xz = [(0, 0), (0.3, 0), (0.3, 7.5), (2, 7.5), (2, 0), (3, 0), (3, 7.5), (3, 8), (0, 8), (0, 7.5)]
    vertices = np.array([(x, y, z) for y in (0, 2) for x, z in xz])
    front = np.array([(0, 1, 2), (0, 2, 9), (4, 5, 6), (4, 6, 3),
                      (8, 9, 2), (8, 2, 3), (8, 3, 6), (8, 6, 7)])
    n = len(xz)
    sides = []
    for i in range(n):
        j = (i + 1) % n
        sides.extend([(j, i, i + n), (j, i + n, j + n)])
    return vertices[np.concatenate([front, front[:, ::-1] + n, sides])]


def test_only_whole_disappearing_islands_count(tmp_path):
    obj, paths = _asset(tmp_path, "arch", _arch())
    assert _read_one(obj, paths)["sectionReview"] == _sampled(narrow=7, examined=14)


def test_mirrored_nonuniform_placement_changes_world_width_and_bounds(tmp_path):
    obj, paths = _asset(tmp_path, "base", _box((0.6, 4, 8)))
    placed = {**obj, "objectId": "mirrored", "matrix": _placement((-0.5, 2, 1.5), (900_000, -2, 8)).ravel().tolist()}
    objects = [obj, placed]
    before = copy.deepcopy(objects)
    # An unselected asset need not exist. Padding, placement and revisions must remain untouched.
    result = review.inspect_plate(objects, {**paths, "ignored": tmp_path / "absent.stl"}, _HINTS)
    assert result["method"] == "mesh-detail-v2"
    assert objects == before
    assert digest(paths[obj["meshAssetId"]].read_bytes()) == obj["geometryRevision"]
    assert json.loads(json.dumps(result, allow_nan=False)) == result
    a, b = result["objects"]
    assert (a["objectId"], b["objectId"]) == ("base", "mirrored")
    assert a["sectionReview"] == _sampled(0)
    assert b["sectionReview"] == _sampled(7)
    assert b["aboveFirstLayerCount"] == 1
    detail, = b["components"]
    assert detail["id"] == "c:0"
    assert detail["boundsMm"]["min"] == [900_000 - float(np.float32(0.6)) / 2, -2, 8]
    assert detail["boundsMm"]["max"] == [900_000, 6, 20]


def test_components_follow_first_triangle_and_count_only_world_min_z(tmp_path):
    # The first component contacts the base without sharing any exact edges. The second is within
    # tolerance of the first-layer height. Neither contact nor the support toggle changes the comparison.
    triangles = np.stack([_box((1, 1, 0.5), (2, 1, 0.5)),
                          _box((1, 1, 0.5), (-2, 0, 0.2000005)),
                          _box((5, 4, 0.5), (0, 0, 0))], axis=1).reshape(-1, 3, 3)
    obj, paths = _asset(tmp_path, "stack", triangles)
    result = _read_one(obj, paths)
    assert result == _read_one(obj, paths, {**_HINTS, "supportsEnabled": True})
    assert result["componentCount"] == 3
    assert result["aboveFirstLayerCount"] == 1
    assert [(c["id"], c["triangles"]) for c in result["components"]] == [(f"c:{i}", 12) for i in range(3)]
    assert [c["boundsMm"]["min"] for c in result["components"]] == [
        [2, 1, 0.5], [-2, 0, float(np.float32(0.2000005))], [0, 0, 0],
    ]
    assert result["sectionReview"] == _unavailable("unsupported-topology")


def test_vertex_contact_and_placed_float32_rounding_do_not_join_stored_edges(tmp_path):
    x = np.nextafter(np.float32(1), np.float32(2))
    triangles = np.array([[(1, 0, 0), (1, 1, 0), (2, 0, 0)], [(x, 0, 0), (x, 1, 0), (0, 0, 0)],
                          [(1, 0, 0), (1, -1, 0), (1, -1, 1)]], dtype=np.float64)
    obj, paths = _asset(tmp_path, "edges", triangles, _placement(origin=(900_000, 0, 0)))
    result = _read_one(obj, paths, None)
    assert result["componentCount"] == 3
    assert [c["triangles"] for c in result["components"]] == [1, 1, 1]
    assert result["components"][1]["boundsMm"]["max"][0] == 900_000 + float(x)
    assert result["components"][0]["boundsMm"]["min"][0] == 900_001


def _pinched_torus():
    n = 8
    a, b = np.meshgrid(np.arange(n) * (2 * np.pi / n), np.arange(n) * (2 * np.pi / n), indexing="ij")
    vertices = np.stack([(4 + np.cos(b)) * np.cos(a), (4 + np.cos(b)) * np.sin(a), np.sin(b)], axis=-1).reshape(-1, 3)
    vertices[4 * n] = vertices[0]  # Shared vertex, but its two fans do not share edges.
    i = np.arange(n * n).reshape(n, n)
    j = np.roll(i, -1, axis=0)
    k = np.roll(j, -1, axis=1)
    next_col = np.roll(i, -1, axis=1)
    return vertices[np.stack((i, j, k, i, k, next_col), axis=-1).reshape(-1, 3)]


@pytest.mark.parametrize("defect", ["open", "winding", "inward", "mirrored-inward", "nonmanifold", "degenerate", "pinched"])
def test_unsupported_shells_never_enter_native_sweep(tmp_path, monkeypatch, defect):
    triangles = _box()
    placement = None
    if defect == "open":
        triangles = triangles[1:]
    elif defect == "winding":
        triangles[0] = triangles[0, ::-1]
    elif defect in ("inward", "mirrored-inward"):
        triangles = triangles[:, ::-1]
        placement = _placement((-1, 1, 1)) if defect == "mirrored-inward" else None
    elif defect == "nonmanifold":
        triangles = np.concatenate([triangles, triangles[:1]])
    elif defect == "degenerate":
        triangles[(triangles == (5, 4, 0)).all(axis=2)] = (2, 0, 0)
    else:
        triangles = _pinched_torus()
    obj, paths = _asset(tmp_path, defect, triangles, placement)
    monkeypatch.setattr(review, "_sweep", _must_not_run)
    result = _read_one(obj, paths)
    assert result["componentCount"] == 1
    assert result["sectionReview"] == _unavailable("unsupported-topology")


def test_no_profile_and_unusable_width_keep_descriptive_results(tmp_path, monkeypatch):
    obj, paths = _asset(tmp_path, "raised", _box(origin=(0, 0, 1)))
    monkeypatch.setattr(review, "_sweep", _must_not_run)
    missing = _read_one(obj, paths, None)
    assert missing["aboveFirstLayerCount"] is None
    assert missing["sectionReview"] == _unavailable("no-profile")
    for width in (None, 0.002, float("nan"), float("inf")):
        invalid = _read_one(obj, paths, {**_HINTS, "outerWallWidthMm": width})
        assert invalid["components"] == missing["components"]
        assert invalid["aboveFirstLayerCount"] == 1
        assert invalid["sectionReview"] == _unavailable("unsupported-width")


def test_native_offset_error_returns_no_partial_sample(tmp_path, monkeypatch):
    obj, paths = _asset(tmp_path, "offset-error", _box())
    original = manifold3d.CrossSection.offset
    calls = 0

    def offset(*args, **kwargs):
        nonlocal calls
        calls += 1
        if calls == 2:
            raise RuntimeError("fixture: unpublishable native error text")
        return original(*args, **kwargs)

    monkeypatch.setattr(manifold3d.CrossSection, "offset", offset)
    assert _read_one(obj, paths)["sectionReview"] == _unavailable("sweep-unavailable")
    assert calls == 2


def _round_prism(n):
    radians = np.arange(n) * (2 * np.pi / n)
    bottom = np.column_stack((500 * np.cos(radians), 500 * np.sin(radians), np.zeros(n)))
    vertices = np.vstack([bottom, bottom + (0, 0, 8), [(0, 0, 0), (0, 0, 8)]])
    i = np.arange(n)
    j = (i + 1) % n
    faces = np.concatenate([np.column_stack((i, j, j + n)), np.column_stack((i, j + n, i + n)),
                            np.column_stack((j, i, np.full(n, 2 * n))),
                            np.column_stack((i + n, j + n, np.full(n, 2 * n + 1)))])
    return vertices[faces]


def test_real_section_vertex_budget_precedes_decomposition_and_offset(tmp_path, monkeypatch):
    obj, paths = _asset(tmp_path, "contour-budget", _round_prism(MAX_SECTION_VERTICES + 1))
    monkeypatch.setattr(manifold3d.CrossSection, "decompose", _must_not_run)
    monkeypatch.setattr(manifold3d.CrossSection, "offset", _must_not_run)
    item = _read_one(obj, paths)
    assert item["sectionReview"] == _unavailable("section-budget")
    assert item["componentCount"] == 1


@pytest.mark.parametrize(("limit", "cap"), [("MAX_SECTION_CONTOURS", 1), ("MAX_OBJECT_ISLANDS", 13)])
def test_section_region_caps_never_partially_offset(tmp_path, monkeypatch, limit, cap):
    obj, paths = _asset(tmp_path, "region-budget", _arch())
    monkeypatch.setattr(review, limit, cap)
    monkeypatch.setattr(manifold3d.CrossSection, "offset", _must_not_run)
    assert _read_one(obj, paths)["sectionReview"] == _unavailable("section-budget")


def test_details_capped_across_instances_without_truncating_raised_count(tmp_path):
    count = 20
    triangles = np.concatenate([_box(origin=(10 * i, 0, 0)) for i in range(count)])
    obj, paths = _asset(tmp_path, "standing", triangles)
    raised = {**obj, "objectId": "raised", "matrix": _placement(origin=(0, 0, 9)).ravel().tolist()}
    a, b = review.inspect_plate([obj, raised], paths, _HINTS)["objects"]
    assert (a["componentCount"], b["componentCount"]) == (count, count)
    assert (a["aboveFirstLayerCount"], b["aboveFirstLayerCount"]) == (0, count)
    assert (len(a["components"]), len(b["components"])) == (count, MAX_COMPONENT_DETAILS - count)
    assert [c["id"] for c in b["components"]] == [f"c:{i}" for i in range(MAX_COMPONENT_DETAILS - count)]


def test_revision_tampering_and_forged_binary_count_are_not_parsed(tmp_path, monkeypatch):
    obj, paths = _asset(tmp_path, "tampered", _box())
    path = paths[obj["meshAssetId"]]
    original = path.read_bytes()
    monkeypatch.setattr(review, "mesh_asset", _must_not_run)
    path.write_bytes(original[:-1] + b"\x01")
    with pytest.raises(GeometryError, match="revision"):
        _read_one(obj, paths)
    forged = STL_HEADER + struct.pack("<I", 1) + original[_STL_PREFIX:]
    path.write_bytes(forged)
    with pytest.raises(GeometryError, match="binary STL size or triangle count"):
        _read_one({**obj, "geometryRevision": digest(forged)}, paths)


def test_object_cap_precedes_file_access(monkeypatch):
    monkeypatch.setattr(review, "read_data", _must_not_run)
    with pytest.raises(GeometryError, match="placed objects"):
        review.inspect_plate([{}] * (MAX_OBJECTS + 1), {}, _HINTS)


@pytest.mark.parametrize("repeated_instance", [False, True])
def test_actual_file_size_enforces_triangle_cap_before_parsing(tmp_path, monkeypatch, repeated_instance):
    faces = (MAX_TRIANGLES // 2 if repeated_instance else MAX_TRIANGLES) + 1
    record = stl_bytes(Mesh.triangles(_box()[:1]))[_STL_PREFIX:]
    # For the single over-budget file, advertise one face to prove the header is not the size gate.
    data = STL_HEADER + struct.pack("<I", faces if repeated_instance else 1) + record * faces
    obj, paths = _asset_bytes(tmp_path, "over-budget", data)
    objects = [obj, {**obj, "objectId": "instance-two"}] if repeated_instance else [obj]
    monkeypatch.setattr(review, "mesh_asset", _must_not_run)
    with pytest.raises(GeometryError, match="byte limit"):
        review.inspect_plate(objects, paths, _HINTS)


def test_actual_parsed_face_count_is_guarded_for_the_whole_plate(tmp_path, monkeypatch):
    obj, paths = _asset(tmp_path, "normal", _box())
    original = review.mesh_asset

    def offset_count(obj, paths):
        if obj["objectId"] == "broken-count":
            return SimpleNamespace(faces=range(MAX_TRIANGLES))
        return original(obj, paths)

    monkeypatch.setattr(review, "mesh_asset", offset_count)
    monkeypatch.setattr(review, "edge_data", _must_not_run)
    objects = [obj, {**obj, "objectId": "broken-count"}]
    with pytest.raises(GeometryError, match="placed triangles"):
        review.inspect_plate(objects, paths, _HINTS)
