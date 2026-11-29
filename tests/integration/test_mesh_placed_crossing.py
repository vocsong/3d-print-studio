"""Local synthetic fixtures for the positive-only crossing cue between placed objects."""

from fractions import Fraction
from itertools import combinations, permutations, product
from time import monotonic

import numpy as np
import pytest

from services.workers.geometry import _placed_crossing as placed
from services.workers.geometry._core import Mesh, matrix, parse_stl, stl_bytes
from services.workers.geometry._transverse import SurfacePairResult

_A = ((0, 0, 0), (2, -1, 0), (2, 1, 0))  # Open chord (0, 2) on y=z=0.
_CROSS = ((3, 0, 0), (1, 0, -1), (2, 0, 1))  # Open chord (1.5, 3).
_TOUCH = ((3, 0, 0), (1, 0, -1), (3, 0, 1))  # Open chord (2, 3).
_HINGE = ((2, -1, 0), (2, 1, 0), (2, 0, 1))
_AREA = ((1, -1, 0), (3, 0, 0), (1, 1, 0))
_TILTED = ((3, 0, 0), (-1, -2, -2), (2, 2, 2))  # Also crosses A, but starts first on all axes.


def _pose(linear=None, offset=(0, 0, 0)):
    affine = np.eye(4)
    if linear is not None:
        affine[:3, :3] = linear
    affine[:3, 3] = offset
    return matrix(affine.ravel().tolist())


_IDENTITY = _pose()


def _mesh(*triangles):
    return Mesh.triangles(np.asarray(triangles, dtype=np.float64))


def _rational_row(row):
    return tuple(Fraction(float(value)) for value in row)


def _exact_faces(mesh, affine):
    """Use exact products of stored binary32 corners and saved binary64 coefficients."""
    rows = tuple(map(_rational_row, affine[:3]))

    def world(corner):
        x, y, z = _rational_row(corner)
        return tuple(a * x + b * y + c * z + t for a, b, c, t in rows)

    return tuple(tuple(map(world, face)) for face in mesh.vertices[mesh.faces])


def _rounded_face(mesh, affine):
    # Deliberately wrong authority: used only as a contrast in precision regressions.
    return tuple(map(_rational_row, mesh.transformed_vertices(affine)[mesh.faces[0]]))


def _difference(a, b):
    return tuple(x - y for x, y in zip(a, b, strict=True))


def _spans_plane(u, v):
    return any(u[i] * v[j] != u[j] * v[i] for i, j in combinations(range(3), 2))


def _det(a, b, c):
    return (a[0] * (b[1] * c[2] - b[2] * c[1])
            - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))


def _line_through_interiors(a, b):
    """Solve A(s,t)=B(u,v), then clip the solution line by six strict barycentric inequalities."""
    edges = (_difference(a[1], a[0]), _difference(a[2], a[0]), _difference(b[0], b[1]), _difference(b[0], b[2]))
    if not (_spans_plane(*edges[:2]) and _spans_plane(*edges[2:])):
        return False
    for pivots in combinations(range(4), 3):
        columns = [edges[i] for i in pivots]
        determinant = _det(*columns)
        if determinant:
            break
    else:
        return False  # Parallel or coplanar, not a transverse line.

    # Take the unused barycentric coordinate as the line parameter. Cramer's rule
    # gives each coordinate as origin + slope * parameter, without finding chords.
    free, = set(range(4)).difference(pivots)
    origins, slopes = [Fraction(0)] * 4, [Fraction(0)] * 4
    slopes[free] = Fraction(1)
    rhs, direction = _difference(b[0], a[0]), tuple(-x for x in edges[free])
    for j, i in enumerate(pivots):
        origins[i] = _det(*columns[:j], rhs, *columns[j + 1:]) / determinant
        slopes[i] = _det(*columns[:j], direction, *columns[j + 1:]) / determinant
    for i, j in ((0, 1), (2, 3)):
        origins.append(1 - origins[i] - origins[j])
        slopes.append(-slopes[i] - slopes[j])

    lower = upper = None
    for origin, slope in zip(origins, slopes, strict=True):
        if slope > 0:
            root = -origin / slope
            lower = root if lower is None else max(lower, root)
        elif slope < 0:
            root = -origin / slope
            upper = root if upper is None else min(upper, root)
        elif origin <= 0:
            return False
    return lower is None or upper is None or lower < upper


def _oracle_hits(instances):
    faces = [(object_index, face) for object_index, instance in enumerate(instances) for face in _exact_faces(*instance)]
    return {(i, j) for (i, (aid, a)), (j, (bid, b)) in combinations(enumerate(faces), 2)
            if aid != bid and _line_through_interiors(a, b)}


def _assert_pair(instances, expected=None):
    crosses = _line_through_interiors(*(_exact_faces(*instance)[0] for instance in instances))
    if expected is not None:
        assert crosses == expected
    result = placed.find_placed_crossing(instances)
    if crosses:
        assert result == SurfacePairResult("crossing", 1, 1, (0, 1))
    else:
        # A nearly separated box can be a legal candidate under outward padding.
        assert result == SurfacePairResult("unconfirmed", result.broad_steps, result.exact_tests)
        assert 0 <= result.exact_tests <= result.broad_steps <= 1
    return crosses


@pytest.mark.parametrize(("other", "crosses"), [
    pytest.param(_CROSS, True, id="positive-length"),
    pytest.param(np.asarray(_A) + 8, False, id="disjoint"),
    pytest.param(_TOUCH, False, id="endpoint-only"),
    pytest.param(_HINGE, False, id="boundary-hinge"),
    pytest.param(((2, -1, -1), (2, 1, -1), (2, 0, 1)), False, id="one-chord-is-a-boundary-edge"),
    pytest.param(_AREA, False, id="coplanar-area"),
])
def test_two_triangle_relations_under_all_corner_and_instance_permutations(other, crosses):
    a, b = np.asarray(_A), np.asarray(other)
    orders = tuple(permutations(range(3)))
    first = [(_mesh(a[list(order)]), _IDENTITY) for order in orders]
    second = [(_mesh(b[list(order)]), _IDENTITY) for order in orders]
    for pair in product(first, second):
        _assert_pair(pair, crosses)
        _assert_pair(pair[::-1], crosses)


def test_seeded_independent_placements_match_fraction_line_oracle():
    rng = np.random.default_rng(0x9606)

    def sample():
        while True:
            corners = rng.integers(-12, 13, size=(3, 3))
            if _spans_plane(*(corners[1:] - corners[0])):
                break
        linear = rng.integers(-2, 3, size=(3, 3)) / 10.0
        linear[np.diag_indices(3)] = rng.integers(7, 15, size=3) * rng.choice([-1, 1], size=3) / 10.0
        affine = _pose(linear[rng.permutation(3)], rng.integers(-6, 7, size=3) / 10.0)
        return corners / 7.0, affine

    seen = set()
    for _ in range(80):
        samples = (sample(), sample())
        pair = tuple((_mesh(corners), affine) for corners, affine in samples)
        crosses = _assert_pair(pair)
        seen.add(crosses)
        permuted = tuple((_mesh(corners[rng.permutation(3)]), affine) for corners, affine in samples)
        _assert_pair(pair[::-1], crosses)
        _assert_pair(permuted, crosses)
        _assert_pair(permuted[::-1], crosses)
    assert seen == {False, True}


@pytest.mark.parametrize(("other", "crosses"), [(_CROSS, True), (_TOUCH, False), (_AREA, False)],
                         ids=["crossing", "endpoint", "coplanar"])
def test_mirrored_nonuniform_sheared_placement_against_baked_corners(other, crosses):
    affine = _pose(((-2, 0.5, 0.25), (0, 1.5, -0.25), (0, 0, 0.75)), (16, -4, 8))
    # Bake only B with the independent transform. Applying a wrong but common
    # invertible transform to both operands would leave the classification intact.
    exact = _exact_faces(_mesh(other), affine)[0]
    baked = _mesh(tuple(tuple(map(float, corner)) for corner in exact))
    assert _exact_faces(baked, _IDENTITY)[0] == exact
    pair = ((_mesh(_A), affine), (baked, _IDENTITY))
    _assert_pair(pair, crosses)
    _assert_pair(pair[::-1], crosses)


@pytest.mark.parametrize("dx", [-2.0**-52, 0.0, 2.0**-52], ids=["sliver", "endpoint", "gap"])
def test_binary64_translation_distinguishes_overlap_touch_and_gap_below_world_ulp(dx):
    # Move the local corners to X >= 4 so none of B's rounded corners can retain dx.
    a, b = (_mesh(np.asarray(face) + (4, 0, 0)) for face in (_A, _TOUCH))
    pair = ((a, _IDENTITY), (b, _pose(offset=(dx, 0, 0))))
    assert _rounded_face(*pair[1]) == _rounded_face(b, _IDENTITY)
    assert not _line_through_interiors(_rounded_face(*pair[0]), _rounded_face(*pair[1]))
    _assert_pair(pair, dx < 0)
    _assert_pair(pair[::-1], dx < 0)


@pytest.mark.parametrize("tilt", ["through", "coplanar", "above"])
def test_common_large_translation_hides_near_coplanar_planes_in_rounded_world(tilt):
    offset = (2.0**19, -2.0**18, 2.0**19)
    common = _pose(offset=offset)
    linear = np.eye(3)
    if tilt != "coplanar":
        linear[2, 1 if tilt == "through" else 0] = 2.0**-52
    a, b = _mesh(_A), _mesh(_AREA)
    # z - offset_z is proportional to y in the hit, and strictly positive over B in the miss.
    pair = ((a, common), (b, _pose(linear, offset)))
    assert _rounded_face(*pair[1]) == _rounded_face(b, common)
    assert not _line_through_interiors(_rounded_face(*pair[0]), _rounded_face(*pair[1]))
    _assert_pair(pair, tilt == "through")
    _assert_pair(pair[::-1], tilt == "through")


@pytest.mark.parametrize(("factor", "x_sixteenths", "crosses"), [
    pytest.param(5, 19, True, id="false-gap-from-rounded-box"),
    pytest.param(7, 29, False, id="false-crossing-from-rounded-corners"),
])
def test_affine_product_cancellation_can_hide_a_crossing_or_invent_one(factor, x_sixteenths, crosses):
    # A's exact X maximum is 20/16 or 28/16 ulp of the large product. Rounding
    # first changes those to 16/16 and 32/16, both on the wrong side of B's plane.
    large = factor * 2**16
    a = _mesh(((large - 2, 0, 0), (large, -1, 0), (large, 1, 0)))
    b = _mesh(((0, 0, -1), (0, -1, 1), (0, 1, 1)))
    pair = ((a, _pose(np.diag([1 + 2.0**-52, 1, 1]), (-large, 0, 0))),
            (b, _pose(offset=(x_sixteenths * 2.0**-38, 0, 0))))
    rounded_a, rounded_b = (_rounded_face(*instance) for instance in pair)
    assert (max(p[0] for p in rounded_a) < min(p[0] for p in rounded_b)) == crosses
    assert _line_through_interiors(rounded_a, rounded_b) != crosses
    _assert_pair(pair, crosses)
    _assert_pair(pair[::-1], crosses)


@pytest.mark.parametrize("reuse", ["same-mesh", "same-stl-bytes"])
def test_repeated_mesh_is_searched_by_placement_not_resource_identity(reuse):
    mesh = _mesh(_A)
    second = mesh if reuse == "same-mesh" else parse_stl(stl_bytes(mesh), "mm")
    assert stl_bytes(mesh) == stl_bytes(second)
    first = (mesh, _IDENTITY)
    rotated = _pose(((1, 0, 0), (0, 0, -1), (0, 1, 0)), (0.25, 0, 0))
    for transform, expected in (
        (rotated, SurfacePairResult("crossing", 1, 1, (0, 1))),
        (_IDENTITY, SurfacePairResult("unconfirmed", 1, 1)),
        (_pose(offset=(8, 8, 8)), SurfacePairResult("unconfirmed", 0, 0)),
    ):
        assert placed.find_placed_crossing((first, (second, transform))) == expected


def test_contained_closed_shell_does_not_confirm_a_surface_crossing():
    tetrahedron = Mesh.make([(0, 0, 0), (8, 0, 0), (0, 8, 0), (0, 0, 8)],
                            [(0, 2, 1), (0, 1, 3), (0, 3, 2), (1, 2, 3)])
    instances = ((tetrahedron, _IDENTITY), (tetrahedron, _pose(np.eye(3) / 8, (1, 1, 1))))
    assert _oracle_hits(instances) == set()
    result = placed.find_placed_crossing(instances)
    assert result == SurfacePairResult("unconfirmed", result.broad_steps, result.exact_tests)
    assert result.exact_tests >= 4  # The slanted outer face's box covers all the inner faces.


def test_first_hit_stops_and_reports_sorted_global_original_ordinals():
    a, b = np.asarray(_A), np.asarray(_TILTED)
    instances = ((_mesh(a + 16, a - 16, a), _IDENTITY), (_mesh(a + 64), _IDENTITY),
                 (_mesh(b + 16, b), _IDENTITY))
    hits = _oracle_hits(instances)
    assert hits == {(0, 4), (2, 5)}
    # Either eligible pair is a hit and neither uses sorted sweep positions or local face IDs.
    result = placed.find_placed_crossing(instances)
    assert result.triangles in hits
    assert result == SurfacePairResult("crossing", 1, 1, result.triangles)


def test_dense_self_crossings_neither_win_nor_spend_cross_object_work():
    a, b = np.asarray(_A), np.asarray(_TILTED)
    assert _line_through_interiors(_exact_faces(_mesh(a), _IDENTITY)[0], _exact_faces(_mesh(b), _IDENTITY)[0])
    dense = [a - 16, b - 16] * 256  # Over 60,000 swept-axis pairs, all ineligible.
    first = (_mesh(*dense, a), _IDENTITY)
    assert placed.find_placed_crossing([first], max_broad_steps=0, max_exact_tests=0) == SurfacePairResult(
        "unconfirmed", 0, 0,
    )
    assert placed.find_placed_crossing([first, (_mesh(b), _IDENTITY)], max_broad_steps=1,
                                       max_exact_tests=1) == SurfacePairResult("crossing", 1, 1, (512, 513))


def _slab_only_instances(repeats=1):
    # Each axis has two equally populated matching slabs, but no two 3D boxes
    # overlap across instances. The two object-level boxes are identical.
    a = np.asarray(_A)
    return tuple((Mesh.triangles(np.repeat(blocks, repeats, axis=0)), _IDENTITY)
                 for blocks in ([a, a + 8], [a + (0, 8, 8), a + (8, 0, 0)]))


def test_broad_budget_charges_cross_instance_pairs_before_other_axis_rejection():
    instances = _slab_only_instances()
    assert placed.find_placed_crossing(instances, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert placed.find_placed_crossing(instances, max_broad_steps=2, max_exact_tests=0) == SurfacePairResult(
        "unconfirmed", 2, 0,
    )


def test_exact_budget_blocks_pending_candidate_but_allows_hit_or_completion_at_limit():
    a, b = np.asarray(_A), np.asarray(_CROSS)
    instances = ((_mesh(a, a + 16), _IDENTITY), (_mesh(_TOUCH, b + 16), _IDENTITY))
    assert placed.find_placed_crossing(instances, max_broad_steps=2, max_exact_tests=1) == SurfacePairResult(
        "incomplete", 2, 1, reason="exact-budget",
    )
    assert placed.find_placed_crossing(instances, max_broad_steps=2, max_exact_tests=2) == SurfacePairResult(
        "crossing", 2, 2, (1, 3),
    )
    # Inclusive AABBs meet on X and Z. The exact test must reject the hinge, not the sweep.
    hinge = ((_mesh(a), _IDENTITY), (_mesh(_HINGE), _IDENTITY))
    assert placed.find_placed_crossing(hinge, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="exact-budget",
    )
    assert placed.find_placed_crossing(hinge, max_broad_steps=1, max_exact_tests=1) == SurfacePairResult(
        "unconfirmed", 1, 1,
    )


def test_default_broad_limit_is_60000_even_with_no_full_box_candidates():
    assert placed.find_placed_crossing(_slab_only_instances(repeats=174)) == SurfacePairResult(
        "incomplete", 60_000, 0, reason="broad-budget",
    )


def test_default_exact_limit_is_12000_for_full_box_candidates():
    # Every box overlaps the other object's 110 boxes, but the faces are coplanar.
    sizes = np.arange(1, 221) / 16
    triangles = sizes[:, None, None] * np.array([(-1, -1, 0), (1, -1, 0), (0, 1, 0)])
    instances = tuple((Mesh.triangles(triangles[start::2]), _IDENTITY) for start in (0, 1))
    assert placed.find_placed_crossing(instances) == SurfacePairResult(
        "incomplete", 12_001, 12_000, reason="exact-budget",
    )


@pytest.mark.parametrize(("keyword", "ceiling"), [("max_broad_steps", 60_000), ("max_exact_tests", 12_000)])
def test_work_budget_overrides_must_be_within_their_own_limits(keyword, ceiling):
    instances = ((_mesh(_A), _IDENTITY), (_mesh(_CROSS), _IDENTITY))
    assert placed.find_placed_crossing(instances, **{keyword: ceiling}) == SurfacePairResult("crossing", 1, 1, (0, 1))
    for invalid in (-1, ceiling + 1):
        with pytest.raises(ValueError):
            placed.find_placed_crossing(instances, **{keyword: invalid})


def test_total_face_cap_counts_instances_of_the_same_mesh():
    one = _mesh(_A)
    half = Mesh(one.vertices, np.broadcast_to(one.faces, (30_000, 3)))
    at_limit = [(half, _IDENTITY), (half, _pose(offset=(8, 8, 8)))]
    assert placed.find_placed_crossing(at_limit, max_broad_steps=0, max_exact_tests=0) == SurfacePairResult(
        "unconfirmed", 0, 0,
    )
    assert placed.find_placed_crossing([*at_limit, (one, _pose(offset=(16, 16, 16)))]) == SurfacePairResult(
        "incomplete", 0, 0, reason="triangle-budget",
    )


def test_object_cap_counts_distinct_placements_of_the_same_mesh():
    mesh = _mesh(_A)
    instances = [(mesh, _pose(offset=(8 * i,) * 3)) for i in range(17)]
    assert placed.find_placed_crossing(instances[:16]) == SurfacePairResult("unconfirmed", 0, 0)
    assert placed.find_placed_crossing(instances) == SurfacePairResult("incomplete", 0, 0, reason="triangle-budget")


def test_expired_soft_deadline_does_no_work():
    instances = [(_mesh(_A), _IDENTITY), (_mesh(_CROSS), _IDENTITY)]
    assert placed.find_placed_crossing(instances, deadline=monotonic() - 1) == SurfacePairResult(
        "incomplete", 0, 0, reason="deadline",
    )


@pytest.mark.parametrize("other", [_CROSS, _TOUCH], ids=["would-hit", "last-miss"])
def test_deadline_during_exact_test_withholds_hit_or_completion(monkeypatch, other):
    tick = 0
    exact = placed._crosses_latticed

    def classify_then_expire(a, b):
        nonlocal tick
        match = exact(a, b)
        tick = 1
        return match

    monkeypatch.setattr(placed, "monotonic", lambda: tick)
    monkeypatch.setattr(placed, "_crosses_latticed", classify_then_expire)
    instances = [(_mesh(_A), _IDENTITY), (_mesh(other), _IDENTITY)]
    assert placed.find_placed_crossing(instances, deadline=1) == SurfacePairResult(
        "incomplete", 1, 1, reason="deadline",
    )
