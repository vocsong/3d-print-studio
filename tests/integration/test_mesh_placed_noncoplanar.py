"""Synthetic checks of the exact noncoplanar contact cue between placed objects."""

from fractions import Fraction
from itertools import combinations, permutations, product
from math import lcm

import numpy as np
import pytest

from services.workers.geometry._core import Mesh
from services.workers.geometry._placed_noncoplanar import _noncoplanar_contact, find_placed_noncoplanar_contact
from services.workers.geometry._transverse import SurfacePairResult

_A = ((0, 0, 0), (4, 0, 0), (0, 4, 0))
_VERTEX = ((1, 1, 0), (0, 1, 1), (0, 1, 2))  # One vertex in A's open interior; B does not straddle A.
_TOUCH = ((5, 1, 0), (2, 1, -1), (4, 1, 1))  # On y=1, z=0 the strict chords meet only at x=3.
_EDGE_CHORD = ((1, 1, 0), (2, 1, 0), (1, 1, 2))  # B's supporting edge is inside A's open chord.
_EDGE_EDGE = ((1, 0, 0), (3, 0, 0), (2, 0, 1))  # B's supporting edge is contained in A's boundary edge.
_CROSS = ((2, 1, 0), (0, 1, -1), (2, 1, 1))  # Two strict chords overlap along [1, 2].
_GAP = ((5, 1, 0), (2, 1, -1), (5, 1, 1))  # Two strict chords miss despite overlapping boxes.


def _pose(linear=None, offset=(0, 0, 0)):
    pose = np.eye(4, dtype=np.float64)
    if linear is not None:
        pose[:3, :3] = linear
    pose[:3, 3] = offset
    return pose


_IDENTITY = _pose()


def _mesh(*faces):
    # Model stored binary32 corners widened to binary64, retaining even degenerate faces.
    vertices = np.asarray(faces, dtype=np.float32).reshape(-1, 3).astype(np.float64)
    return Mesh(vertices, np.arange(len(vertices), dtype=np.int32).reshape(-1, 3))


def _exact_face(mesh, pose):
    """Place the first face over Q using the stored values, not rounded world vertices."""
    rows = [tuple(map(Fraction, row)) for row in pose[:3].tolist()]
    corners = [tuple(map(Fraction, p)) for p in mesh.vertices[mesh.faces[0]].tolist()]
    return tuple(tuple(a * x + b * y + c * z + t for a, b, c, t in rows) for x, y, z in corners)


def _integer_pair(pair):
    # Use a common scale only to supply the predicate's Python-integer input, never in the oracle.
    scale = lcm(*(x.denominator for face in pair for corner in face for x in corner))
    return tuple(tuple(tuple(x.numerator * (scale // x.denominator) for x in p) for p in face) for face in pair)


def _nondegenerate(face):
    u, v = (tuple(x - y for x, y in zip(p, face[0], strict=True)) for p in face[1:])
    return any(u[i] * v[j] != u[j] * v[i] for i, j in combinations(range(3), 2))


def _reduce(rows):
    """Row-reduce the augmented system, pivoting only in the six weight columns."""
    pivots = []
    for col in range(6):
        rank = len(pivots)
        candidate = next((i for i in range(rank, len(rows)) if rows[i][col]), None)
        if candidate is None:
            continue
        rows[rank], rows[candidate] = rows[candidate], rows[rank]
        divisor = rows[rank][col]
        rows[rank] = [x / divisor for x in rows[rank]]
        for i, row in enumerate(rows):
            if i != rank and (factor := row[col]):
                rows[i] = [x - factor * y for x, y in zip(row, rows[rank], strict=True)]
        pivots.append(col)
    return pivots


def _barycentric_relation(a, b):
    """Independent Fraction oracle: simultaneous barycentric feasibility, not plane cuts."""
    a, b = (tuple(tuple(map(Fraction, p)) for p in face) for face in (a, b))
    if not (_nondegenerate(a) and _nondegenerate(b)):
        return "ignored"
    zero, one = Fraction(0), Fraction(1)
    # Three weights per face. Each triple sums to one, and the weighted 3D points must agree.
    rows = [[one, one, one, zero, zero, zero, one],
            [zero, zero, zero, one, one, one, one]]
    rows.extend([p[i] for p in a] + [-p[i] for p in b] + [zero] for i in range(3))
    pivots = _reduce(rows)
    if len(pivots) < 5:
        return "ignored"  # The two nondegenerate affine frames together fail to span 3D.
    free, = set(range(6)).difference(pivots)
    base, step = [zero] * 6, [zero] * 6
    step[free] = one
    for i, row in zip(pivots, rows, strict=True):
        base[i], step[i] = row[-1], -row[free]

    # The solution line meets a product of closed simplices. Each feasible extreme
    # has a varying weight equal to zero. Look for those weight vectors directly.
    extremes = set()
    for c, m in zip(base, step, strict=True):
        if m:
            t = -c / m
            weights = tuple(d + t * n for d, n in zip(base, step, strict=True))
            if all(w >= 0 for w in weights):
                extremes.add(weights)
    if not extremes:
        return "disjoint"
    if len(extremes) == 1:
        return "point"
    left, right = extremes
    # Both relative interiors meet iff the midpoint has all six weights positive.
    return "crossing" if all(x + y > 0 for x, y in zip(left, right, strict=True)) else "segment"


def _kind(relation):
    return relation if relation in ("point", "segment") else None


def _assert_predicate(a, b, relation):
    assert _noncoplanar_contact(a, b) == _noncoplanar_contact(b, a) == _kind(relation), (a, b, relation)


def _assert_search(instances, relation, *, steps=None):
    result = find_placed_noncoplanar_contact(instances)
    if steps is not None:
        assert (result.broad_steps, result.exact_tests) == (steps, steps)
    kind = _kind(relation)
    if kind is not None:
        assert result == SurfacePairResult("contact", 1, 1, (0, 1), contact_kind=kind)
    else:
        assert 0 <= result.exact_tests <= result.broad_steps <= 1
        assert result == SurfacePairResult("unconfirmed", result.broad_steps, result.exact_tests)


def _assert_placed_pair(instances, expected=None):
    exact = tuple(_exact_face(*instance) for instance in instances)
    relation = _barycentric_relation(*exact)
    if expected is not None:
        assert relation == expected, exact
    _assert_predicate(*_integer_pair(exact), relation)
    _assert_search(instances, relation)
    return relation


@pytest.mark.parametrize(("other", "relation", "steps"), [
    pytest.param(_VERTEX, "point", 1, id="vertex-in-open-triangle"),
    pytest.param(_TOUCH, "point", 1, id="two-strict-chord-endpoints"),
    pytest.param(_EDGE_CHORD, "segment", 1, id="one-supporting-edge"),
    pytest.param(_EDGE_EDGE, "segment", 1, id="contained-supporting-edges"),
    pytest.param(((4, 0, 0), (6, 0, 0), (5, 0, 1)), "point", 1, id="supporting-edges-meet-at-endpoint"),
    pytest.param(_CROSS, "crossing", 1, id="contained-interior-chord-is-crossing"),
    pytest.param(_GAP, "disjoint", 1, id="chord-gap-with-overlapping-boxes"),
    pytest.param(((1, 0, 0), (3, 0, 0), (1, 2, 0)), "ignored", 1, id="coplanar-area"),
    pytest.param(((1, 0, 0), (3, 0, 0), (2, -1, 0)), "ignored", 1, id="coplanar-boundary"),
    pytest.param(((0, 0, 1), (4, 0, 1), (0, 4, 1)), "ignored", 0, id="parallel-planes"),
    pytest.param(((1, 1, -1), (1, 1, 0), (1, 1, 1)), "ignored", 1, id="collinear-face"),
    pytest.param(((1, 1, 0), (1, 1, 0), (1, 1, 1)), "ignored", 1, id="repeated-vertex"),
])
def test_exact_relations_under_all_corner_and_operand_permutations(other, relation, steps):
    assert _barycentric_relation(_A, other) == relation
    for i, j in product(permutations(range(3)), repeat=2):
        _assert_predicate(tuple(_A[k] for k in i), tuple(other[k] for k in j), relation)
    pair = ((_mesh(_A), _IDENTITY), (_mesh(other), _IDENTITY))
    _assert_search(pair, relation, steps=steps)
    _assert_search(pair[::-1], relation, steps=steps)


def test_seeded_contacts_survive_shears_reflections_and_independent_local_frames():
    rng = np.random.default_rng(0xC105ED)
    cases = ((_VERTEX, "point"), (_TOUCH, "point"), (_EDGE_CHORD, "segment"), (_EDGE_EDGE, "segment"),
             (_CROSS, "crossing"), (_GAP, "disjoint"))
    for axis, (other, relation) in product(range(3), cases):
        # Invertible dyadic shear/scale. Cycle the world axis of the original common line.
        linear = np.triu(rng.integers(-4, 5, size=(3, 3))) / 4
        linear[np.diag_indices(3)] = rng.choice([-2, -1, 0.5, 1.5], size=3)
        pose = _pose(np.roll(linear, axis, axis=0), rng.integers(-32, 33, size=3) / 4)
        a = (_mesh(np.asarray(_A)[rng.permutation(3)]), pose)
        world_b = _exact_face(_mesh(np.asarray(other)[rng.permutation(3)]), pose)
        # Bake B in a different local frame, then place it using its own saved matrix.
        offset_b = rng.integers(-8, 9, size=3).tolist()
        local_b = tuple(tuple(x - t for x, t in zip(p, offset_b, strict=True)) for p in world_b)
        b = (_mesh(local_b), _pose(offset=offset_b))
        assert _exact_face(*b) == world_b
        _assert_placed_pair((a, b), relation)


def test_seeded_unstructured_pairs_match_the_fraction_oracle():
    rng = np.random.default_rng(0x1A771CE)
    seen = set()
    for _ in range(32):
        pair = tuple((_mesh(rng.integers(-12, 13, size=(3, 3)) / 7),
                      _pose(offset=rng.integers(-7, 8, size=3) / 10)) for _ in range(2))
        seen.add(_assert_placed_pair(pair))
    assert {"crossing", "disjoint"} <= seen


@pytest.mark.parametrize("source", ["local-float32", "affine-binary64"])
@pytest.mark.parametrize(("sign", "relation"), [(-1, "crossing"), (0, "point"), (1, "disjoint")],
                         ids=["crossing", "touch", "gap"])
def test_sub_ulp_gap_touch_and_crossing_have_identical_rounded_world_vertices(source, sign, relation):
    common = _pose(offset=(2.0**19, -2.0**18, 2.0**19))
    pose_b = common.copy()
    # The smallest binary32 step is 2**-149. The binary64 shear is even smaller
    # and moves only B's tip (its other vertices have x=0).
    scale = 2**149 if source == "local-float32" else 2**200
    delta = sign / scale
    x, y, z = _VERTEX[0]
    if source == "local-float32":
        z = delta
    else:
        pose_b[2, 0] = delta
    pair = ((_mesh(_A), common), (_mesh(((x, y, z), *_VERTEX[1:])), pose_b))
    rounded = [mesh.vertices[mesh.faces[0]] @ pose[:3, :3].T + pose[:3, 3] for mesh, pose in pair]
    np.testing.assert_array_equal(rounded, np.asarray((_A, _VERTEX)) + common[:3, 3])
    assert _barycentric_relation(*(face.tolist() for face in rounded)) == "point"
    a, b = (_exact_face(*instance) for instance in pair)
    assert (b[0][2] - a[0][2]) * scale == sign
    _assert_placed_pair(pair, relation)


@pytest.mark.parametrize(("da", "db", "relation"), [(0, -1, "disjoint"), (0, 0, "point"), (-1, 0, "crossing")],
                         ids=["gap", "touch", "crossing"])
def test_integer_comparison_of_chord_endpoints_that_round_equal(da, db, relation):
    n = 2**53
    ha, hb = n + da, n + db
    a = ((0, 0, 0), (1, 1, 0), (2, -ha, 0))
    b = ((3, 0, 0), (1, 0, 1), (2, 0, -hb))
    # By linear interpolation on the two sloped edges, b's left endpoint
    # minus a's right endpoint has cross-product numerator -1, 0, or +1.
    end_a, start_b = (1 + Fraction(1, h + 1) for h in (ha, hb))
    lhs = start_b.numerator * end_a.denominator
    rhs = end_a.numerator * start_b.denominator
    assert lhs - rhs == da - db
    assert float(end_a) == float(start_b) == 1.0 and float(lhs) == float(rhs)
    assert _barycentric_relation(a, b) == relation
    _assert_predicate(a, b, relation)


def test_same_object_contact_does_not_spend_budget_before_late_witness():
    a = np.asarray(_A)
    first = (_mesh(a + 16, a, a - 16, np.asarray(_VERTEX) - 16), _IDENTITY)
    pair = (first, (_mesh(np.asarray(_TOUCH) + 16, _CROSS), _IDENTITY))
    search = find_placed_noncoplanar_contact
    # In sweep order the same-object contact at -16 is ineligible, (1, 5) is a
    # transverse crossing, and (0, 4) is the late point in original face order.
    assert search(pair, max_broad_steps=1, max_exact_tests=2) == SurfacePairResult(
        "incomplete", 1, 1, reason="broad-budget",
    )
    assert search(pair, max_broad_steps=2, max_exact_tests=1) == SurfacePairResult(
        "incomplete", 2, 1, reason="exact-budget",
    )
    assert search(pair, max_broad_steps=2, max_exact_tests=2) == SurfacePairResult(
        "contact", 2, 2, (0, 4), contact_kind="point",
    )
    assert search((first, (_mesh(_CROSS), _IDENTITY)), max_broad_steps=1, max_exact_tests=1) == SurfacePairResult(
        "unconfirmed", 1, 1,
    )


def test_expired_deadline_does_no_work():
    pair = ((_mesh(_A), _IDENTITY), (_mesh(_VERTEX), _IDENTITY))
    assert find_placed_noncoplanar_contact(pair, deadline=-float("inf")) == SurfacePairResult(
        "incomplete", 0, 0, reason="deadline",
    )
