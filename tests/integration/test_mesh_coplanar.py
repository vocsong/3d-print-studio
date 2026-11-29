"""Synthetic local meshes for the exact positive-area coplanar cue."""

from fractions import Fraction
from itertools import combinations, permutations, product

import numpy as np
import pytest

from services.workers.geometry import _coplanar as coplanar
from services.workers.geometry import _transverse as transverse
from services.workers.geometry._core import Mesh, parse_stl, stl_bytes
from services.workers.mesh_review_limits import MAX_COPLANAR_SLAB_STEPS, MAX_COPLANAR_TESTS

_BOX_VERTICES = np.array([(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0),
                          (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], dtype=np.float32)
_BOX_FACES = np.array([(0, 2, 1), (0, 3, 2), (4, 5, 6), (4, 6, 7), (0, 1, 5), (0, 5, 4),
                       (1, 2, 6), (1, 6, 5), (2, 3, 7), (2, 7, 6), (3, 0, 4), (3, 4, 7)])

_A = ((0, 0, 0), (4, 0, 0), (0, 4, 0))  # x + y <= 4 in the first quadrant.
_EDGE_OVERLAP = ((-1, 2, 0), (2, -1, 0), (3, 3, 0))  # Neither triangle contains any corner of the other.
_EDGE_TOUCH = ((4, 0, 0), (4, 4, 0), (0, 4, 0))
_TINY = np.nextafter(np.float32(0), np.float32(1))
_BELOW_TWO = np.nextafter(np.float32(2), np.float32(1))
_ABOVE_TWO = np.nextafter(np.float32(2), np.float32(3))
_AXES = ((0, 1, 2), (1, 2, 0), (2, 0, 1))


def _indexed(corners):
    vertices = corners.reshape(-1, 3)
    return vertices, np.arange(len(vertices)).reshape(-1, 3)


def _search(triangles, **kwargs):
    return coplanar.find_coplanar_overlap(*_indexed(np.asarray(triangles, dtype=np.float32)), **kwargs)


def _outcome(result):
    return result.state, result.broad_steps, result.exact_tests, result.triangles, result.reason


def _pair_outcome(overlaps, steps=1):
    if overlaps:
        return "overlap", steps, steps, (0, 1), None
    return "unconfirmed", steps, steps, None, None


def _turn(a, b, c):
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _edges(polygon):
    return zip(polygon, (*polygon[1:], polygon[0]), strict=True)


def _clipped_area(first, second):
    """Exact projected intersection area, zero for degenerate or distinct planes."""
    a, b = [tuple(tuple(Fraction(float(x)) for x in p) for p in triangle) for triangle in (first, second)]
    for x, y in combinations(range(3), 2):
        subject, clip = [tuple((p[x], p[y]) for p in triangle) for triangle in (a, b)]
        determinant = _turn(*subject)
        if determinant:
            break
    else:
        return Fraction(0)

    # Reconstruct the omitted coordinate using exact projected barycentric weights.
    z = 3 - x - y
    origin, u_tip, v_tip = subject
    for corner, p in zip(b, clip, strict=True):
        u = _turn(origin, p, v_tip) / determinant
        v = _turn(origin, u_tip, p) / determinant
        if corner[z] != a[0][z] + u * (a[1][z] - a[0][z]) + v * (a[2][z] - a[0][z]):
            return Fraction(0)

    orientation = _turn(*clip)
    if not orientation:
        return Fraction(0)
    sign = 1 if orientation > 0 else -1
    # Clip the actual polygon (including its boundary), then measure it by shoelace.
    # This does not use the worker's lattice, normal calculation or separating axes.
    polygon = list(subject)
    for start, end in _edges(clip):
        if not polygon:
            return Fraction(0)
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
        polygon = clipped
    if len(polygon) < 3:
        return Fraction(0)
    return abs(sum(p[0] * q[1] - p[1] * q[0] for p, q in _edges(polygon))) / 2


def _assert_under_permutations(pair, overlaps):
    assert (_clipped_area(*pair) > 0) == overlaps
    expected = _pair_outcome(overlaps)
    for i, j in product(permutations(range(3)), repeat=2):
        a, b = pair[0, list(i)], pair[1, list(j)]
        assert _outcome(_search([a, b])) == expected, (i, j)
        assert _outcome(_search([b, a])) == expected, (j, i)


@pytest.mark.parametrize(("other", "overlaps"), [
    pytest.param(_A, True, id="duplicate"),
    pytest.param(_A[::-1], True, id="opposite-winding"),
    pytest.param(((0.5, 0.5, 0), (1, 0.5, 0), (0.5, 1, 0)), True, id="contained"),
    pytest.param(_EDGE_OVERLAP, True, id="crossing-edges-no-contained-corners"),
    pytest.param(_EDGE_TOUCH, False, id="edge-only"),
    pytest.param(((4, 0, 0), (3, 2, 0), (5, 2, 0)), False, id="point-only"),
    pytest.param(((_ABOVE_TWO, 2, 0), (4, 1, 0), (3, 4, 0)), False, id="one-ulp-gap"),
    pytest.param(((_BELOW_TWO, 2, 0), (4, 1, 0), (3, 4, 0)), True, id="one-ulp-overlap"),
    # The tip's x+y rounds to 4 in binary64 on either side. Only the negative
    # perturbation leaves a sliver inside x+y<4 above y=0.
    pytest.param(((4, _TINY, 0), (3, 2, 0), (5, 2, 0)), False, id="subnormal-gap"),
    pytest.param(((4, -_TINY, 0), (3, 2, 0), (5, 2, 0)), True, id="subnormal-sliver"),
    pytest.param(((1, -1, -1), (1, -1, 1), (1, 3, 0)), False, id="transverse-only"),
    pytest.param(((1, 1, 0), (2, 2, 0), (3, 3, 0)), False, id="collinear"),
    pytest.param(((1, 1, 0), (1, 1, 0), (1, 2, 0)), False, id="repeated-corner"),
])
def test_exact_definition_under_all_corner_and_operand_permutations(other, overlaps):
    # Every pair still overlaps its 3D AABBs, so every outcome needs an exact test.
    _assert_under_permutations(np.asarray([_A, other], dtype=np.float32), overlaps)


@pytest.mark.parametrize("lift", [0, _TINY, -_TINY], ids=["same-plane", "lifted", "lowered"])
def test_oblique_plane_rejects_subnormal_out_of_plane_corner(lift):
    # x+y+z=4 for A and the first two corners of B; the third differs by lift.
    a = ((0, 0, 4), (4, 0, 0), (0, 4, 0))
    b = ((1, 1, 2), (2, 1, 1), (2, 2, lift))
    _assert_under_permutations(np.asarray([a, b], dtype=np.float32), lift == 0)


@pytest.mark.parametrize("axes", _AXES, ids=["xy", "xz", "yz"])
def test_subnormal_area_in_each_coordinate_plane_and_after_lossless_widening(axes):
    pair = (np.asarray([_A, _EDGE_OVERLAP], dtype=np.float32) * _TINY)[:, :, axes]
    assert _clipped_area(*pair) > 0  # The area is below the smallest nonzero binary32 value.
    for dtype in (np.float32, np.float64):
        result = coplanar.find_coplanar_overlap(*_indexed(pair.astype(dtype)))
        assert _outcome(result) == _pair_outcome(True)


@pytest.mark.parametrize(("other", "overlaps"), [
    pytest.param(_EDGE_OVERLAP, True, id="positive-area"),
    pytest.param(_EDGE_TOUCH, False, id="edge-only"),
])
def test_exact_affine_embedding_preserves_area_vs_contact(other, overlaps):
    xy = np.asarray([_A, other])[:, :, :2]
    embedded = xy @ np.array([(1, -2, 3), (2, 1, -1)]) + (2**19, -2**18, 2**17)
    pair = embedded.astype(np.float32)
    np.testing.assert_array_equal(pair, embedded)  # No corner rounded during construction.
    _assert_under_permutations(pair, overlaps)


@pytest.mark.parametrize("duplicate", [False, True], ids=["cube-seams", "cube-with-reversed-duplicate"])
def test_canonical_stl_distinguishes_seams_from_duplicate_facets(duplicate):
    faces = np.vstack([_BOX_FACES, _BOX_FACES[5:6, ::-1]]) if duplicate else _BOX_FACES
    mesh = parse_stl(stl_bytes(Mesh.make(_BOX_VERTICES, faces)), "mm")
    result = coplanar.find_coplanar_overlap(mesh.vertices, mesh.faces)
    np.testing.assert_array_equal(mesh.vertices[mesh.faces], _BOX_VERTICES[faces])
    if duplicate:
        assert (result.state, result.triangles, result.reason) == ("overlap", (5, 12), None)
    else:
        # Four of 66 pairs separate on each axis; the first four are outside the sweep.
        assert _outcome(result) == ("unconfirmed", 62, 54, None, None)


def test_first_witness_uses_sweep_axis_ties_and_original_face_order():
    pair = np.asarray([_A, _EDGE_OVERLAP])
    early_a, early_b = pair + (0, 0, 16)
    late_a, late_b = pair + (0, 16, 0)
    # X has ten slab pairs; Y and Z have four each, in opposite block order.
    # Y wins the axis tie, then face 4 tests face 1 before equal-low face 3.
    result = _search([late_a, early_a, late_b, early_a[::-1], early_b])
    assert _outcome(result) == ("overlap", 1, 1, (1, 4), None)


def test_broad_budget_counts_other_axis_rejections_even_with_zero_exact_budget():
    base = np.asarray(_A)
    block = [base + offset for offset in ((0, 0, 8), (0, 8, 0), (8, 0, 0))]
    triangles = [*block, *(t + 32 for t in block)]
    # Each block has one slab pair on each axis but no full AABB candidate.
    assert _outcome(_search(triangles, max_broad_steps=1, max_exact_tests=0)) == (
        "incomplete", 1, 0, None, "broad-budget",
    )
    assert _outcome(_search(triangles, max_broad_steps=2, max_exact_tests=0)) == ("unconfirmed", 2, 0, None, None)


def test_caps_block_pending_work_but_allow_a_hit_or_completion_at_limit():
    triangles = [_A, _EDGE_TOUCH, *(np.asarray([_A, _EDGE_OVERLAP]) + 16)]
    assert _outcome(_search(triangles, max_broad_steps=1, max_exact_tests=2)) == (
        "incomplete", 1, 1, None, "broad-budget",
    )
    assert _outcome(_search(triangles, max_broad_steps=2, max_exact_tests=1)) == (
        "incomplete", 2, 1, None, "exact-budget",
    )
    assert _outcome(_search(triangles, max_broad_steps=2, max_exact_tests=2)) == ("overlap", 2, 2, (2, 3), None)
    assert _outcome(_search(triangles[:2], max_broad_steps=1, max_exact_tests=1)) == ("unconfirmed", 1, 1, None, None)


@pytest.mark.parametrize(("keyword", "ceiling"), [
    ("max_broad_steps", MAX_COPLANAR_SLAB_STEPS),
    ("max_exact_tests", MAX_COPLANAR_TESTS),
])
def test_explicit_limits_use_the_coplanar_ceilings(keyword, ceiling):
    assert _outcome(_search([_A, _EDGE_OVERLAP], **{keyword: ceiling})) == _pair_outcome(True)
    with pytest.raises(ValueError):
        _search([_A, _EDGE_OVERLAP], **{keyword: ceiling + 1})


def test_expired_deadline_does_not_begin_search():
    assert _outcome(_search([_A, _EDGE_OVERLAP], deadline=0)) == ("incomplete", 0, 0, None, "deadline")


@pytest.mark.parametrize("other", [_EDGE_OVERLAP, _EDGE_TOUCH], ids=["hit", "miss"])
def test_expiring_inside_exact_test_cannot_publish_a_hit_or_completion(monkeypatch, other):
    tick = 0
    original = coplanar._overlaps

    def overlap_then_expire(a, b):
        nonlocal tick
        overlaps = original(a, b)
        tick = 1
        return overlaps

    monkeypatch.setattr(transverse, "monotonic", lambda: tick)  # Clock of the shared sweep.
    monkeypatch.setattr(coplanar, "_overlaps", overlap_then_expire)
    assert _outcome(_search([_A, other], deadline=1)) == ("incomplete", 1, 1, None, "deadline")


@pytest.mark.parametrize("invalid", [np.nextafter(1.0, 2.0), float("inf"), float("nan")],
                         ids=["non-float32", "infinite", "nan"])
def test_noncanonical_corners_are_not_rounded_into_overlaps(invalid):
    pair = np.asarray([_A, _EDGE_OVERLAP], dtype=np.float64) + (0, 0, 1)
    pair[1, 0, 2] = invalid
    with pytest.raises(ValueError):
        coplanar.find_coplanar_overlap(*_indexed(pair))


def test_seeded_pairs_match_rational_clipping():
    rng = np.random.default_rng(0xC0A1)
    outcomes = set()
    for trial in range(128):
        xy = rng.integers(-8, 9, size=(2, 3, 2))
        if trial % 5 == 0:
            xy[1] += 32  # AABB rejection, not an exact test.
        u, v = xy[..., 0], xy[..., 1]
        z = u - 2 * v if trial % 2 else np.zeros_like(u)
        corners = np.stack((u, v, z), axis=-1)
        if trial % 7 == 0:
            corners[1, -1, 2] += 1  # Off the common plane.
        if trial % 11 == 0:
            corners[1, -1] = corners[1, 0]  # Degenerate.
        pair = (corners[:, :, _AXES[trial % 3]] * 0.25 + (16, -32, 8)).astype(np.float32)
        overlaps = _clipped_area(*pair) > 0
        lo_a, lo_b = pair.min(axis=1)
        hi_a, hi_b = pair.max(axis=1)
        candidate = int(((lo_a <= hi_b) & (lo_b <= hi_a)).all())
        assert _outcome(_search(pair)) == _pair_outcome(overlaps, candidate), (trial, pair)
        outcomes.add((overlaps, candidate))
    assert outcomes == {(False, 0), (False, 1), (True, 1)}
