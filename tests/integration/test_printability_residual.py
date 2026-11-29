"""Localized residual advice on the existing placed-XY printability sample."""

import os
from collections import Counter
from contextlib import nullcontext
from time import monotonic
from types import SimpleNamespace

import manifold3d
import numpy as np
import pytest

from services.api.adapters.slicers import bambu
from services.api.core import ApiError
from services.api.domain import printability
from services.workers.geometry import _printability as review
from services.workers.mesh_review_limits import LOCAL_SECTION_MAX_CHECKS, MAX_COMPONENT_DETAILS
from test_printability_jobs import _execute, _import, _inventory, _post, studio as studio
from test_printability_mesh import _asset, _box, _must_not_run, _placement, _read_one, _sampled
from test_studio import request

_HINTS = {"outerWallWidthMm": 0.42, "firstLayerHeightMm": 0.2, "supportsEnabled": False}


def _prism(*contours, height=8):
    return manifold3d.CrossSection([np.asarray(points, dtype=np.float64) for points in contours]).extrude(height)


def _triangles(solid):
    mesh = solid.to_mesh64()
    return mesh.vert_properties[mesh.tri_verts]


def _rib(width, *, height=8):
    lo, hi = 2 - width / 2, 2 + width / 2
    return _prism([(0, 0), (5, 0), (5, lo), (8, lo), (8, hi), (5, hi), (5, 4), (0, 4)], height=height)


def _observed(revision, *, sample=1, z=1, low=(5.23714, 1.85), high=(8, 2.15), area=0.82229):
    return {"state": "observed", "geometryRevision": revision, "sample": sample, "zMm": pytest.approx(z, rel=0, abs=1e-10),
            "boundsMm": {"min": pytest.approx(low, abs=1e-4), "max": pytest.approx(high, abs=1e-4)},
            "areaMm2": pytest.approx(area, abs=1e-4)}


def _unconfirmed(revision):
    return {"state": "unconfirmed", "geometryRevision": revision}


def _unavailable(revision, reason):
    return {"state": "unavailable", "geometryRevision": revision, "reason": reason}


def test_equal_bounds_ribs_differ_only_in_localized_residual(tmp_path):
    a, a_paths = _asset(tmp_path, "thin-rib", _triangles(_rib(0.30)))
    b, b_paths = _asset(tmp_path, "wide-rib", _triangles(_rib(0.60)))
    thin, wide = _read_one(a, a_paths, _HINTS), _read_one(b, b_paths, _HINTS)
    for source, item in ((a, thin), (b, wide)):
        assert item["componentCount"] == 1
        assert item["components"] == [{"id": "c:0", "triangles": 28,
                                       "boundsMm": {"min": [0, 0, 0], "max": [8, 4, 8]}}]
        assert item["sectionReview"] == _sampled(0)
        crossing = item["surfaceCrossing"]
        assert crossing["state"] == "unconfirmed" and crossing["geometryRevision"] == source["geometryRevision"]
        assert "faceIndices" not in crossing
    assert thin["sectionResidual"] == _observed(a["geometryRevision"])
    assert wide["sectionResidual"] == _unconfirmed(b["geometryRevision"])


@pytest.mark.parametrize("shape", ["rectangle", "frame", "acute-tip", "two-small-ribs"])
def test_no_localized_residual_for_wide_or_subthreshold_regions(tmp_path, shape):
    if shape == "rectangle":
        triangles = _box((8, 4, 8))
    elif shape == "frame":
        # The clockwise inner loop cuts a hole, leaving a 2 mm wall on each side.
        triangles = _triangles(_prism([(0, 0), (8, 0), (8, 6), (0, 6)], [(2, 2), (2, 4), (6, 4), (6, 2)]))
    elif shape == "acute-tip":
        # The 8 mm tip leaves ~0.0515 mm², below the 0.418² mm² floor.
        triangles = _triangles(_prism([(0, 0), (8, 2), (0, 4)]))
    else:
        # Each rib leaves ~0.1083 mm². Their sum exceeds the floor but neither connected region does.
        triangles = _triangles(_prism([(0, 0), (5, 0), (5, .85), (5.62, .85), (5.62, 1.15), (5, 1.15),
                                       (5, 2.85), (5.62, 2.85), (5.62, 3.15), (5, 3.15), (5, 4), (0, 4)]))
    obj, paths = _asset(tmp_path, shape, triangles)
    item = _read_one(obj, paths, _HINTS)
    assert item["componentCount"] == 1
    assert item["sectionReview"] == _sampled(0)
    assert item["sectionResidual"] == _unconfirmed(obj["geometryRevision"])


def test_sharper_wedge_can_leave_a_qualifying_residual_without_a_rib(tmp_path):
    # Stretch the same triangular outline to X=30. A qualifying residual can be a sharp tip;
    # it isn't confirmation of a rib, and no whole island disappears in this case.
    triangles = _triangles(_prism([(0, 0), (30, 2), (0, 4)]))
    obj, paths = _asset(tmp_path, "sharp-wedge", triangles)
    item = _read_one(obj, paths, _HINTS)
    assert item["sectionReview"] == _sampled(0)
    assert item["sectionResidual"] == _observed(
        obj["geometryRevision"], low=(27.22458, 1.81497), high=(30, 2.18447), area=0.50170
    )


def test_whole_thin_strip_has_no_surviving_island_for_region_check(tmp_path):
    obj, paths = _asset(tmp_path, "whole-strip", _box((0.30, 4, 8)))
    item = _read_one(obj, paths, _HINTS)
    assert item["sectionReview"] == _sampled(7)
    assert item["sectionResidual"] == _unavailable(obj["geometryRevision"], "no-surviving-island")


def test_first_qualifying_section_uses_same_seven_planes_and_placed_coordinates(tmp_path, monkeypatch):
    # Below z=2.5 the rib is wide. The first residual is on plane 3, not any later plane.
    stepped = _rib(0.30) + _rib(0.60, height=2.5)
    base_z = 7.123456789
    placed = _placement(scale=(-1, 1, 1), origin=(40, -11, base_z))
    obj, paths = _asset(tmp_path, "placed-step", _triangles(stepped), placed)
    slice_at = manifold3d.Manifold.slice
    planes = []

    def record_slice(solid, z):
        planes.append(z)
        return slice_at(solid, z)

    monkeypatch.setattr(manifold3d.Manifold, "slice", record_slice)
    item = _read_one(obj, paths, _HINTS)
    assert len(planes) == 7 and np.diff(planes) == pytest.approx([1] * 6, rel=0, abs=1e-10)
    assert item["sectionReview"] == _sampled(0)
    assert item["sectionResidual"] == _observed(
        obj["geometryRevision"], sample=3, z=base_z + 3, low=(32, -9.15), high=(34.76286, -8.85)
    )


@pytest.mark.parametrize("gate", ["no-profile", "unsupported-width", "open", "winding", "multi-shell"])
def test_residual_requires_profile_width_and_a_closed_wound_single_shell(tmp_path, monkeypatch, gate):
    triangles = _box()
    hints = _HINTS
    reason = gate
    if gate == "no-profile":
        hints = None
    elif gate == "unsupported-width":
        hints = {**_HINTS, "outerWallWidthMm": None}
    else:
        reason = "unsupported-topology"
        if gate == "open":
            triangles = triangles[1:]
        elif gate == "winding":
            triangles[0] = triangles[0, ::-1]
        else:
            triangles = np.concatenate((triangles, _box(origin=(10, 0, 0))))
    obj, paths = _asset(tmp_path, gate, triangles)
    monkeypatch.setattr(manifold3d.Manifold, "slice", _must_not_run)
    item = _read_one(obj, paths, hints)
    assert item["sectionReview"] == {"state": "unavailable", "reason": reason}
    assert item["sectionResidual"] == _unavailable(obj["geometryRevision"], reason)


@pytest.mark.parametrize(("fault", "reason"), [("budget", "region-budget"), ("deadline", "deadline"),
                                                 ("native", "region-unavailable")])
def test_optional_residual_fault_keeps_whole_island_sweep(tmp_path, monkeypatch, fault, reason):
    width = 0.60 if fault == "budget" else 0.30
    obj, paths = _asset(tmp_path, fault, _triangles(_rib(width)))
    offset = manifold3d.CrossSection.offset
    deltas = []
    clock = review.monotonic()

    def intercept(section, delta, *args, **kwargs):
        nonlocal clock
        deltas.append(delta)
        if delta > 0:
            if fault == "native":
                raise RuntimeError("fixture-only native failure")
            if fault == "deadline":
                clock += review.LOCAL_SECTION_SOFT_SECONDS
        return offset(section, delta, *args, **kwargs)

    if fault == "budget":
        monkeypatch.setattr(review, "LOCAL_SECTION_MAX_CHECKS", 2)
    monkeypatch.setattr(review, "monotonic", lambda: clock)
    monkeypatch.setattr(manifold3d.CrossSection, "offset", intercept)
    item = _read_one(obj, paths, _HINTS)
    assert sum(delta < 0 for delta in deltas) == 7
    assert sum(delta > 0 for delta in deltas) == (2 if fault == "budget" else 1)
    assert item["sectionReview"] == _sampled(0)
    assert item["sectionResidual"] == _unavailable(obj["geometryRevision"], reason)
    assert item["surfaceCrossing"]["state"] == "unconfirmed"


def test_dense_closed_placements_keep_inventory_under_the_real_supervisor(tmp_path):
    # No engine lookup: this isolates the worker budget with the supported width
    # hints. The API cases below separately prove where those hints come from.
    angle = np.arange(130) * (2 * np.pi / 130)
    outline = np.column_stack((15 + 15 * np.cos(angle), 15 + 15 * np.sin(angle)))
    triangles = _triangles(manifold3d.CrossSection([outline]).extrude(8, n_divisions=12))
    obj, paths = _asset(tmp_path, "dense-prism", triangles)
    count = review.MAX_OBJECTS
    placed_triangles = len(triangles) * count
    assert review.MAX_TRIANGLES * .95 <= placed_triangles <= review.MAX_TRIANGLES
    objects = [
        {"objectId": f"prism-{i}", "meshAssetId": obj["meshAssetId"], "geometryRevision": obj["geometryRevision"],
         "matrix": _placement(origin=(i % 4 * 36, i // 4 * 36, 0)).ravel().tolist()}
        for i in range(count)
    ]
    work = tmp_path / "supervised-review"
    work.mkdir()
    start = monotonic()
    report, out = printability.compute(
        {"kind": "printability", "objects": objects, "assets": {k: str(v) for k, v in paths.items()},
         "hints": _HINTS, "crossingDeadline": start + 12},
        work, lambda: None, timeout=15, max_memory=512 * 1024**2,
    )
    elapsed = monotonic() - start
    assert list(out.iterdir()) == [out / "result.json"]
    assert [item["objectId"] for item in report["objects"]] == [o["objectId"] for o in objects]
    for item in report["objects"]:
        comp, = item["components"]
        assert comp["triangles"] == len(triangles) and item["sectionReview"] == _sampled(0)
        assert item["surfaceCrossing"]["state"] in ("incomplete", "unconfirmed")
        residual = item["sectionResidual"]
        assert residual == _unconfirmed(obj["geometryRevision"]) or residual in (
            _unavailable(obj["geometryRevision"], "deadline"), _unavailable(obj["geometryRevision"], "region-budget"),
        )
    counts = Counter(i["sectionResidual"].get("reason", "unconfirmed") for i in report["objects"])
    print(f"LOCAL_SECTION_LOAD objects={count} triangles={placed_triangles} worker_s={elapsed:.3f} outcomes={dict(counts)}")


@pytest.fixture
def parent_review(tmp_path, monkeypatch):
    def run(objects, paths, mutate, hints=None):
        # Exercise the publication validator with real fixture mesh sizes and no service or slicer.
        scene = {"objects": objects, "plates": [{"id": "1", "objectIds": [o["objectId"] for o in objects]}]}
        assets = SimpleNamespace(path=lambda _, key: paths[key],
                                 get=lambda _, key, _conn: {"size": paths[key].stat().st_size, "sha256": key[5:]})
        source = SimpleNamespace(_snapshot=lambda *_: scene, assets=assets, db=SimpleNamespace(read=nullcontext))
        payload = {"binding": {"projectId": "fixture", "revision": 1, "plate": "1"}, "hints": hints}

        def compute(data, *_args, **_limits):
            report = review.inspect_plate(data["objects"], paths, data["hints"])
            mutate(report["objects"])
            return report, tmp_path

        monkeypatch.setattr(printability, "compute", compute)
        return printability.run(source, "fixture", payload, tmp_path, lambda: None)["objects"]

    return run


@pytest.mark.parametrize("case", ["missing-components", "non-list-components", "missing-detail-row", "bad-count",
                                  "missing-raised-count", "bad-id", "bad-triangles", "bad-bounds"])
def test_parent_rejects_malformed_component_inventory(tmp_path, parent_review, case):
    obj, paths = _asset(tmp_path, "inventory", _box())

    def mutate(items):
        item, = items
        row, = item["components"]
        if case == "missing-components":
            del item["components"]
        elif case == "non-list-components":
            item["components"] = row
        elif case == "missing-detail-row":
            item["components"].clear()
        elif case == "bad-count":
            item["componentCount"] = 13  # The actual asset has 12 faces.
        elif case == "missing-raised-count":
            del item["aboveFirstLayerCount"]
        elif case == "bad-id":
            row["id"] = None
        elif case == "bad-triangles":
            row["triangles"] = 11  # The only component must account for all faces.
        else:
            row["boundsMm"]["max"] = [5, 4]

    with pytest.raises(ApiError) as exc:
        parent_review([obj], paths, mutate)
    assert (exc.value.code, exc.value.status) == ("INVALID_OUTPUT", 422)


@pytest.mark.parametrize("over_budget", [False, True])
def test_parent_enforces_plate_component_row_budget_without_truncating_counts(tmp_path, parent_review, over_budget):
    count = MAX_COMPONENT_DETAILS + 1
    obj, paths = _asset(tmp_path, "inventory-cap", np.concatenate([_box(origin=(10 * i, 0, 0)) for i in range(count)]))
    raised = {**obj, "objectId": "raised", "matrix": _placement(origin=(0, 0, 9)).ravel().tolist()}

    def mutate(items):
        if over_budget:
            items[1]["components"].append(_read_one(raised, paths, _HINTS)["components"][0])

    if over_budget:
        with pytest.raises(ApiError) as exc:
            parent_review([obj, raised], paths, mutate, _HINTS)
        assert (exc.value.code, exc.value.status) == ("INVALID_OUTPUT", 422)
    else:
        a, b = parent_review([obj, raised], paths, mutate, _HINTS)
        assert (a["componentCount"], b["componentCount"]) == (count, count)
        assert (a["aboveFirstLayerCount"], b["aboveFirstLayerCount"]) == (0, count)
        assert (len(a["components"]), b["components"]) == (MAX_COMPONENT_DETAILS, [])


@pytest.mark.parametrize("case", ["at-limit", "over-limit", "truncated", "legacy-observed"])
def test_parent_requires_unconfirmed_residual_to_fit_its_plate_share(tmp_path, parent_review, case):
    obj, paths = _asset(tmp_path, "residual-cap", _triangles(_rib(0.30)))
    objects = [obj, {**obj, "objectId": "another-placement"}]
    revision = obj["geometryRevision"]
    limit = LOCAL_SECTION_MAX_CHECKS // len(objects)

    def mutate(items):
        item = items[0]
        # One island disappeared and does not spend the localized budget.
        item["sectionReview"] = _sampled(narrow=1, examined=limit + (1 if case == "at-limit" else 2))
        if case != "legacy-observed":
            item["sectionResidual"] = (_unavailable(revision, "region-budget") if case == "truncated"
                                       else _unconfirmed(revision))

    if case == "over-limit":
        with pytest.raises(ApiError) as exc:
            parent_review(objects, paths, mutate, _HINTS)
        assert (exc.value.code, exc.value.status) == ("INVALID_OUTPUT", 422)
    else:
        item = parent_review(objects, paths, mutate, _HINTS)[0]
        assert item["components"][0]["triangles"] == 28
        # The inventory survives even when the old scene has no bounds to verify the witness.
        assert "bounds" not in obj
        expected = {"at-limit": _unconfirmed(revision), "truncated": _unavailable(revision, "region-budget"),
                    "legacy-observed": _unavailable(revision, "bounds-unavailable")}
        assert item["sectionResidual"] == expected[case]


def _import_rib(tmp_path, app, client):
    # Place the synthetic STL well inside the verified profile's envelope.
    obj, paths = _asset(tmp_path, "http-rib", _triangles(_rib(0.30)) + (124, 126, 0))
    project_id = _import(app, client, paths[obj["meshAssetId"]].read_bytes())["projectId"]
    return request(client, "GET", "/projects/" + project_id)


def test_residual_revision_mismatch_is_not_published(studio, tmp_path, monkeypatch):
    app, client = studio
    project = _import_rib(tmp_path, app, client)
    source, = project["scene"]["objects"]
    inventory = _inventory(app)
    compute = printability.compute

    def forged(*args, **limits):
        result, out = compute(*args, **limits)
        item, = result["objects"]
        assert item["sectionResidual"] == _unavailable(source["geometryRevision"], "no-profile")
        item["sectionResidual"]["geometryRevision"] = "0" * 64
        return result, out

    monkeypatch.setattr(printability, "compute", forged)
    job = _execute(app, client, _post(client, project))
    assert job["state"] == "failed" and job["result"] is None and job["error"]["code"] == "INVALID_OUTPUT", job
    assert _inventory(app) == inventory


@pytest.mark.skipif(os.environ.get("VOCS_RUN_NATIVE_SLICER") != "1", reason="opt in to read the verified installed presets")
@pytest.mark.parametrize("case", ["valid", "outside-placed-bounds", "wrong-sample-z", "impossible-area", "legacy-missing-bounds"])
def test_pinned_profile_residual_through_supervisor(studio, tmp_path, monkeypatch, case):
    app, client = studio
    monkeypatch.setattr(bambu, "invoke", _must_not_run)
    stock = [p for p in request(client, "GET", "/profiles") if p["engine"] == "bambu" and p["material"] == "PLA"]
    assert len(stock) == 1, "Expected the verified Bambu PLA preset to be installed"
    profile = {key: stock[0][key] for key in ("id", "engine", "profileHash")}
    project = _import_rib(tmp_path, app, client)
    source, = project["scene"]["objects"]
    expected = _observed(source["geometryRevision"], low=(129.23714, 127.85), high=(132, 128.15))
    inventory = _inventory(app)
    if case == "legacy-missing-bounds":
        snapshot = app.state.studio._snapshot

        def legacy(*args):
            scene = snapshot(*args)
            scene["objects"][0].pop("bounds")
            return scene

        monkeypatch.setattr(app.state.studio, "_snapshot", legacy)
    elif case != "valid":
        compute = printability.compute

        def forged(*args, **limits):
            result, out = compute(*args, **limits)
            residual = result["objects"][0]["sectionResidual"]
            assert residual == expected
            if case == "outside-placed-bounds":
                residual["boundsMm"]["max"][0] = 133
            elif case == "wrong-sample-z":
                residual["zMm"] = 1.125
            else:
                residual["areaMm2"] = 14.0
            return result, out

        monkeypatch.setattr(printability, "compute", forged)
    job = _execute(app, client, _post(client, project, profile=profile))
    if case not in ("valid", "legacy-missing-bounds"):
        assert job["state"] == "failed" and job["result"] is None and job["error"]["code"] == "INVALID_OUTPUT", job
    else:
        assert job["state"] == "completed", job
        report = job["result"]
        assert report["binding"]["profile"] == profile and report["profileNote"] is None
        assert report["hints"] == _HINTS
        item, = report["objects"]
        assert item["objectId"] == source["objectId"]
        assert item["sectionReview"] == _sampled(0)
        assert item["sectionResidual"] == (expected if case == "valid"
                                           else _unavailable(source["geometryRevision"], "bounds-unavailable"))
        assert item["surfaceCrossing"]["state"] == "unconfirmed"
    assert _inventory(app) == inventory
    assert request(client, "GET", "/projects/" + project["id"]) == project
