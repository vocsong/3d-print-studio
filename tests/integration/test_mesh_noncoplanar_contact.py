"""Synthetic, ordered STL meshes for the within-mesh noncoplanar contact cue."""

from itertools import combinations, permutations, product

import numpy as np
import pytest

from services.workers.geometry import _noncoplanar as noncoplanar
from services.workers.geometry import _transverse as transverse
from services.workers.geometry._core import Mesh, components, parse_stl, stl_bytes
from services.workers.geometry._placed_noncoplanar import find_placed_noncoplanar_contact
from services.workers.geometry._transverse import SurfacePairResult
from test_mesh_placed_noncoplanar import _barycentric_relation

_A = ((0, 0, 0), (4, 0, 0), (0, 4, 0))
_VERTEX = ((1, 1, 0), (0, 1, 1), (0, 1, 2))
_TOUCH = ((5, 1, 0), (2, 1, -1), (4, 1, 1))
_EDGE_CHORD = ((1, 1, 0), (2, 1, 0), (1, 1, 2))
_CROSS = ((2, 1, 0), (0, 1, -1), (2, 1, 1))
_GAP = ((5, 1, 0), (2, 1, -1), (5, 1, 1))
_COPLANAR = ((1, 0, 0), (3, 0, 0), (1, 2, 0))
_HINGE = (_A[1], _A[0], (0, 0, 2))
_CORNER = (_A[0], (-1, 0, 1), (0, -1, 1))
_CORNER_SEGMENT = (_A[1], _EDGE_CHORD[2], _EDGE_CHORD[1])
_TINY = float(np.nextafter(np.float32(0), np.float32(1)))


def _canonical(triangles):
    # Give every source corner a separate index; the production STL reader must
    # weld them without changing the source face order or corner winding.
    corners = np.asarray(triangles, dtype=np.float64)
    indices = np.arange(corners.size // 3).reshape(-1, 3)
    soup = Mesh.make(corners.reshape(-1, 3), indices, weld=False)
    mesh = parse_stl(stl_bytes(soup), "mm")
    np.testing.assert_array_equal(mesh.vertices[mesh.faces], corners)
    return mesh


def _search(mesh, **limits):
    return noncoplanar.find_noncoplanar_contact(mesh.vertices, mesh.faces, **limits)


def _pair_result(relation, steps=1):
    if relation in ("point", "segment"):
        return SurfacePairResult("contact", steps, steps, (0, 1), contact_kind=relation)
    return SurfacePairResult("unconfirmed", steps, steps)


def _boxes_overlap(a, b):
    return np.maximum(a.min(axis=0), b.min(axis=0)) <= np.minimum(a.max(axis=0), b.max(axis=0))


def _brute_force(mesh):
    """Enumerate tiny-mesh pairs, using Fraction feasibility rather than plane cuts."""
    corners = mesh.vertices[mesh.faces]
    points, welded = corners.tolist(), [set(face) for face in mesh.faces.tolist()]
    pairs = {}
    for i, j in combinations(range(len(welded)), 2):
        slabs = _boxes_overlap(corners[i], corners[j])
        eligible = welded[i].isdisjoint(welded[j])
        relation = _barycentric_relation(points[i], points[j]) if eligible else None
        kind = relation if relation in ("point", "segment") else None
        if kind:
            assert slabs.all(), (i, j, kind)
        pairs[i, j] = slabs, eligible, kind

    # Count all 1D overlaps rather than reproducing the production sweep windows.
    axis = min(range(3), key=lambda a: sum(int(slabs[a]) for slabs, _, _ in pairs.values()))
    low = corners[:, :, axis].min(axis=1)
    order = sorted(range(len(welded)), key=lambda i: (low[i], i))
    broad = exact = 0
    for first, second in combinations(order, 2):
        i, j = sorted((first, second))
        slabs, eligible, kind = pairs[i, j]
        broad += int(slabs[axis])
        if eligible and slabs.all():
            exact += 1
            if kind:
                return SurfacePairResult("contact", broad, exact, (i, j), contact_kind=kind)
    return SurfacePairResult("unconfirmed", broad, exact)


@pytest.mark.parametrize(("other", "relation"), [
    pytest.param(_VERTEX, "point", id="vertex-in-open-triangle"),
    pytest.param(((2, 0, 0), (1, -1, 1), (3, -1, 1)), "point", id="vertex-on-edge"),
    pytest.param(_TOUCH, "point", id="two-strict-chord-endpoints"),
    pytest.param(_EDGE_CHORD, "segment", id="support-edge-in-open-chord"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, 0, 1)), "segment", id="contained-supporting-edges"),
    pytest.param(_CROSS, "crossing", id="two-interior-chords-overlap"),
    pytest.param(_GAP, "disjoint", id="chord-gap-with-overlapping-boxes"),
    pytest.param(_COPLANAR, "ignored", id="coplanar-area"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, -1, 0)), "ignored", id="coplanar-boundary"),
    pytest.param(((0, 0, 1), (4, 0, 1), (0, 4, 1)), "ignored", id="parallel-planes"),
    pytest.param(((1, 1, -1), (1, 1, 0), (1, 1, 1)), "ignored", id="collinear-straddler"),
    pytest.param(((1, 1, 0), (1, 1, 0), (1, 1, 1)), "ignored", id="repeated-corner-in-one-face"),
])
def test_exact_relations_under_corner_and_face_permutations(other, relation):
    mesh = _canonical((_A, other))
    a, b = mesh.vertices[mesh.faces]
    assert _barycentric_relation(a.tolist(), b.tolist()) == relation
    assert set(mesh.faces[0]).isdisjoint(mesh.faces[1])
    expected = _pair_result(relation, int(_boxes_overlap(a, b).all()))
    for i, j in product(permutations(range(3)), repeat=2):
        ordered = (a[list(i)], b[list(j)])
        for pair in (ordered, ordered[::-1]):
            assert _search(_canonical(pair)) == expected, (i, j, pair)


@pytest.mark.parametrize("axes", [(2, 0, 1), (1, 2, 0), (0, 1, 2)], ids=["x", "y", "z"])
def test_box_boundary_equality_is_inclusive_on_every_axis(axes):
    # A's maximum z is B's minimum z. Put that equality on each axis in turn.
    mesh = _canonical(np.asarray((_A, _VERTEX))[:, :, axes])
    assert _search(mesh) == _pair_result("point")


@pytest.mark.parametrize("support", ["boundary-edge", "two-strict-chords"])
@pytest.mark.parametrize("sign", [-1, 0, 1], ids=["minus-subnormal", "zero", "plus-subnormal"])
def test_subnormal_offsets_with_overlapping_boxes(support, sign):
    lift = sign * _TINY
    # The common line is y=1, z=0. The nearby endpoints all round to x=3 in
    # binary64; the broad phase cannot distinguish these exact outcomes either.
    if support == "boundary-edge":
        a = (_A[0], (4, lift, 0), _A[2])  # Right endpoint is 12 / (4 - lift).
        b = ((3, 1, 0), (5, 1, 0), (2, 1, 2))
        relation = ("disjoint", "point", "segment")[sign + 1]
    else:
        a = _A
        b = ((3, 1, lift), (2, 1, 1), (6, 1, -1))  # Left endpoint moves toward x=2 or x=6.
        relation = ("crossing", "point", "disjoint")[sign + 1]
    mesh = _canonical((a, b))
    first, second = mesh.vertices[mesh.faces]
    assert _boxes_overlap(first, second).all()
    assert _barycentric_relation(first.tolist(), second.tolist()) == relation
    assert _search(mesh) == _pair_result(relation)


def test_folded_component_has_one_eligible_segment_at_f0_and_f1():
    a0, a1, _ = _A
    _, b1, b2 = _EDGE_CHORD
    # The verified §9.6 fixture: f:0--f:2--f:3--f:1 form one edge component.
    mesh = _canonical((_A, _EDGE_CHORD, (a0, a1, b2), (a1, b2, b1)))
    assert [group.tolist() for group in components(mesh.faces)] == [[0, 1, 2, 3]]
    welded = [set(face) for face in mesh.faces.tolist()]
    shared = {(i, j): len(welded[i] & welded[j]) for i, j in combinations(range(4), 2)}
    assert {pair for pair, count in shared.items() if count == 2} == {(0, 2), (2, 3), (1, 3)}
    assert [pair for pair, count in shared.items() if count == 0] == [(0, 1)]
    assert _barycentric_relation(*mesh.vertices[mesh.faces[:2]].tolist()) == "segment"
    # X wins the axis tie. f:0/f:2 spends the first broad step and no exact test.
    assert _search(mesh, max_broad_steps=1, max_exact_tests=1) == SurfacePairResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert _search(mesh, max_broad_steps=2, max_exact_tests=1) == SurfacePairResult(
        "contact", 2, 1, (0, 1), contact_kind="segment",
    )


@pytest.mark.parametrize(("other", "shared_count", "kind"), [
    pytest.param(_HINGE, 2, "segment", id="welded-edge"),
    pytest.param(_CORNER, 1, "point", id="welded-corner-across-components"),
    pytest.param(_CORNER_SEGMENT, 1, "segment", id="welded-corner-with-segment-beyond-it"),
])
def test_shared_welded_vertices_spend_broad_but_no_exact_step(other, shared_count, kind):
    mesh = _canonical((_A, other))
    assert len(set(mesh.faces[0]) & set(mesh.faces[1])) == shared_count
    assert len(components(mesh.faces)) == (1 if shared_count == 2 else 2)
    assert _barycentric_relation(*mesh.vertices[mesh.faces].tolist()) == kind
    assert _search(mesh, max_broad_steps=0, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 0, 0, reason="broad-budget",
    )
    assert _search(mesh, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult("unconfirmed", 1, 0)
    # Across distinct placed objects there is no same-mesh welding exclusion.
    pose = np.eye(4)
    instances = [(_canonical((face,)), pose) for face in (_A, other)]
    assert find_placed_noncoplanar_contact(instances) == _pair_result(kind)


def test_strict_crossing_still_tests_pairs_with_a_shared_welded_corner():
    mesh = _canonical((_A, (_A[0], (3, 3, -1), (3, 3, 1))))
    assert len(set(mesh.faces[0]) & set(mesh.faces[1])) == 1
    assert _barycentric_relation(*mesh.vertices[mesh.faces].tolist()) == "crossing"
    assert _search(mesh) == SurfacePairResult("unconfirmed", 1, 0)
    assert transverse.find_crossing(mesh.vertices, mesh.faces) == SurfacePairResult("crossing", 1, 1, (0, 1))


def test_first_witness_uses_axis_ties_stable_lows_and_original_face_ids():
    early_a, early_b = np.asarray((_A, _EDGE_CHORD)) + (0, 0, 16)
    late_a, late_b = np.asarray((_A, _VERTEX)) + (0, 16, 0)
    triangles = np.asarray((late_a, early_b, late_b, early_a, early_a[::-1]))
    # X has ten slab pairs; Y and Z have four in opposite block order. Y wins.
    # Face 3 skips its duplicate f:4, then hits f:1; the result sorts original IDs.
    assert _search(_canonical(triangles)) == SurfacePairResult("contact", 2, 1, (1, 3), contact_kind="segment")
    assert _search(_canonical(triangles[:, :, [0, 2, 1]])) == SurfacePairResult(
        "contact", 1, 1, (0, 2), contact_kind="point",
    )


def test_seeded_tiny_meshes_match_all_pairs_fraction_oracle():
    rng = np.random.default_rng(0x9606)
    kinds = set()
    for trial, other in enumerate((_VERTEX, _EDGE_CHORD, _CROSS, _GAP) * 6):
        noise = rng.integers(-6, 7, size=(1 + trial % 3, 3, 3)) / 2
        if trial % 3 == 0:
            noise += 32  # Include isolated controls as well as interleaved candidates.
        corners = np.concatenate((np.asarray((_A, other, _CORNER)), noise))
        axes = rng.permutation(3)
        scale = rng.choice((-2, 0.5, 1), size=3)
        corners = corners[:, :, axes] * scale + rng.integers(-16, 17, size=3)
        for order in (np.arange(len(corners)), rng.permutation(len(corners))):
            mesh = _canonical([corners[i, rng.permutation(3)] for i in order])
            expected = _brute_force(mesh)
            assert _search(mesh) == expected, (trial, order, mesh.vertices[mesh.faces])
            kinds.add(expected.contact_kind)
    assert kinds == {None, "point", "segment"}


def test_budgets_block_pending_work_but_allow_last_step_hit_and_completion():
    shared = np.asarray((_A, _HINGE)) + 16
    point = np.asarray((_A, _VERTEX)) + 32
    triangles = [_A, _CROSS, *shared, *point]
    mesh = _canonical(triangles)
    # A crossing, then a welding skip, then a point. Zero exact budget only
    # blocks an eligible pair; exhausting it doesn't block the welding skip.
    assert _search(mesh, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="exact-budget",
    )
    assert _search(mesh, max_broad_steps=2, max_exact_tests=2) == SurfacePairResult(
        "incomplete", 2, 1, reason="broad-budget",
    )
    assert _search(mesh, max_broad_steps=3, max_exact_tests=1) == SurfacePairResult(
        "incomplete", 3, 1, reason="exact-budget",
    )
    assert _search(mesh, max_broad_steps=3, max_exact_tests=2) == SurfacePairResult(
        "contact", 3, 2, (4, 5), contact_kind="point",
    )
    assert _search(_canonical(triangles[:4]), max_broad_steps=2, max_exact_tests=1) == SurfacePairResult(
        "unconfirmed", 2, 1,
    )


def test_other_axis_rejections_spend_only_broad_steps():
    block = np.asarray(_A) + np.asarray(((0, 0, 8), (0, 8, 0), (8, 0, 0)))[:, None, :]
    mesh = _canonical(np.concatenate((block, block + 32)))
    # One slab overlap per block on each axis, but no full box overlaps.
    assert _search(mesh, max_broad_steps=1, max_exact_tests=0) == SurfacePairResult(
        "incomplete", 1, 0, reason="broad-budget",
    )
    assert _search(mesh, max_broad_steps=2, max_exact_tests=0) == SurfacePairResult("unconfirmed", 2, 0)


def test_default_slab_cap_stops_at_60000_without_any_exact_candidates():
    # 50 rows/columns of 50 produce 61,250 slab pairs on either X or Y,
    # but no two boxes overlap on both axes.
    offsets = np.asarray([(8 * x, 8 * y, 0) for x, y in product(range(50), repeat=2)])
    mesh = _canonical(np.asarray(_A) + offsets[:, None, :])
    assert _search(mesh) == SurfacePairResult("incomplete", 60_000, 0, reason="broad-budget")


@pytest.mark.parametrize("count", [60_000, 60_001], ids=["at-face-cap", "above-face-cap"])
def test_face_cap_and_independent_default_exact_cap(count):
    # Two unwelded-to-each-other faces per isolated cell. Each cell produces one
    # 3D candidate (coplanar area), so the broad allowance could cover them all.
    cells = np.asarray((_A, _COPLANAR)) + 8 * np.arange((count + 1) // 2)[:, None, None, None]
    mesh = _canonical(cells.reshape(-1, 3, 3)[:count])
    assert len(mesh.faces) == count
    expected = (SurfacePairResult("incomplete", 12_001, 12_000, reason="exact-budget") if count == 60_000
                else SurfacePairResult("incomplete", 0, 0, reason="triangle-budget"))
    assert _search(mesh) == expected


@pytest.mark.parametrize(("keyword", "ceiling"), [("max_broad_steps", 60_000), ("max_exact_tests", 12_000)])
def test_explicit_budgets_must_be_within_their_own_ceilings(keyword, ceiling):
    mesh = _canonical((_A, _VERTEX))
    assert _search(mesh, **{keyword: ceiling}) == _pair_result("point")
    for invalid in (-1, ceiling + 1):
        with pytest.raises(ValueError, match="budgets"):
            _search(mesh, **{keyword: invalid})


def test_single_face_completes_without_pair_work():
    assert _search(_canonical((_A,)), max_broad_steps=0, max_exact_tests=0) == SurfacePairResult("unconfirmed", 0, 0)


def test_expired_deadline_does_no_work(monkeypatch):
    monkeypatch.setattr(transverse, "monotonic", lambda: 1)
    assert _search(_canonical((_A, _VERTEX)), deadline=1) == SurfacePairResult("incomplete", 0, 0, reason="deadline")


@pytest.mark.parametrize("other", [_VERTEX, _EDGE_CHORD, _CROSS], ids=["point", "segment", "miss"])
def test_expiry_inside_last_exact_test_prevents_a_hit_or_completion(monkeypatch, other):
    mesh = _canonical((_A, other))
    tick = 0
    classify = noncoplanar._noncoplanar_contact

    def classify_then_expire(a, b):
        nonlocal tick
        relation = classify(a, b)
        tick = 1
        return relation

    monkeypatch.setattr(transverse, "monotonic", lambda: tick)
    monkeypatch.setattr(noncoplanar, "_noncoplanar_contact", classify_then_expire)
    assert _search(mesh, max_broad_steps=1, max_exact_tests=1, deadline=1) == SurfacePairResult(
        "incomplete", 1, 1, reason="deadline",
    )


@pytest.mark.parametrize("invalid", [np.nextafter(1.0, 2.0), float("inf"), float("nan")],
                         ids=["not-float32", "infinity", "nan"])
def test_noncanonical_referenced_corners_are_not_rounded_into_a_result(invalid):
    mesh = _canonical((_A, _VERTEX))
    vertices = mesh.vertices.copy()
    vertices[mesh.faces[1, 0], 0] = invalid
    with pytest.raises(ValueError, match="finite local float32"):
        noncoplanar.find_noncoplanar_contact(vertices, mesh.faces)
