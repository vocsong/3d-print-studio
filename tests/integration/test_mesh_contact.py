"""Synthetic local triangles for the exact boundary-only coplanar contact cue."""

from fractions import Fraction
from itertools import combinations, permutations, product

import numpy as np
import pytest

from services.workers.geometry import _contact as contact
from services.workers.geometry import _transverse as transverse
from services.workers.geometry._core import Mesh, components, parse_stl, stl_bytes
from services.workers.geometry._transverse import SurfacePairResult
from services.workers.mesh_review_limits import MAX_TRIANGLES

_A = ((0, 0, 0), (4, 0, 0), (0, 4, 0))
_POINT = ((4, 0, 0), (3, 2, 0), (5, 2, 0))
_SEGMENT = ((-1, 0, 0), (2, 0, 0), (1, -2, 0))
_SEAM = ((4, 0, 0), (4, 4, 0), (0, 4, 0))
_AREA = ((-1, 2, 0), (2, -1, 0), (3, 3, 0))  # No corner is inside the other triangle.
_TINY = np.nextafter(np.float32(0), np.float32(1))
_AXES = ((0, 1, 2), (1, 2, 0), (2, 0, 1))


def _indexed(corners):
    vertices = corners.reshape(-1, 3)
    return vertices, np.arange(len(vertices)).reshape(-1, 3), np.arange(len(corners))


def _search(corners, **kwargs):
    return contact.find_coplanar_contact(*_indexed(np.asarray(corners, dtype=np.float32)), **kwargs)


def _canonical(corners):
    # Use the worker's actual welding and shared-edge grouping, retaining face ordinals.
    mesh = parse_stl(stl_bytes(Mesh.triangles(np.asarray(corners))), "mm")
    np.testing.assert_array_equal(mesh.vertices[mesh.faces], corners)
    labels = np.empty(len(mesh.faces), dtype=np.int32)
    for label, group in enumerate(components(mesh.faces)):
        labels[group] = label
    return mesh.vertices, mesh.faces, labels


def _turn(a, b, c):
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _edges(polygon):
    return zip(polygon, (*polygon[1:], polygon[0]), strict=True)


def _clipped_relation(first, second):
    """Use rational barycentric reconstruction and polygon clipping, not the worker's SAT."""
    a, b = [tuple(tuple(Fraction(float(x)) for x in p) for p in t) for t in (first, second)]
    for x, y in combinations(range(3), 2):
        subject, clip = [tuple((p[x], p[y]) for p in t) for t in (a, b)]
        determinant = _turn(*subject)
        if determinant:
            break
    else:
        return "degenerate"

    z = 3 - x - y
    origin, u_tip, v_tip = subject
    for corner, p in zip(b, clip, strict=True):
        u = _turn(origin, p, v_tip) / determinant
        v = _turn(origin, u_tip, p) / determinant
        if corner[z] != a[0][z] + u * (a[1][z] - a[0][z]) + v * (a[2][z] - a[0][z]):
            return "off-plane"

    orientation = _turn(*clip)
    if not orientation:
        return "degenerate"
    sign = 1 if orientation > 0 else -1
    polygon = list(subject)
    for start, end in _edges(clip):
        clipped = []
        prev = polygon[-1]
        prev_side = sign * _turn(start, end, prev)
        for point in polygon:
            side = sign * _turn(start, end, point)
            if prev_side < 0 < side or side < 0 < prev_side:
                t = prev_side / (prev_side - side)
                clipped.append(tuple(p + t * (q - p) for p, q in zip(prev, point, strict=True)))
            if side >= 0:
                clipped.append(point)
            prev, prev_side = point, side
        if not clipped:
            return "disjoint"
        polygon = clipped

    twice_area = sum(p[0] * q[1] - p[1] * q[0] for p, q in _edges(polygon))
    if twice_area:
        return "area"
    # Vertices can be duplicated by clipping; zero shoelace area alone is ambiguous.
    return "point" if len(set(polygon)) == 1 else "segment"


def _kind(relation):
    return relation if relation in ("point", "segment") else None


def _assert_pair_search(pair, relation):
    lo_a, lo_b = pair.min(axis=1)
    hi_a, hi_b = pair.max(axis=1)
    steps = int(((lo_a <= hi_b) & (lo_b <= hi_a)).all())  # Two faces: 0 or 1 inclusive AABB candidate.
    kind = _kind(relation)
    expected = (SurfacePairResult("contact", steps, steps, (0, 1), contact_kind=kind)
                if kind else SurfacePairResult("unconfirmed", steps, steps))
    assert contact.find_coplanar_contact(*_indexed(pair)) == expected


@pytest.mark.parametrize(("other", "relation"), [
    pytest.param(_POINT, "point", id="vertex-vertex"),
    pytest.param(((2, 0, 0), (1, -2, 0), (3, -2, 0)), "point", id="vertex-edge"),
    pytest.param(_SEGMENT, "segment", id="partial-edge"),
    pytest.param(_SEAM, "segment", id="full-diagonal-edge"),
    pytest.param(((0, 1, 0), (0, 3, 0), (-2, 2, 0)), "segment", id="vertical-support"),
    pytest.param(_A, "area", id="coincident"),
    pytest.param(_AREA, "area", id="crossing-edges-no-contained-corners"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, 1, 0)), "area", id="collinear-edge-with-area"),
    pytest.param(((np.nextafter(np.float32(2), np.float32(3)), 2, 0), (4, 1, 0), (3, 4, 0)),
                 "disjoint", id="one-ulp-gap"),
    # These offsets disappear when computing x+y in binary64; neither is a point hit.
    pytest.param(((4, _TINY, 0), *_POINT[1:]), "disjoint", id="subnormal-gap-with-overlapping-boxes"),
    pytest.param(((4, -_TINY, 0), *_POINT[1:]), "area", id="subnormal-positive-area-sliver"),
    # Along y=0 these support intervals miss, meet at x=0, or overlap by 2**-149.
    pytest.param(((-1, 0, 0), (-_TINY, 0, 0), (1, -2, 0)), "disjoint", id="subnormal-support-gap"),
    pytest.param(((-1, 0, 0), (0, 0, 0), (1, -2, 0)), "point", id="support-endpoint"),
    pytest.param(((-1, 0, 0), (_TINY, 0, 0), (1, -2, 0)), "segment", id="subnormal-support-segment"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, -2, 1)), "off-plane", id="hinge"),
    pytest.param(((1, 0, 0), (2, 0, 0), (3, 0, 0)), "degenerate", id="collinear"),
    pytest.param((_POINT[0], _POINT[0], _POINT[1]), "degenerate", id="repeated-vertex"),
])
def test_exact_definition_under_all_corner_and_operand_permutations(other, relation):
    pair = np.asarray([_A, other], dtype=np.float32)
    assert _clipped_relation(*pair) == relation
    expected = _kind(relation)
    for i, j in product(permutations(range(3)), repeat=2):
        first, second = pair[0, list(i)], pair[1, list(j)]
        assert contact._contact(first, second) == expected, (i, j)
        assert contact._contact(second, first) == expected, (j, i)
    _assert_pair_search(pair, relation)


@pytest.mark.parametrize("lift", [0, _TINY, -_TINY], ids=["coplanar", "above", "below"])
def test_oblique_support_demands_exact_coplanarity(lift):
    # The common support lies on x+y+z=4; lifting one corner still leaves overlapping AABBs.
    a = ((0, 0, 4), (4, 0, 0), (0, 4, 0))
    b = ((1, 3, lift), (3, 1, 0), (4, 4, -4))
    pair = np.asarray([a, b], dtype=np.float32)
    relation = "off-plane" if lift else "segment"
    assert _clipped_relation(*pair) == relation
    assert contact._contact(*pair) == contact._contact(*pair[::-1]) == _kind(relation)
    _assert_pair_search(pair, relation)


@pytest.mark.parametrize("axes", _AXES, ids=["xy", "xz", "yz"])
def test_subnormal_triangles_in_each_plane_and_lossless_widening(axes):
    pair = (np.asarray([_A, _SEGMENT], dtype=np.float32) * _TINY)[:, :, axes]
    assert _clipped_relation(*pair) == "segment"  # Both triangles still have nonzero area.
    for dtype in (np.float32, np.float64):
        widened = pair.astype(dtype)
        assert contact._contact(*widened) == "segment"
        _assert_pair_search(widened, "segment")


def test_seeded_pairs_match_rational_clipping():
    rng = np.random.default_rng(0xC096)
    for trial in range(112):
        tip, height, depth = rng.integers(1, 8, size=3)
        tilt, foot, shear_x, shear_y = rng.integers(-4, 5, size=4)
        a = ((0, 0), (8, 0), (tilt, height))
        candidates = (
            (rng.integers(-8, 9, size=(3, 2)), None),
            (((tip, 0), (-1, -depth), (9, -depth)), "point"),
            (((-1, 0), (tip, 0), (foot, -depth)), "segment"),
            (((-1, 0), (tip, 0), (foot, depth)), "area"),
            (((32, 0), (40, 0), (32, height)), "disjoint"),
            (((-1, 0), (tip, 0), (foot, -depth)), "off-plane"),
            (((-1, 0), (tip, 0), (9, 0)), "degenerate"),
        )
        b, planted = candidates[trial % len(candidates)]
        u, v = np.asarray([a, b]).transpose(2, 0, 1)
        corners = np.stack((u, v, shear_x * u + shear_y * v), axis=-1)
        if planted == "off-plane":
            corners[1, 2, 2] += 1
        pair = (corners[:, :, _AXES[trial % 3]] * 0.25 + rng.integers(-32, 33, size=3)).astype(np.float32)
        pair = np.array([p[rng.permutation(3)] for p in pair])
        relation = _clipped_relation(*pair)
        if planted:
            assert relation == planted, (trial, pair)
        assert contact._contact(*pair) == contact._contact(*pair[::-1]) == _kind(relation), (trial, pair)
        _assert_pair_search(pair, relation)


@pytest.mark.parametrize(("other", "shared_vertices", "kind"), [
    pytest.param(_POINT, 1, "point", id="welded-corner-does-not-connect-edges"),
    pytest.param(_SEGMENT, 0, "segment", id="partial-edge-does-not-weld"),
])
def test_contact_between_distinct_canonical_components(other, shared_vertices, kind):
    vertices, faces, labels = _canonical([_A, other])
    np.testing.assert_array_equal(labels, [0, 1])
    assert len(set(faces[0]) & set(faces[1])) == shared_vertices
    assert contact.find_coplanar_contact(vertices, faces, labels) == SurfacePairResult(
        "contact", 1, 1, (0, 1), contact_kind=kind,
    )


def test_same_edge_component_skips_direct_seams_and_indirect_vertex_contact():
    bridge = ((0, 0, 0), (4, 0, 0), (0, -4, 0))
    last = ((0, 0, 0), (0, -4, 0), (-4, 0, 0))
    # Face 2 edge-connects faces 0 and 3, which share just one corner. Face 1 is
    # isolated and interleaved in input order, so the sweep must reorder its label too.
    args = _canonical([_A, np.asarray(_A) + 16, bridge, last])
    vertices, faces, labels = args
    np.testing.assert_array_equal(labels, [0, 1, 0, 0])
    assert contact._contact(*vertices[faces[[0, 2]]]) == "segment"
    assert contact._contact(*vertices[faces[[0, 3]]]) == "point"
    # Same-component pairs still cost broad steps but never spend the exact budget.
    assert contact.find_coplanar_contact(*args, max_broad_steps=3, max_exact_tests=0) == SurfacePairResult(
        "unconfirmed", 3, 0,
    )


def test_first_witness_uses_axis_tie_stable_lows_and_increasing_original_indices():
    early_a, early_b = np.asarray([_A, _SEGMENT]) + (0, 0, 16)
    late_a, late_b = np.asarray([_A, _POINT]) + (0, 32, 0)
    early_miss = early_a + (3, 0, 0)
    equal_lows = [early_a * (s, s, 1) for s in range(1, 7)]
    triangles = [late_a, early_miss, late_b, *equal_lows, early_b]
    # X has 43 slab pairs; Y and Z have 29 each, in opposite block order. Y wins.
    # Face 9 sweeps first, rejects face 1 on X, and hits face 3 before the other equal-low faces.
    assert _search(triangles) == SurfacePairResult("contact", 2, 1, (3, 9), contact_kind="segment")


def test_broad_budget_counts_other_axis_rejections_with_zero_exact_budget():
    base = np.asarray(_A)
    block = [base + offset for offset in ((0, 0, 8), (0, 8, 0), (8, 0, 0))]
    triangles = [*block, *(t + 32 for t in block)]
    assert _search(triangles, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert _search(triangles, max_broad_steps=2, max_exact_tests=0) == SurfacePairResult("unconfirmed", 2, 0)


def test_caps_block_pending_work_but_allow_a_hit_or_completion_at_limit():
    triangles = [_A, _AREA, *(np.asarray([_A, _POINT]) + 16)]
    assert _search(triangles, max_broad_steps=1, max_exact_tests=2) == SurfacePairResult(
        "incomplete", 1, 1, reason="broad-budget",
    )
    assert _search(triangles, max_broad_steps=2, max_exact_tests=1) == SurfacePairResult(
        "incomplete", 2, 1, reason="exact-budget",
    )
    assert _search(triangles, max_broad_steps=2, max_exact_tests=2) == SurfacePairResult(
        "contact", 2, 2, (2, 3), contact_kind="point",
    )
    assert _search(triangles[:2], max_broad_steps=1, max_exact_tests=1) == SurfacePairResult("unconfirmed", 1, 1)


def test_default_broad_budget_stops_at_60000_without_exact_candidates():
    # 50 groups of 50 overlapping intervals on X and Y (61,250 slab pairs), but
    # the boxes of these 2,500 grid triangles never overlap on both axes.
    offsets = np.array([(8 * x, 8 * y, 0) for x, y in product(range(50), repeat=2)])
    assert _search(np.asarray(_A) + offsets[:, None, :]) == SurfacePairResult(
        "incomplete", 60_000, 0, reason="broad-budget",
    )


def test_default_exact_budget_stops_at_12000_area_only_pairs():
    # Strictly nested about the origin: each of 12,090 pairs has area, not contact.
    sizes = np.arange(1, 157) / 16
    triangles = sizes[:, None, None] * np.array([(-1, -1, 0), (1, -1, 0), (0, 1, 0)])
    assert _search(triangles) == SurfacePairResult("incomplete", 12_001, 12_000, reason="exact-budget")


@pytest.mark.parametrize(("keyword", "ceiling"), [("max_broad_steps", 60_000), ("max_exact_tests", 12_000)])
def test_limits_are_inclusive_and_out_of_range_values_are_rejected(keyword, ceiling):
    assert _search([_A, _POINT], **{keyword: ceiling}) == SurfacePairResult("contact", 1, 1, (0, 1), contact_kind="point")
    for invalid in (-1, ceiling + 1):
        with pytest.raises(ValueError):
            _search([_A, _POINT], **{keyword: invalid})


def test_expired_deadline_does_not_begin_search(monkeypatch):
    monkeypatch.setattr(transverse, "monotonic", lambda: 1)
    assert _search([_A, _POINT], deadline=1) == SurfacePairResult("incomplete", 0, 0, reason="deadline")


@pytest.mark.parametrize("other", [_POINT, _SEGMENT, _AREA], ids=["point", "segment", "miss"])
def test_expiring_during_exact_test_cannot_publish_hit_or_completion(monkeypatch, other):
    tick = 0
    original = contact._contact

    def classify_then_expire(first, second):
        nonlocal tick
        kind = original(first, second)
        tick = 1
        return kind

    monkeypatch.setattr(transverse, "monotonic", lambda: tick)
    monkeypatch.setattr(contact, "_contact", classify_then_expire)
    assert _search([_A, other], deadline=1) == SurfacePairResult("incomplete", 1, 1, reason="deadline")


def test_triangle_cap_refuses_oversized_face_inventory():
    faces = np.broadcast_to(np.array([0, 1, 2]), (MAX_TRIANGLES + 1, 3))
    result = contact.find_coplanar_contact(np.asarray(_A, dtype=np.float32), faces, np.arange(len(faces)))
    assert result == SurfacePairResult("incomplete", 0, 0, reason="triangle-budget")


@pytest.mark.parametrize(("field", "replace"), [
    pytest.param("vertices", lambda v: v[:, :2], id="vertex-shape"),
    pytest.param("vertices", lambda v: v.astype(int), id="vertex-dtype"),
    pytest.param("faces", lambda f: f.reshape(-1), id="face-shape"),
    pytest.param("faces", lambda f: f.astype(float), id="face-dtype"),
    pytest.param("faces", lambda f: f - 1, id="negative-vertex-index"),
    pytest.param("faces", lambda f: f + 1, id="missing-vertex-index"),
    pytest.param("component_ids", lambda ids: ids[:-1], id="component-count"),
    pytest.param("component_ids", lambda ids: ids[:, None], id="component-shape"),
    pytest.param("component_ids", lambda ids: ids.astype(float), id="component-dtype"),
    pytest.param("component_ids", lambda ids: ids - 1, id="negative-component-id"),
    pytest.param("component_ids", lambda _: None, id="no-component-ids"),
])
def test_real_search_rejects_malformed_inputs(field, replace):
    vertices, faces, labels = _indexed(np.asarray([_A, _POINT], dtype=np.float32))
    args = {"vertices": vertices, "faces": faces, "component_ids": labels}
    args[field] = replace(args[field])
    with pytest.raises(ValueError):
        contact.find_coplanar_contact(**args)


@pytest.mark.parametrize("invalid", [np.nextafter(1.0, 2.0), float("inf"), float("nan")],
                         ids=["non-float32", "infinite", "nan"])
def test_noncanonical_referenced_corners_are_not_rounded_into_contact(invalid):
    pair = np.asarray([_A, _POINT], dtype=np.float64) + (0, 0, 1)
    pair[1, 0, 2] = invalid
    with pytest.raises(ValueError):
        contact.find_coplanar_contact(*_indexed(pair))


def test_nan_deadline_is_invalid():
    with pytest.raises(ValueError):
        _search([_A, _POINT], deadline=float("nan"))
