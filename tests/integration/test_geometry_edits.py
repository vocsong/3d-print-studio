"""E04–E08/T05: immutable inputs, deterministic geometry, revision-bound paint."""

import copy

import cadquery as cq
import numpy as np
import pytest
import trimesh

from services.workers.geometry import GeometryError, edit_scene, import_model, operations, validate_slice_scene, write_3mf, write_step
from services.workers.geometry._core import mesh_asset


def empty():
    return {"schemaVersion": 1, "objects": [], "plates": [{"id": "1", "objectIds": []}], "filaments": []}


def select(obj, kind="object", ids=()):
    return {"objectId": obj["objectId"], "geometryRevision": obj["geometryRevision"], "kind": kind, "elementIds": list(ids)}


class Harness:
    def __init__(self, work):
        self.work, self.assets, self.turn = work, {}, 0

    def record(self, scene, out):
        self.assets.update({k: out / v for k, v in scene.get("_files", {}).items()})
        return scene

    def edit(self, scene, op, p=None, selected=(), command=None):
        self.turn += 1
        out = self.work / str(self.turn)
        result = edit_scene(scene, {"commandId": command or f"fixture-{self.turn}", "projectId": "fixture", "expectedRevision": 1, "source": "user",
                                    "operation": op, "selections": list(selected), "parameters": p or {}}, self.assets, out)
        return self.record(result, out)

    def import_file(self, path, units="mm"):
        self.turn += 1
        out = self.work / str(self.turn)
        return self.record(import_model(path, path.name, out, units), out)

    def box(self, scene=None, origin=None):
        p = {"shape": "box", "dimensions": {"width": 10, "depth": 20, "height": 30}, **({"origin": origin} if origin else {})}
        return self.edit(empty() if scene is None else scene, "createPrimitive", p)


def test_catalogue_placement_validation_arrange_and_measure(tmp_path):
    entries = operations()
    by_id = {e["operation"]: e for e in entries}
    assert len(by_id) == len(entries) >= 30
    assert by_id["move"]["parameterSchema"]["required"] == ["offset"]
    assert by_id["paintFaces"]["selectionKinds"] == ["face_set"]
    assert by_id["planeCut"]["topologyEffect"] == "changes"
    entries[0]["parameterSchema"]["required"].clear()
    assert operations()[0]["parameterSchema"]["required"] == ["offset"]
    h = Harness(tmp_path)
    s = h.box()
    a = s["objects"][0]
    pick = [select(a)]
    moved = h.edit(s, "move", {"offset": [2, 3, 4]}, pick)
    assert moved["objects"][0]["bounds"] == [[2, 3, 4], [12, 23, 34]]
    assert moved["objects"][0]["geometryRevision"] == a["geometryRevision"]
    assert moved["_files"] == {}
    assert moved["changes"][0]["change"] == "updated"
    rotated = h.edit(moved, "rotate", {"degrees": [0, 0, 90]}, pick)
    assert rotated["objects"][0]["dimensions"] == pytest.approx([20, 10, 30])
    mirrored = h.edit(rotated, "mirror", {"axis": "x"}, pick)
    assert np.linalg.det(np.array(mirrored["objects"][0]["matrix"]).reshape(4, 4)[:3, :3]) < 0
    scaled = h.edit(mirrored, "scale", {"factors": [1, 1, 2]}, pick)
    assert scaled["objects"][0]["dimensions"] == pytest.approx([20, 10, 60])
    placed = h.edit(scaled, "dropToBed", selected=pick)
    assert placed["objects"][0]["bounds"][0][2] == pytest.approx(0)
    duplicated = h.edit(placed, "duplicate", {"offset": [25, 25, 0]}, pick)
    assert len(duplicated["plates"][0]["objectIds"]) == 2
    assert duplicated["objects"][1]["parentObjectId"] == a["objectId"]
    both = [select(o) for o in duplicated["objects"]]
    plan = {"bedSize": [30, 40], "margin": 2, "spacing": 2}
    arranged = h.edit(duplicated, "arrange", plan, both)
    m = h.edit(arranged, "measure", {"bedSize": [30, 40, 100], "points": [[0, 0, 0], [3, 4, 12]]}, both)
    assert all(o["fitsBed"] for o in m["measurements"]["objects"])
    assert m["measurements"]["distanceMm"] == 13
    assert m["changes"] == []
    assert s["objects"][0]["bounds"] == [[0, 0, 0], [10, 20, 30]]
    with pytest.raises(GeometryError):
        h.edit(s, "scale", {"factors": [1, 0, 1]}, pick)
    with pytest.raises(GeometryError):
        h.edit(s, "setTransform", {"matrix": [0] * 16}, pick)
    with pytest.raises(GeometryError):
        h.edit(s, "move", {"offset": [1_000_000, 0, 0]}, pick)
    with pytest.raises(GeometryError):
        h.edit(s, "move", {"offset": [float("nan"), 0, 0]}, pick)
    with pytest.raises(GeometryError):
        h.edit(s, "move", {"offset": [0, 0, 1], "code": "noop"}, pick)


def test_face_area_uses_placed_triangles_and_does_not_edit(tmp_path):
    h = Harness(tmp_path)
    scene = h.box()
    obj, = scene['objects']
    mesh = mesh_asset(obj, h.assets)
    top = [f'f:{index}' for index, tri in enumerate(mesh.vertices[mesh.faces]) if np.allclose(tri[:, 2], 30)]
    assert len(top) == 2
    picks = [select(obj, 'face_set', top)]
    base = h.edit(scene, 'measure', selected=picks)
    assert base['measurements']['objects'][0]['selectedAreaMm2'] == pytest.approx(200)

    scaled = h.edit(scene, 'scale', {'factors': [2, 3, 1]}, [select(obj)])
    mirrored = h.edit(scaled, 'mirror', {'axis': 'x'}, [select(obj)])
    assert mirrored['objects'][0]['geometryRevision'] == obj['geometryRevision']
    before = copy.deepcopy(mirrored)
    measured = h.edit(mirrored, 'measure', selected=picks)
    assert measured['measurements']['objects'][0]['selectedAreaMm2'] == pytest.approx(1_200)
    assert not measured['changes'] and not measured['_files'] and mirrored == before


@pytest.mark.parametrize("kind,volume", [("union", 9000), ("difference", 3000), ("intersection", 3000)])
def test_manifold_boolean_and_replay_determinism(tmp_path, kind, volume):
    h = Harness(tmp_path)
    left = h.box()
    scene = h.box(left, [5, 0, 0])
    before = copy.deepcopy(scene)
    picks = [select(o) for o in scene["objects"]]
    result = h.edit(scene, "boolean", {"type": kind}, picks, command="repeatable")
    same = h.edit(scene, "boolean", {"type": kind}, picks, command="repeatable")
    assert scene == before
    assert result == same
    obj, = result["objects"]
    assert obj["kind"] == "mesh"
    assert obj["geometryReport"]["volumeMm3"] == pytest.approx(volume)
    assert obj["geometryReport"]["watertight"]
    assert sorted(o["change"] for o in result["changes"]) == ["deleted", "updated"]
    assert obj["geometryRevision"] != scene["objects"][0]["geometryRevision"]


def test_topology_invalidates_face_selection_paint_and_blocks_geometry_only_slice(tmp_path):
    h = Harness(tmp_path)
    scene = h.box()
    scene = h.edit(scene, "upsertFilament", {"filamentId": "blue", "material": "PLA", "color": "#2233EE"})
    start = scene["objects"][0]
    face = select(start, "face_set", ["f:0", "f:1"])
    painted = h.edit(scene, "paintFaces", {"layer": "filament", "filamentId": "blue"}, [face])
    painted = h.edit(painted, "paintFaces", {"layer": "support", "value": "enforce"}, [face])
    active = painted["objects"][0]
    assert active["previewAssetId"] != start["previewAssetId"]
    assert active["meshAssetId"] == start["meshAssetId"]
    assert active["annotations"]["geometryRevision"] == start["geometryRevision"]
    with pytest.raises(GeometryError, match="face assignments or paint"):
        validate_slice_scene(painted, "1")
    shifted = h.edit(painted, "move", {"offset": [2, 3, 5]}, [select(active)])
    obj = shifted["objects"][0]
    assert obj["annotations"] == active["annotations"]
    out = h.edit(shifted, "planeCut", {"point": [0, 0, 17], "normal": [0, 0, 2]}, [select(obj)])
    assert [a["dimensions"][2] for a in out["objects"]] == pytest.approx([18, 12])
    for derived in out["objects"]:
        assert "annotations" not in derived
        assert derived["unresolvedAnnotations"][0]["counts"] == {"faceFilaments": 2, "support": 2}
        assert derived["geometryReport"]["watertight"]
        assert derived["geometryRevision"] != start["geometryRevision"]
    assert f"{start['objectId']}:faceFilaments" in out["invalidated"]
    assert {c["change"] for c in out["changes"]} == {"created", "updated"}
    with pytest.raises(GeometryError, match="stale") as exc:
        h.edit(out, "paintFaces", {"layer": "seam", "value": "block"}, [face])
    assert exc.value.code == "STALE_GEOMETRY_SELECTION"
    with pytest.raises(GeometryError, match="out of range"):
        h.edit(out, "paintFaces", {"layer": "seam", "value": "block"}, [select(out["objects"][0], "face_set", ["f:99999"])])
    with pytest.raises(GeometryError, match="invalidated"):
        validate_slice_scene(out, "1")
    path = tmp_path / "review.3mf"
    write_3mf(out, h.assets, path)
    restored = h.import_file(path)
    assert all(o["unresolvedAnnotations"][0]["counts"]["support"] == 2 for o in restored["objects"])
    reviewed = h.edit(out, "discardUnresolvedAnnotations", selected=[select(o) for o in out["objects"]])
    validate_slice_scene(reviewed, "1")
    assert all("unresolvedAnnotations" not in o for o in reviewed["objects"])
    assert painted["objects"][0]["annotations"]["faceFilaments"] == {"f:0": "blue", "f:1": "blue"}


@pytest.mark.parametrize("name", ["box", "enclosure", "tray", "bracket", "spacer", "mountingPlate", "label"])
def test_each_template_generates_editable_positive_volume(tmp_path, name):
    h = Harness(tmp_path)
    result = h.edit(empty(), "createTemplate", {"template": name})
    obj, = result["objects"]
    assert obj["kind"] == "parametric"
    assert obj["featureGraph"]["schemaVersion"] == 1
    assert obj["geometryReport"]["volumeMm3"] > 0
    val = obj["featureGraph"]["parameters"]["height"] + 1
    result = h.edit(result, "setParameters", {"parameters": {"height": val}}, [select(obj)])
    assert result["objects"][0]["geometryRevision"] != obj["geometryRevision"]
    assert result["objects"][0]["featureGraph"]["parameters"]["height"] == val
    assert result["objects"][0]["dimensions"][2] == val


def test_cad_features_rebuild_from_named_dimensions(tmp_path):
    h = Harness(tmp_path)
    scene = h.edit(empty(), "extrude", {"sketch": "rectangle", "dimensions": {"width": 12, "depth": 20, "height": 5}})
    graph = h.edit(scene, "edgeTreatment", {"type": "chamfer", "size": 1}, [select(scene["objects"][0])])
    assert graph["objects"][0]["geometryReport"]["volumeMm3"] == pytest.approx(1190)
    holes = {"start": [3, 3, -1], "axis": [0, 0, 1], "diameter": 2, "depth": 20, "count": 2, "offset": [6, 0, 0]}
    out = h.edit(graph, "patternHoles", holes, [select(graph["objects"][0])])
    assert out["objects"][0]["geometryReport"]["volumeMm3"] == pytest.approx(1190 - 10 * np.pi, abs=0.1)
    resized = h.edit(out, "setParameters", {"parameters": {"width": 16}}, [select(out["objects"][0])])
    assert resized["objects"][0]["dimensions"] == [16, 20, 5]
    assert resized["objects"][0]["featureGraph"]["features"][1]["operation"] == "patternHoles"
    with pytest.raises(GeometryError):
        h.edit(resized, "setParameters", {"parameters": {"width": 1}}, [select(resized["objects"][0])])


def test_exact_step_drilling_preserves_native_shape_asset(tmp_path):
    h = Harness(tmp_path)
    src = tmp_path / "bare.step"
    cq.Workplane("XY").box(10, 20, 30).val().exportStep(str(src))
    scene = h.import_file(src)
    original = scene["objects"][0]
    result = h.edit(scene, "addHole", {"start": [0, 0, -16], "axis": [0, 0, 1], "diameter": 3, "depth": 32}, [select(original)])
    o, = result["objects"]
    assert o["kind"] == "imported_solid"
    assert o["solidAssetId"] != original["solidAssetId"]
    assert o["geometryReport"]["volumeMm3"] == pytest.approx(6000 - 30 * np.pi * 1.5**2, abs=0.5)
    assert o["dimensions"] == [10, 20, 30]


def test_step_export_uses_native_geometry_and_preserves_similarity_placement(tmp_path):
    h = Harness(tmp_path)
    scene = h.edit(empty(), "createTemplate", {"template": "spacer"})
    obj, = scene["objects"]
    moved = h.edit(scene, "move", {"offset": [10, 30, 2]}, [select(obj)])
    mirrored = h.edit(moved, "mirror", {"axis": "x", "pivot": [0, 0, 0]}, [select(obj)])
    placed = h.edit(mirrored, "scale", {"factors": [2, 2, 2], "pivot": [0, 0, 0]}, [select(obj)])
    path = tmp_path / "placed.step"
    write_step(placed, obj["objectId"], h.assets, path)
    raw = path.read_bytes()
    assert b"CYLINDRICAL_SURFACE" in raw
    original = placed["objects"][0]
    write_step(placed, original, h.assets, path)
    assert path.read_bytes() == raw
    restored = h.import_file(path)
    out, = restored["objects"]
    assert out["kind"] == "imported_solid"
    np.testing.assert_allclose(out["bounds"], original["bounds"], atol=0.03)
    assert out["dimensions"] == pytest.approx(original["dimensions"], abs=0.03)
    exported_native = tmp_path / "native.step"
    write_step(restored, out, h.assets, exported_native)
    assert b"CYLINDRICAL_SURFACE" in exported_native.read_bytes()
    scaled = h.edit(placed, "scale", {"factors": [1, 2, 1]}, [select(original)])
    with pytest.raises(GeometryError, match="uniformly scaled"):
        write_step(scaled, obj["objectId"], h.assets, path)
    mesh_only = h.edit(scene, "planeCut", {"point": [0, 0, 3], "normal": [0, 0, 1], "keep": "positive"}, [select(obj)])
    with pytest.raises(GeometryError, match="STEP export requires an imported solid or authored parametric"):
        write_step(mesh_only, obj["objectId"], h.assets, path)
    assert path.read_bytes() == raw


def test_text_relief_base_and_rectangular_cut(tmp_path):
    h = Harness(tmp_path)
    scene = h.box()
    base = h.edit(scene, "addBase", {"thickness": 2, "margin": 1}, [select(scene["objects"][0])])
    obj, = base["objects"]
    assert obj["dimensions"] == pytest.approx([12, 22, 31.95])
    raised = h.edit(base, "addText", {"text": "A2", "pixelSize": 0.4, "depth": 1, "origin": [2, 2, 29.75]}, [select(obj)])
    assert raised["objects"][0]["bounds"][1][2] == pytest.approx(30.75)
    recess = h.edit(raised, "addRelief", {"rows": ["101", "111"], "mode": "recess", "pixelSize": 0.5, "depth": 1, "origin": [2, 12, 29.5]},
                    [select(raised["objects"][0])])
    rect = h.edit(recess, "cutout", {"origin": [6, 15, -3], "dimensions": {"width": 2, "depth": 2, "height": 35}}, [select(recess["objects"][0])])
    assert rect["objects"][0]["geometryReport"]["volumeMm3"] < recess["objects"][0]["geometryReport"]["volumeMm3"]
    assert rect["objects"][0]["geometryReport"]["watertight"]
    with pytest.raises(GeometryError, match="intersect"):
        h.edit(rect, "addHole", {"start": [999, 999, -1], "axis": [0, 0, 1], "depth": 32, "diameter": 2}, [select(rect["objects"][0])])


def repair_change(result, operation):
    change, = [d for d in result["diagnostics"] if d["code"] == "GEOMETRY_CHANGE"]
    assert change["operation"] == operation
    assert change["objectId"] == result["objects"][0]["objectId"]
    return change


def test_component_operations_and_limited_repair(tmp_path):
    h = Harness(tmp_path)
    box = trimesh.creation.box()
    second = box.copy()
    second.apply_translation([4, 0, 0])
    pair = tmp_path / "pair.stl"
    pair.write_bytes(trimesh.util.concatenate((box, second)).export(file_type="stl"))
    imported = h.import_file(pair)
    obj, = imported["objects"]
    assert obj["geometryReport"]["components"] == 2
    split = h.edit(imported, "splitComponents", selected=[select(obj)])
    assert len(split["objects"]) == 2
    assert all(o["geometryReport"]["components"] == 1 for o in split["objects"])
    left = h.edit(imported, "removeComponents", {"componentIds": ["c:1"]}, [select(obj)])
    assert left["objects"][0]["geometryReport"]["volumeMm3"] == pytest.approx(1)
    removal = repair_change(left, "removeComponents")
    assert (removal["faceDelta"], removal["addedFaces"], removal["removedFaces"]) == (-12, 0, 12)
    assert removal["before"]["dimensions"] == [5, 1, 1]
    assert removal["after"]["dimensions"] == [1, 1, 1]
    assert [removal[side]["components"] for side in ("before", "after")] == [2, 1]
    assert [removal[side]["placedVolumeMm3"] for side in ("before", "after")] == pytest.approx([2, 1])
    damaged = tmp_path / "damaged.stl"
    damaged.write_bytes(trimesh.Trimesh(vertices=box.vertices, faces=box.faces[:-1], process=False).export(file_type="stl"))
    open_scene = h.import_file(damaged)
    assert not open_scene["objects"][0]["geometryReport"]["watertight"]
    fixed = h.edit(open_scene, "repair", {"fillSmallHoles": True}, [select(open_scene["objects"][0])])
    assert fixed["objects"][0]["geometryReport"]["watertight"]
    assert next(d for d in fixed["diagnostics"] if d["code"] == "REPAIR_SUMMARY")["addedFaces"] == 1
    fill = repair_change(fixed, "repair")
    assert (fill["faceDelta"], fill["addedFaces"], fill["removedFaces"]) == (1, 1, 0)
    assert fill["before"]["placedVolumeMm3"] is None
    assert fill["after"]["placedVolumeMm3"] == pytest.approx(1)


@pytest.mark.parametrize("reversed_faces", [1, 12], ids=["mixed-winding", "inside-out"])
def test_repair_comparison_recovers_placed_volume_without_adding_faces(tmp_path, reversed_faces):
    h = Harness(tmp_path)
    box = trimesh.creation.box(extents=[2, 3, 4])
    faces = box.faces.copy()
    faces[:reversed_faces] = faces[:reversed_faces, ::-1]
    src = tmp_path / "winding.stl"
    src.write_bytes(trimesh.Trimesh(vertices=box.vertices, faces=faces, process=False).export(file_type="stl"))
    imported = h.import_file(src)
    # Reflection, nonuniform scale, shear and translation. The linear determinant is -24.
    m = [0, -3, 0, 100, -2, 0, 1, -80, 0, 0, 4, 10, 0, 0, 0, 1]
    placed = h.edit(imported, "setTransform", {"matrix": m}, [select(imported["objects"][0])])
    obj, = placed["objects"]
    painted = h.edit(placed, "paintFaces", {"layer": "support", "value": "enforce"}, [select(obj, "face_set", ["f:0"])])
    base = copy.deepcopy(painted)
    repaired = h.edit(painted, "repair", {"fixNormals": True}, [select(obj)])
    change = repair_change(repaired, "repair")
    assert change["before"]["watertight"]
    assert change["before"]["placedVolumeMm3"] is None
    assert change["after"]["volumeMm3"] == pytest.approx(24)
    assert change["after"]["placedVolumeMm3"] == pytest.approx(576)
    for side in ("before", "after"):
        assert change[side]["dimensions"] == [9, 8, 16]
        assert change[side]["triangles"] == 12
        assert change[side]["components"] == 1
    assert (change["faceDelta"], change["addedFaces"], change["removedFaces"]) == (0, 0, 0)
    fixed, = repaired["objects"]
    assert fixed["geometryRevision"] != obj["geometryRevision"]
    assert painted == base and painted["objects"][0]["annotations"]["support"] == {"f:0": "enforce"}
    assert "annotations" not in fixed
    assert fixed["unresolvedAnnotations"][0]["counts"] == {"support": 1}
    assert f"{obj['objectId']}:support" in repaired["invalidated"]


def test_repair_comparison_remesh_reports_only_net_triangles(tmp_path):
    h = Harness(tmp_path)
    box = trimesh.creation.box(extents=[20, 20, 20])
    a, b, c = box.faces[0]
    center = len(box.vertices)
    vertices = np.vstack([box.vertices, box.vertices[[a, b, c]].mean(axis=0)])
    faces = np.vstack([[[a, b, center], [b, c, center], [c, a, center]], box.faces[1:]])
    src = tmp_path / "coplanar-fan.stl"
    src.write_bytes(trimesh.Trimesh(vertices=vertices, faces=faces, process=False).export(file_type="stl"))
    imported = h.import_file(src)
    simplified = h.edit(imported, "remesh", {"tolerance": 0.01}, [select(imported["objects"][0])])
    change = repair_change(simplified, "remesh")
    before, after = change["before"], change["after"]
    assert (before["triangles"], after["triangles"], change["faceDelta"]) == (14, 12, -2)
    assert "addedFaces" not in change and "removedFaces" not in change
    for side in (before, after):
        assert side["dimensions"] == [20, 20, 20]
        assert side["components"] == 1 and side["watertight"]
        assert side["placedVolumeMm3"] == pytest.approx(8000)
    validate_slice_scene(simplified, "1")


def test_palette_keeps_logical_and_physical_separate(tmp_path):
    h = Harness(tmp_path)
    s = h.box()
    for f, typ, color in [("source", "PETG", "#AA1122"), ("red", "PLA", "#AA0022"), ("green", "PETG", "#16AA22")]:
        s = h.edit(s, "upsertFilament", {"filamentId": f, "material": typ, "color": color})
    obj, = s["objects"]
    s = h.edit(s, "assignFilament", {"filamentId": "source"}, [select(obj)])
    with pytest.raises(GeometryError, match="matching filament material"):
        h.edit(s, "reducePalette", {"filamentIds": ["red"]}, [select(obj)])
    matched = h.edit(s, "reducePalette", {"filamentIds": ["red", "green"]}, [select(obj)])
    assert matched["objects"][0]["filamentId"] == "green"
    reviewed = h.edit(s, "reducePalette", {"filamentIds": ["red", "green"], "allowMaterialChange": True}, [select(obj)])
    assert reviewed["objects"][0]["filamentId"] == "red"
    assert reviewed["paletteReview"]["materialChanges"] == [{"from": "source", "to": "red"}]
    assert reviewed["paletteReview"]["purgeEstimateG"] is None
    assert all("slot" not in f for f in reviewed["filaments"])
