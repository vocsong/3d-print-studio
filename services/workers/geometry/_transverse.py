"""Exact transverse crossings and shared bounded surface-pair search for canonical STL."""

from collections.abc import Callable
from dataclasses import dataclass
from math import isnan
from operator import index
from time import monotonic
from typing import Literal

import numpy as np

from ..mesh_review_limits import MAX_CROSSING_SLAB_STEPS as MAX_BROAD_STEPS
from ..mesh_review_limits import MAX_CROSSING_TESTS as MAX_EXACT_TESTS
from ..mesh_review_limits import MAX_TRIANGLES

# Even a binary32 subnormal is an integer multiple of 2**-149. Scaling a stored
# corner by 2**149 is exact and finite in binary64, including at both extremes of binary32.
_LATTICE_SCALE = 2.0**149

_Point = tuple[int, int, int]
_Triangle = tuple[_Point, ...]
_Ratio = tuple[int, int]  # Numerator, strictly positive denominator.
_Limit = Literal["triangle-budget", "broad-budget", "exact-budget", "deadline"]
_Hit = Literal["crossing", "overlap", "contact"]
_ContactKind = Literal["point", "segment"]


@dataclass(frozen=True, slots=True)
class SurfacePairResult:
    state: _Hit | Literal["unconfirmed", "incomplete"]
    broad_steps: int
    exact_tests: int
    triangles: tuple[int, int] | None = None
    reason: _Limit | None = None
    contact_kind: _ContactKind | None = None


CrossingResult = SurfacePairResult


def _lattice(corners: np.ndarray) -> _Triangle:
    scale = _LATTICE_SCALE
    return tuple((int(x * scale), int(y * scale), int(z * scale)) for x, y, z in corners.tolist())


def _sub(a: _Point, b: _Point) -> _Point:
    return a[0] - b[0], a[1] - b[1], a[2] - b[2]


def _cross(a: _Point, b: _Point) -> _Point:
    return a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]


def _dot(a: _Point, b: _Point) -> int:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _sides(triangle: _Triangle, normal: _Point, origin: _Point) -> tuple[int, ...]:
    offset = _dot(normal, origin)
    return tuple(_dot(normal, p) - offset for p in triangle)


def _less(a: _Ratio, b: _Ratio) -> bool:
    return a[0] * b[1] < b[0] * a[1]


def _chord(triangle: _Triangle, sides: tuple[int, ...], axis: int) -> tuple[_Ratio, _Ratio]:
    # Strict straddling gives exactly two boundary points: either two edge interiors,
    # or one in-plane corner and one opposite edge interior. Don't discard a shared corner.
    ends: list[_Ratio] = []
    for i, si in enumerate(sides):
        x = triangle[i][axis]
        if si == 0:
            ends.append((x, 1))
        j = (i + 1) % 3
        sj = sides[j]
        if si < 0 < sj or sj < 0 < si:
            wi, wj = abs(sj), abs(si)
            ends.append((wi * x + wj * triangle[j][axis], wi + wj))
    a, b = ends
    return (a, b) if _less(a, b) else (b, a)


def _crosses(first: np.ndarray, second: np.ndarray) -> bool:
    return _crosses_latticed(_lattice(first), _lattice(second))


def _crosses_latticed(a: _Triangle, b: _Triangle) -> bool:
    """Test two triangles represented on the same integer lattice."""
    na = _cross(_sub(a[1], a[0]), _sub(a[2], a[0]))
    sb = _sides(b, na, a[0])
    if not min(sb) < 0 < max(sb):
        return False
    nb = _cross(_sub(b[1], b[0]), _sub(b[2], b[0]))
    sa = _sides(a, nb, b[0])
    if not min(sa) < 0 < max(sa):
        return False

    # Both strict straddles imply nonzero normals and nonparallel planes. A nonzero
    # component of the line direction gives an injective projection of both chords.
    direction = _cross(na, nb)
    axis = 0 if direction[0] else 1 if direction[1] else 2
    alo, ahi = _chord(a, sa, axis)
    blo, bhi = _chord(b, sb, axis)
    return _less(alo, bhi) and _less(blo, ahi)


def _sweep_windows(
    lo: np.ndarray, hi: np.ndarray, *, group_ids: np.ndarray | None = None,
) -> tuple[int, np.ndarray, np.ndarray]:
    # Pick the axis with the fewest 1D overlap pairs; ties use axis order, then
    # original face order. Count window lengths without making any pair list.
    first_later = np.arange(1, len(lo) + 1)
    best_count = len(lo)**2 + 1
    groups = np.unique(group_ids) if group_ids is not None else ()
    for axis in range(3):
        order = np.argsort(lo[:, axis], kind="stable")
        stops = np.searchsorted(lo[order, axis], hi[order, axis], side="right")
        count = int((stops - first_later).sum())
        if group_ids is not None:
            labels = group_ids[order]
            for group in groups:
                positions = np.flatnonzero(labels == group)
                # Convert the exclusive stops to within-group ranks, then
                # subtract the number of same-group pairs in these windows.
                within = np.searchsorted(positions, stops[positions])
                count -= int((within - first_later[:len(positions)]).sum())
        if count < best_count:
            best_count, sweep_axis, best_order, best_stops = count, axis, order, stops
            if not count:
                break
    return sweep_axis, best_order, best_stops


def find_crossing(
    vertices: np.ndarray,
    faces: np.ndarray,
    *,
    max_broad_steps: int = MAX_BROAD_STEPS,
    max_exact_tests: int = MAX_EXACT_TESTS,
    deadline: float | None = None,
) -> CrossingResult:
    """Search ordered, local STL faces (e.g. ``mesh.vertices, mesh.faces``).

    Referenced coordinates must be finite stored float32 values, possibly losslessly
    widened. Invalid inputs raise ValueError; no rounding or placement is applied.
    ``deadline`` is an optional absolute time.monotonic() cutoff. Pass remaining
    budgets and the same deadline to subsequent calls to bound work across a plate.

    Each swept-axis overlap spends one broad step, even when a different axis rejects
    it. Each full AABB overlap tested spends one exact test. Setup uses O(n) scratch
    and O(n log n) time; the sweep never materializes candidate pairs.
    A hit is the first witness in sweep order, with original zero-based face indices
    in increasing order. Unconfirmed means a completed search for this cue alone;
    incomplete means work remained or the time cutoff passed. Neither certifies a mesh.
    """
    return _find_pair(vertices, faces, _crosses, "crossing", max_broad_steps=max_broad_steps,
                      max_exact_tests=max_exact_tests, caps=(MAX_BROAD_STEPS, MAX_EXACT_TESTS), deadline=deadline)


def _find_pair(
    vertices: np.ndarray,
    faces: np.ndarray,
    predicate: Callable[[np.ndarray, np.ndarray], bool | _ContactKind | None],
    hit: _Hit,
    *,
    max_broad_steps: int,
    max_exact_tests: int,
    caps: tuple[int, int],
    deadline: float | None,
    component_ids: np.ndarray | None = None,
    exclude_shared_vertices: bool = False,
) -> SurfacePairResult:
    broad_limit, exact_limit = index(max_broad_steps), index(max_exact_tests)
    if not (0 <= broad_limit <= caps[0] and 0 <= exact_limit <= caps[1]):
        raise ValueError("Surface search budgets must be within the helper's limits")
    if deadline is not None and isnan(deadline):
        raise ValueError("Invalid surface search deadline")
    if (vertices.ndim != 2 or vertices.shape[1] != 3 or vertices.dtype.kind != "f"
            or faces.ndim != 2 or faces.shape[1] != 3 or faces.dtype.kind not in "iu"):
        raise ValueError("Expected floating-point vertices and indexed triangular faces")
    if (hit == "contact" and not exclude_shared_vertices or component_ids is not None) and (
            not isinstance(component_ids, np.ndarray) or component_ids.shape != (len(faces),) or component_ids.dtype.kind not in "iu"):
        raise ValueError("Expected one integer component ID per face")

    broad_steps = exact_tests = 0

    def expired() -> bool:
        return deadline is not None and monotonic() >= deadline

    def incomplete(reason: _Limit) -> SurfacePairResult:
        return SurfacePairResult("incomplete", broad_steps, exact_tests, reason=reason)

    if expired():
        return incomplete("deadline")
    if len(faces) > MAX_TRIANGLES:
        return incomplete("triangle-budget")
    if len(faces) and (int(faces.min()) < 0 or int(faces.max()) >= len(vertices)):
        raise ValueError("Face references a missing vertex")
    if component_ids is not None and len(component_ids) and int(component_ids.min()) < 0:
        raise ValueError("Component IDs must be nonnegative")
    corners = vertices[faces]
    with np.errstate(over="ignore", under="ignore", invalid="ignore"):
        stored = corners.astype(np.float32, copy=False)
    if not np.isfinite(stored).all() or not np.array_equal(corners, stored):
        raise ValueError("Expected finite local float32 corners")
    if expired():
        return incomplete("deadline")

    lo, hi = stored.min(axis=1), stored.max(axis=1)
    axis, order, stops = _sweep_windows(lo, hi)
    others = [i for i in range(3) if i != axis]
    lo0, lo1 = lo[order][:, others].T.tolist()
    hi0, hi1 = hi[order][:, others].T.tolist()
    originals = order.tolist()
    components = component_ids[order].tolist() if component_ids is not None else None
    welded_indices = faces.tolist() if exclude_shared_vertices else None
    for i, stop in enumerate(stops.tolist()):
        for j in range(i + 1, stop):
            if expired():
                return incomplete("deadline")
            if broad_steps == broad_limit:
                return incomplete("broad-budget")
            broad_steps += 1
            if hi0[i] < lo0[j] or hi0[j] < lo0[i] or hi1[i] < lo1[j] or hi1[j] < lo1[i]:
                continue
            if components is not None and components[i] == components[j]:
                continue
            a, b = originals[i], originals[j]
            if welded_indices is not None:
                first, second = welded_indices[a], welded_indices[b]
                # Ordinary edge and corner joins are intentionally outside this search.
                if first[0] in second or first[1] in second or first[2] in second:
                    continue
            if exact_tests == exact_limit:
                return incomplete("exact-budget")
            exact_tests += 1
            match = predicate(stored[a], stored[b])
            if match:
                if expired():
                    return incomplete("deadline")
                kind = match if isinstance(match, str) else None
                return SurfacePairResult(hit, broad_steps, exact_tests, (min(a, b), max(a, b)), contact_kind=kind)
    if expired():
        return incomplete("deadline")
    return SurfacePairResult("unconfirmed", broad_steps, exact_tests)
