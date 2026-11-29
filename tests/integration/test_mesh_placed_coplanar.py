"""Synthetic triangles for the positive-only coplanar cue between placed objects."""

from fractions import Fraction
from itertools import combinations, product
from time import monotonic

import numpy as np
import pytest

from services.workers.geometry._core import Mesh
from services.workers.geometry._placed_coplanar import find_placed_coplanar
from services.workers.geometry._transverse import SurfacePairResult

_A = ((0, 0, 0), (4, 0, 0), (0, 4, 0))
_AREA = ((-1, 2, 0), (2, -1, 0), (3, 3, 0))  # Neither triangle contains a corner of the other.
_POINT = ((2, 0, 0), (1, -2, 0), (3, -2, 0))
_END = ((-2, 0, 0), (0, 0, 0), (-1, -2, 0))  # Collinear supports meet at one endpoint.
_SEGMENT = ((-1, 0, 0), (2, 0, 0), (1, -2, 0))
_GAP = ((1, 4, 0), (4, 1, 0), (4, 4, 0))  # x + y >= 5, with overlapping AABBs.
_HINGE = ((1, 0, 0), (3, 0, 0), (2, -2, 1))
_DEGENERATE = ((1, 0, 0), (2, 0, 0), (3, 0, 0))
_HIT_RELATIONS = ("area", "point", "segment")


def _pose(linear=None, offset=(0, 0, 0)):
    transform = np.eye(4, dtype=np.float64)
    if linear is not None:
        transform[:3, :3] = linear
    transform[:3, 3] = offset
    return transform


_IDENTITY = _pose()


def _mesh(*triangles):
    # Stored binary32 corners, losslessly widened as in Mesh.make. Use indexed
    # arrays directly to retain degenerate faces without importing any STL data.
    vertices = np.asarray(triangles, dtype=np.float32).reshape(-1, 3).astype(np.float64)
    faces = np.arange(len(vertices), dtype=np.int32).reshape(-1, 3)
    return Mesh(vertices, faces)


def _rational_row(row):
    return tuple(Fraction(float(value)) for value in row)


def _exact_faces(mesh, transform):
    """Multiply the saved affine coefficients and stored corners over Q."""
    rows = tuple(map(_rational_row, transform[:3]))

    def world(corner):
        p = _rational_row(corner)
        return tuple(row[3] + sum(a * x for a, x in zip(row[:3], p, strict=True)) for row in rows)

    return tuple(tuple(map(world, face)) for face in mesh.vertices[mesh.faces])


def _rounded_face(mesh, transform):
    # Deliberately wrong authority, used only to show what a rounded-world shortcut loses.
    world = mesh.vertices @ transform[:3, :3].T + transform[:3, 3]
    return tuple(map(_rational_row, world[mesh.faces[0]]))


def _difference(a, b):
    return tuple(x - y for x, y in zip(a, b, strict=True))


def _edges(polygon):
    return zip(polygon, (*polygon[1:], polygon[0]), strict=True)


def _twice_area(polygon):
    return sum(p[0] * q[1] - p[1] * q[0] for p, q in _edges(polygon))


def _relation(a, b):
    """Reconstruct B in A's barycentric chart and clip it to the unit simplex."""
    u, v = (_difference(p, a[0]) for p in a[1:])
    for i, j in combinations(range(3), 2):
        det = u[i] * v[j] - u[j] * v[i]
        if det:
            break
    else:
        return "degenerate"

    k = 3 - i - j
    polygon = []
    for p in b:
        w = _difference(p, a[0])
        s = (w[i] * v[j] - w[j] * v[i]) / det
        t = (u[i] * w[j] - u[j] * w[i]) / det
        if w[k] != s * u[k] + t * v[k]:
            return "off-plane"
        polygon.append((s, t))
    if not _twice_area(polygon):
        return "degenerate"

    # Sutherland-Hodgman clipping with closed half-planes, not a separating-axis test.
    for distance in (lambda p: p[0], lambda p: p[1], lambda p: 1 - p[0] - p[1]):
        clipped = []
        for p, q in _edges(polygon):
            dp, dq = distance(p), distance(q)
            if dp < 0 < dq or dq < 0 < dp:
                t = dp / (dp - dq)
                clipped.append(tuple(x + t * (y - x) for x, y in zip(p, q, strict=True)))
            if dq >= 0:
                clipped.append(q)
        if not clipped:
            return "gap"
        polygon = clipped
    if _twice_area(polygon):
        return "area"
    return "point" if len(set(polygon)) == 1 else "segment"


def _oracle_witnesses(instances):
    faces = [(owner, face) for owner, instance in enumerate(instances) for face in _exact_faces(*instance)]
    return {(i, j): relation for (i, (owner_a, a)), (j, (owner_b, b)) in combinations(enumerate(faces), 2)
            if owner_a != owner_b and (relation := _relation(a, b)) in _HIT_RELATIONS}


def _hit(relation, broad, exact, faces):
    if relation == "area":
        return SurfacePairResult("overlap", broad, exact, faces)
    return SurfacePairResult("contact", broad, exact, faces, contact_kind=relation)


def _assert_pair(pair, relation, *, miss_work=(1, 1)):
    a, b = (_exact_faces(*instance)[0] for instance in pair)
    assert _relation(a, b) == _relation(b, a) == relation
    for ordered in (pair, pair[::-1]):
        result = find_placed_coplanar(ordered)
        if relation in _HIT_RELATIONS:
            assert result == _hit(relation, 1, 1, (0, 1))
        else:
            # A sub-ULP gap may survive conservative broad bounds; it may not become a hit.
            if miss_work is None:
                assert 0 <= result.exact_tests <= result.broad_steps <= 1
                work = result.broad_steps, result.exact_tests
            else:
                work = miss_work
            assert result == SurfacePairResult("unconfirmed", *work)


@pytest.mark.parametrize(("other", "relation"), [
    pytest.param(_AREA, "area", id="area-without-contained-corners"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, 1, 0)), "area", id="shared-support-with-area"),
    pytest.param(_POINT, "point", id="vertex-on-edge"),
    pytest.param(_END, "point", id="collinear-support-endpoint"),
    pytest.param(_SEGMENT, "segment", id="partial-edge"),
    pytest.param(_GAP, "gap", id="coplanar-gap-inside-box"),
    pytest.param(_HINGE, "off-plane", id="off-plane-hinge"),
    pytest.param(((1, -1, -1), (1, 3, -1), (1, 1, 1)), "off-plane", id="transverse-interior"),
    pytest.param(_DEGENERATE, "degenerate", id="collinear-face-on-edge"),
])
def test_exact_relations_with_winding_and_operand_changes(other, relation):
    # Change both the starting corner and the winding of either triangle.
    orders = ((0, 1, 2), (1, 2, 0), (2, 1, 0))
    a, b = np.asarray(_A), np.asarray(other)
    first = [(_mesh(a[list(order)]), _IDENTITY) for order in orders]
    second = [(_mesh(b[list(order)]), _IDENTITY) for order in orders]
    for pair in product(first, second):
        _assert_pair(pair, relation)


@pytest.mark.parametrize(("other", "relation"), [(_AREA, "area"), (_POINT, "point"), (_SEGMENT, "segment")],
                         ids=["area", "point", "segment"])
def test_mirrored_sheared_pose_meets_an_independently_rebased_mesh(other, relation):
    # A's pose reflects, shears and scales XY into YZ. Bake B by the Fraction
    # oracle, then store it in a different local basis with its own placement.
    pose_a = _pose(((0, 0, 0.75), (-2, 0.5, 0.25), (0.25, 1.5, -0.25)), (16, -4, 8))
    world, = _exact_faces(_mesh(other), pose_a)
    local_b = tuple((z - 4, x - 12, y + 10) for x, y, z in world)
    pose_b = _pose(((0, 1, 0), (0, 0, 1), (1, 0, 0)), (12, -10, 4))
    pair = ((_mesh(_A), pose_a), (_mesh(local_b), pose_b))
    assert _exact_faces(*pair[1]) == (world,)
    _assert_pair(pair, relation)


@pytest.mark.parametrize(("dy", "relation"), [(-2.0**-52, "gap"), (0, "point"), (2.0**-52, "area")],
                         ids=["gap", "touch", "sliver"])
def test_common_translation_hides_sub_ulp_gap_touch_and_area_in_rounded_world(dy, relation):
    offset = (2.0**19, -2.0**18, 2.0**19)
    common = _pose(offset=offset)
    a, b = (_mesh(np.asarray(face) + (0, 0, 1)) for face in (_A, _POINT))
    # At local z=1, a saved y-from-z shear moves B by dy despite the large world offset.
    linear = np.eye(3)
    linear[1, 2] = dy
    pair = ((a, common), (b, _pose(linear, offset)))
    assert _rounded_face(*pair[1]) == _rounded_face(b, common)
    assert _relation(*(_rounded_face(*instance) for instance in pair)) == "point"
    _assert_pair(pair, relation, miss_work=None)


@pytest.mark.parametrize(("factor", "x_units", "relation", "rounded"), [
    pytest.param(5, 19, "area", "gap", id="rounded-box-would-prune-a-sliver"),
    pytest.param(7, 29, "gap", "area", id="rounded-placement-would-invent-area"),
])
def test_product_cancellation_does_not_drop_or_invent_a_coplanar_witness(factor, x_units, relation, rounded):
    # Exact A's right edge is at 20 or 28 units of 2**-38; rounding the product
    # before subtracting large instead puts it at 16 or 32 units.
    large = factor * 2**16
    a = _mesh(((large - 2, 0, 0), (large, -1, 0), (large, 1, 0)))
    b = _mesh(((0, -1, 0), (0, 1, 0), (1, 0, 0)))
    pair = ((a, _pose(np.diag([1 + 2.0**-52, 1, 1]), (-large, 0, 0))),
            (b, _pose(offset=(x_units * 2.0**-38, 0, 0))))
    rounded_a, rounded_b = (_rounded_face(*instance) for instance in pair)
    assert (max(p[0] for p in rounded_a) < min(p[0] for p in rounded_b)) == (rounded == "gap")
    assert _relation(rounded_a, rounded_b) == rounded
    _assert_pair(pair, relation, miss_work=None)


def test_sub_ulp_tilt_is_not_coplanar_even_with_overlapping_boxes():
    offset = (2.0**19, -2.0**18, 2.0**19)
    common = _pose(offset=offset)
    # B's x values straddle 0, so its exact world Z box still includes A's plane.
    tilt = np.eye(3)
    tilt[2, 0] = 2.0**-52
    a, b = _mesh(_A), _mesh(_AREA)
    pair = ((a, common), (b, _pose(tilt, offset)))
    assert _rounded_face(*pair[1]) == _rounded_face(b, common)
    assert _relation(*(_rounded_face(*instance) for instance in pair)) == "area"
    _assert_pair(pair, "off-plane")


def test_binary32_subnormal_corner_distinguishes_sliver_and_gap():
    a = (_mesh(_A), _IDENTITY)
    for delta, expected in ((-2.0**-149, "area"), (0, "point"), (2.0**-149, "gap")):
        b = (_mesh(((4, delta, 0), (3, 2, 0), (5, 2, 0))), _IDENTITY)
        _assert_pair((a, b), expected)


def test_reused_indexed_mesh_is_searched_by_instance_not_resource_identity():
    vertices = np.asarray([(99, 99, 99), _A[2], _A[0], _A[1]], dtype=np.float32)
    mesh = Mesh(vertices, np.array([[2, 3, 1]], dtype=np.int32))
    a = (mesh, _IDENTITY)
    for transform, relation, miss_work in (
        (_IDENTITY, "area", None),
        (_pose(offset=(4, 0, 0)), "point", None),
        (_pose(np.diag([1, -1, 1])), "segment", None),
        (_pose(offset=(8, 8, 0)), "gap", (0, 0)),
        (_pose(offset=(8, 8, 8)), "off-plane", (0, 0)),
    ):
        _assert_pair((a, (mesh, transform)), relation, miss_work=miss_work)


@pytest.mark.parametrize(("filler_x", "relation", "face_ids"), [
    pytest.param(128, "point", (1, 7), id="xyz-tie-contact-before-area"),
    pytest.param(0, "area", (0, 5), id="yz-tie-area-before-contact"),
])
def test_earliest_witness_uses_axis_and_face_ties(filler_x, relation, face_ids):
    a = np.asarray(_A)
    early, middle, late = (0, 64, 32), (32, 32, 0), (64, 0, 16)
    instances = (
        (_mesh(a + late, a + early, a * (2, 1, 1) + early, a + middle), _IDENTITY),
        (_mesh(a + (filler_x, 128, 128)), _IDENTITY),
        (_mesh(np.asarray(_AREA) + late, np.asarray(_SEGMENT) + middle, np.asarray(_END) + early), _IDENTITY),
    )
    assert _oracle_witnesses(instances) == {(0, 5): "area", (1, 7): "point", (2, 7): "point", (3, 6): "segment"}
    # X/Y/Z have four cross-object slab pairs apiece, so X wins unless the filler
    # adds three X-only pairs. Then Y wins over Z (which would yield a segment).
    # On X, face 7 starts before its partners 1 and 2, whose lows tie. It pairs
    # with 1 first, and the reported IDs are sorted in original face order.
    assert find_placed_coplanar(instances) == _hit(relation, 1, 1, face_ids)


def test_same_object_pairs_neither_win_nor_spend_work():
    a = np.asarray(_A)
    first = (_mesh(*([a - 32] * 64), a), _IDENTITY)
    assert find_placed_coplanar([first], max_broad_steps=0, max_exact_tests=0) == SurfacePairResult("unconfirmed", 0, 0)
    assert find_placed_coplanar([first, (_mesh(_SEGMENT), _IDENTITY)], max_broad_steps=1, max_exact_tests=1) == (
        SurfacePairResult("contact", 1, 1, (64, 65), contact_kind="segment")
    )


def _slab_only_instances(repeats=1):
    a = np.asarray(_A)
    blocks = [[a, a + 8], [a + (0, 8, 8), a + (8, 0, 0)]]
    return tuple((_mesh(*np.repeat(faces, repeats, axis=0)), _IDENTITY) for faces in blocks)


def test_broad_budget_counts_slab_pairs_before_other_axis_rejection():
    # Two cross-object slab pairs on every axis, but no full box hits.
    pair = _slab_only_instances()
    assert find_placed_coplanar(pair, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert find_placed_coplanar(pair, max_broad_steps=2, max_exact_tests=0) == SurfacePairResult("unconfirmed", 2, 0)
    # 2 * 174**2 slab pairs exceed the default, still with no exact work.
    assert find_placed_coplanar(_slab_only_instances(174)) == SurfacePairResult(
        "incomplete", 60_000, 0, reason="broad-budget",
    )


def test_pending_work_stops_at_cap_but_the_last_allowed_test_can_confirm_or_complete():
    def blocks(others):
        return tuple((_mesh(*(np.asarray(t) + 16 * i for i, t in enumerate(faces))), _IDENTITY)
                     for faces in ((_A,) * len(others), others))

    misses = (_GAP, _HINGE, _DEGENERATE)
    instances = blocks((*misses, _END))
    assert _oracle_witnesses(instances) == {(3, 7): "point"}
    # All four full boxes count, including the endpoint whose intervals merely touch.
    assert find_placed_coplanar(instances, max_broad_steps=3, max_exact_tests=4) == SurfacePairResult(
        "incomplete", 3, 3, reason="broad-budget",
    )
    assert find_placed_coplanar(instances, max_broad_steps=4, max_exact_tests=3) == SurfacePairResult(
        "incomplete", 4, 3, reason="exact-budget",
    )
    assert find_placed_coplanar(instances, max_broad_steps=4, max_exact_tests=4) == SurfacePairResult(
        "contact", 4, 4, (3, 7), contact_kind="point",
    )
    assert find_placed_coplanar(blocks(misses), max_broad_steps=3, max_exact_tests=3) == SurfacePairResult(
        "unconfirmed", 3, 3,
    )


def test_default_exact_budget_stops_in_dense_overlapping_boxes_without_a_witness():
    offsets = np.arange(110)[:, None, None] / 128
    a = np.asarray(_A) + offsets * (0, 1, 0)
    b = np.asarray(_GAP) + offsets * (1, 0, 0)
    # All 12,100 different-object AABBs overlap inclusively; A has x+y < 5
    # everywhere, while B has x+y >= 5 even after the per-face offsets.
    instances = ((_mesh(*a), _IDENTITY), (_mesh(*b), _IDENTITY))
    assert find_placed_coplanar(instances) == SurfacePairResult("incomplete", 12_001, 12_000, reason="exact-budget")


def test_work_overrides_accept_their_ceiling_and_reject_out_of_range_values():
    instances = ((_mesh(_A), _IDENTITY), (_mesh(_POINT), _IDENTITY))
    for keyword, ceiling in (("max_broad_steps", 60_000), ("max_exact_tests", 12_000)):
        assert find_placed_coplanar(instances, **{keyword: ceiling}) == SurfacePairResult(
            "contact", 1, 1, (0, 1), contact_kind="point",
        )
        for invalid in (-1, ceiling + 1):
            with pytest.raises(ValueError):
                find_placed_coplanar(instances, **{keyword: invalid})


def test_triangle_cap_charges_faces_of_each_placement_of_a_shared_mesh():
    one = _mesh(_A)
    half = Mesh(one.vertices, np.broadcast_to(one.faces, (30_000, 3)))
    at_cap = [(half, _IDENTITY), (half, _pose(offset=(8, 8, 8)))]
    assert find_placed_coplanar(at_cap, max_broad_steps=0, max_exact_tests=0) == SurfacePairResult("unconfirmed", 0, 0)
    assert find_placed_coplanar([*at_cap, (one, _pose(offset=(16, 16, 16)))]) == SurfacePairResult(
        "incomplete", 0, 0, reason="triangle-budget",
    )


def test_object_cap_charges_instances_not_unique_meshes():
    mesh = _mesh(_A)
    instances = [(mesh, _pose(offset=(8 * i,) * 3)) for i in range(17)]
    assert find_placed_coplanar(instances[:16]) == SurfacePairResult("unconfirmed", 0, 0)
    assert find_placed_coplanar(instances) == SurfacePairResult("incomplete", 0, 0, reason="triangle-budget")


def test_expired_deadline_does_no_work():
    instances = ((_mesh(_A), _IDENTITY), (_mesh(_AREA), _IDENTITY))
    assert find_placed_coplanar(instances, deadline=monotonic() - 1) == SurfacePairResult(
        "incomplete", 0, 0, reason="deadline",
    )
