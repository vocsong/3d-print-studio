"""Synthetic, local STL fixtures for the exact positive-only crossing cue."""

from itertools import permutations, product

import numpy as np
import pytest

from services.workers.geometry import _transverse as transverse
from services.workers.geometry._core import Mesh, parse_stl, stl_bytes
from services.workers.mesh_review_limits import MAX_TRIANGLES

_BOX_VERTICES = np.array([(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0),
                          (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], dtype=np.float32)
_BOX_FACES = np.array([(0, 2, 1), (0, 3, 2), (4, 5, 6), (4, 6, 7), (0, 1, 5), (0, 5, 4),
                       (1, 2, 6), (1, 6, 5), (2, 3, 7), (2, 7, 6), (3, 0, 4), (3, 4, 7)])

# A lies in z=0. Against y=0 its open chord is x in (0, 2).
_A = ((0, 0, 0), (2, -1, 0), (2, 1, 0))
_CROSS = ((3, 0, 0), (1, 0, -1), (2, 0, 1))  # Open chord (1.5, 3).
_TOUCH = ((3, 0, 0), (1, 0, -1), (3, 0, 1))  # Open chord (2, 3).
_TINY = np.nextafter(np.float32(0), np.float32(1))


def _search(triangles, **kwargs):
    vertices = np.asarray(triangles, dtype=np.float32).reshape(-1, 3)
    faces = np.arange(len(vertices)).reshape(-1, 3)
    return transverse.find_crossing(vertices, faces, **kwargs)


def _canonical_search(vertices, faces):
    # Exercise the same stored corners and face order the worker gets, without files.
    mesh = parse_stl(stl_bytes(Mesh.make(vertices, faces)), "mm")
    return transverse.find_crossing(mesh.vertices, mesh.faces)


def test_triangulated_cube_has_only_hinges_and_coplanar_seams():
    result = _canonical_search(_BOX_VERTICES, _BOX_FACES)
    # Of 66 pairs, four opposite-side pairs separate on each respective axis.
    assert result == transverse.CrossingResult("unconfirmed", broad_steps=62, exact_tests=54)


def test_intersecting_closed_shells_have_a_witness_across_shells():
    vertices = np.concatenate([_BOX_VERTICES, _BOX_VERTICES + (0.5, 0.25, 0.75)])
    faces = np.concatenate([_BOX_FACES, _BOX_FACES + len(_BOX_VERTICES)])
    result = _canonical_search(vertices, faces)
    assert result.state == "crossing"
    a, b = result.triangles
    assert 0 <= a < 12 <= b < 24


def test_closed_edge_connected_bow_tie_prism_crosses():
    # Keep the closed cube's connectivity but extrude a bow tie in XY. Its two
    # nonadjacent diagonal sides cross along (1, 1, z); each side's seam is at z=0.5.
    xy = np.array([(0, 0), (2, 2), (0, 2), (2, 0)] * 2)
    vertices = np.column_stack([xy, _BOX_VERTICES[:, 2]])
    result = _canonical_search(vertices, _BOX_FACES)
    assert result.state == "crossing"
    assert result.triangles in {(4, 8), (5, 9)}


@pytest.mark.parametrize(("tip_x", "state"), [(3, "crossing"), (-3, "unconfirmed")])
def test_shared_welded_corner_does_not_decide_the_pair(tip_x, state):
    # Both triangles straddle both ways; their open chords are (0, 2) and either
    # (0, 3) or (-3, 0). The latter only meets at vertex 0 itself.
    vertices = np.array([*_A, (tip_x, 0, -1), (tip_x, 0, 1)], dtype=np.float32)
    faces = np.array([(0, 1, 2), (4, 0, 3)])
    result = transverse.find_crossing(vertices, faces)
    assert result.state == state
    assert result.triangles == ((0, 1) if state == "crossing" else None)
    assert (result.broad_steps, result.exact_tests) == (1, 1)


@pytest.mark.parametrize(("other", "crosses"), [
    pytest.param(_CROSS, True, id="positive-length"),
    pytest.param(_TOUCH, False, id="endpoint-contact"),
    pytest.param(((3, 0, 0), (1, 0, -1), (np.nextafter(np.float32(3), np.float32(4)), 0, 1)),
                 False, id="near-miss-with-overlapping-boxes"),
    pytest.param(((3, 0, 0), (1, 0, -1), (np.nextafter(np.float32(3), np.float32(2)), 0, 1)),
                 True, id="one-ulp-before-contact"),
    # These two chord starts are 2 +/- tiny/(1+tiny); both round to 2 in binary64.
    pytest.param(((2, 0, -_TINY), (1, 0, 1), (4, 0, -1)), True, id="subnormal-overlap"),
    pytest.param(((2, 0, -_TINY), (3, 0, 1), (1, 0, -4)), False, id="subnormal-gap"),
    pytest.param(((0, 0, 0), (3, -1, -_TINY), (3, 1, _TINY)), True, id="near-parallel-planes"),
    pytest.param(((2, -1, 0), (2, 1, 0), (2, 0, 1)), False, id="shared-edge-hinge"),
    pytest.param(((2, -1, -1), (2, 1, -1), (2, 0, 1)), False, id="one-chord-is-a-boundary-edge"),
    pytest.param(((1, -1, 0), (3, 0, 0), (1, 1, 0)), False, id="coplanar-area-overlap"),
    pytest.param(_A[::-1], False, id="duplicate"),
    pytest.param(((1, 0, -1), (1, 0, 0), (1, 0, 1)), False, id="zero-area-straddler"),
])
def test_exact_definition_under_all_corner_and_operand_permutations(other, crosses):
    a, b = np.asarray(_A, dtype=np.float32), np.asarray(other, dtype=np.float32)
    expected = transverse.CrossingResult("crossing", 1, 1, (0, 1)) if crosses else transverse.CrossingResult(
        "unconfirmed", 1, 1,
    )
    for i, j in product(permutations(range(3)), repeat=2):
        pair = (a[list(i)], b[list(j)])
        assert _search(pair) == expected
        assert _search(pair[::-1]) == expected


@pytest.mark.parametrize("axes", [(0, 1, 2), (1, 0, 2), (1, 2, 0)])
def test_line_projection_and_inclusive_bounds(axes):
    # Try each direction for the intersection line. Also test an AABB equality
    # on that axis, whether it's the sweep axis or one of the two rejection axes.
    crossing = np.asarray([_A, _CROSS])[:, :, axes]
    contact = np.asarray([_A, ((2, 0, -1), (2, 0, 1), (3, 0, 0))])[:, :, axes]
    assert _search(crossing) == transverse.CrossingResult("crossing", 1, 1, (0, 1))
    assert _search(contact) == transverse.CrossingResult("unconfirmed", 1, 1)


def test_first_witness_uses_original_face_indices_and_stops():
    a, b = np.asarray(_A), np.asarray(_CROSS)
    # The sweep will order the faces as 3, 1, 0, 2. It shouldn't visit the other hit.
    result = _search([a + 8, b, b + 8, a])
    assert result == transverse.CrossingResult("crossing", 1, 1, (1, 3))


def test_broad_budget_counts_pairs_rejected_on_other_axes():
    # On each axis precisely one pair per block overlaps, but no boxes overlap in 3D.
    base = np.array([(0, 0, 0), (1, 0, 0), (0, 1, 0)])
    block = [base + offset for offset in ((0, 0, 4), (0, 4, 0), (4, 0, 0))]
    triangles = [*block, *(t + 10 for t in block)]
    assert _search(triangles, max_broad_steps=1, max_exact_tests=0) == transverse.CrossingResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert _search(triangles, max_broad_steps=2, max_exact_tests=0) == transverse.CrossingResult("unconfirmed", 2, 0)


def test_exact_budget_blocks_pending_candidate_but_not_completion_or_hit_at_limit():
    after = np.asarray([_A, _CROSS]) + 8
    triangles = [_A, _TOUCH, *after]
    assert _search(triangles, max_exact_tests=1) == transverse.CrossingResult("incomplete", 2, 1, reason="exact-budget")
    assert _search(triangles, max_exact_tests=2) == transverse.CrossingResult("crossing", 2, 2, (2, 3))
    assert _search([_A, _TOUCH], max_exact_tests=1, max_broad_steps=1) == transverse.CrossingResult("unconfirmed", 1, 1)


def test_expired_context_does_not_begin_a_search():
    assert _search([_A, _CROSS], deadline=0) == transverse.CrossingResult("incomplete", 0, 0, reason="deadline")


def test_deadline_expiring_during_exact_test_cannot_publish_hit(monkeypatch):
    tick = 0
    original = transverse._crosses

    def cross_then_expire(a, b):
        nonlocal tick
        crosses = original(a, b)
        tick = 1
        return crosses

    monkeypatch.setattr(transverse, "monotonic", lambda: tick)
    monkeypatch.setattr(transverse, "_crosses", cross_then_expire)
    assert _search([_A, _CROSS], deadline=1) == transverse.CrossingResult("incomplete", 1, 1, reason="deadline")


def test_triangle_cap_refuses_before_gathering_corners():
    faces = np.broadcast_to(np.array([0, 1, 2]), (MAX_TRIANGLES + 1, 3))
    assert transverse.find_crossing(np.asarray(_A, dtype=np.float32), faces) == transverse.CrossingResult(
        "incomplete", 0, 0, reason="triangle-budget",
    )


@pytest.mark.parametrize("invalid", [np.nextafter(1.0, 2.0), float("inf"), float("nan")])
def test_noncanonical_values_are_not_rounded_into_a_result(invalid):
    vertices = np.asarray(_A, dtype=np.float64)
    vertices[0, 0] = invalid
    with pytest.raises(ValueError, match="finite local float32"):
        transverse.find_crossing(vertices, np.array([range(3)]))
