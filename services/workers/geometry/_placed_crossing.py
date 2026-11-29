"""Bounded exact transverse crossings between separate placed mesh instances."""

from collections.abc import Callable, Iterator, Sequence
from functools import lru_cache
from math import isnan
from operator import index
from time import monotonic
from typing import Literal

import numpy as np

from ..mesh_review_limits import MAX_OBJECTS, MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS, MAX_TRIANGLES
from ._core import Mesh
from ._transverse import (
    SurfacePairResult, _ContactKind, _LATTICE_SCALE, _Limit, _Triangle, _crosses_latticed, _lattice, _sweep_windows,
)

_IntAffine = tuple[tuple[int, int, int, int], ...]
_PlacedRelation = Literal['crossing', 'overlap'] | _ContactKind


def _stored_corners(mesh: Mesh) -> np.ndarray:
    vertices, faces = mesh.vertices, mesh.faces
    if (vertices.ndim != 2 or vertices.shape[1] != 3 or vertices.dtype.kind != "f"
            or faces.ndim != 2 or faces.shape[1] != 3 or faces.dtype.kind not in "iu"):
        raise ValueError("Expected floating-point vertices and indexed triangular faces")
    if len(faces) and (int(faces.min()) < 0 or int(faces.max()) >= len(vertices)):
        raise ValueError("Face references a missing vertex")
    corners = vertices[faces]
    with np.errstate(over="ignore", under="ignore", invalid="ignore"):
        stored = corners.astype(np.float32, copy=False)
    if not np.isfinite(stored).all() or not np.array_equal(corners, stored):
        raise ValueError("Expected finite local float32 corners")
    return stored


def _placed_bounds(corners: np.ndarray, transform: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    lo, hi = np.empty((len(corners), 3)), np.empty((len(corners), 3))
    # Each rounded product and interval-endpoint sum encloses the exact value
    # after widening one representable step outward, including at underflow.
    # Skipping zero terms and adding the first term to zero need no rounding.
    with np.errstate(over="ignore", under="ignore"):
        for axis, row in enumerate(transform[:3].tolist()):
            low = high = np.broadcast_to(row[3], corners.shape[:2])
            add = row[3] != 0
            for local_axis, coefficient in enumerate(row[:3]):
                if coefficient == 0:
                    continue
                product = np.multiply(corners[..., local_axis], coefficient, dtype=np.float64)
                if abs(coefficient) == 1:
                    a = b = product  # Widening a float32 and optionally negating it is exact.
                else:
                    a, b = np.nextafter(product, -np.inf), np.nextafter(product, np.inf)
                if add:
                    low, high = np.nextafter(low + a, -np.inf), np.nextafter(high + b, np.inf)
                else:
                    low, high = a, b
                    add = True
            lo[:, axis], hi[:, axis] = low.min(axis=1), high.max(axis=1)
    return lo, hi


def _integer_affines(transforms: list[np.ndarray]) -> list[_IntAffine]:
    # Binary64 denominators are powers of two, so the largest is a common
    # multiple. Local integer corners already carry a factor of 2**149; the
    # translations must include that factor too. All outputs share one scale.
    ratios = [[tuple(v.as_integer_ratio() for v in row) for row in m[:3].tolist()] for m in transforms]
    scale = max(d for rows in ratios for row in rows for _, d in row)
    local_scale = int(_LATTICE_SCALE)
    affines = []
    for rows in ratios:
        scaled = []
        for row in rows:
            x, y, z, t = (n * (scale // d) for n, d in row)
            scaled.append((x, y, z, t * local_scale))
        affines.append(tuple(scaled))
    return affines


def _place_triangle(corners: np.ndarray, affine: _IntAffine) -> _Triangle:
    return tuple(tuple(a * x + b * y + c * z + t for a, b, c, t in affine) for x, y, z in _lattice(corners))


def _cross_group_pairs(groups: list[int], stops: list[int]) -> Iterator[tuple[int, int]]:
    # Skip whole same-instance runs in O(1). After the initial jump for each i,
    # any skipped run is preceded by at least one yielded cross-instance pair.
    n = len(groups)
    next_group = [n] * n
    for i in range(n - 2, -1, -1):
        next_group[i] = next_group[i + 1] if groups[i] == groups[i + 1] else i + 1
    for i, stop in enumerate(stops):
        own = groups[i]
        j = next_group[i]
        while j < stop:
            yield i, j
            j += 1
            if j < stop and groups[j] == own:
                j = next_group[j]


def find_placed_crossing(
    instances: Sequence[tuple[Mesh, np.ndarray]],
    *,
    max_broad_steps: int = MAX_PLACED_CROSSING_SLAB_STEPS,
    max_exact_tests: int = MAX_PLACED_CROSSING_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Search distinct instances in deterministic sweep order, without rounding placement.

    Mesh corners are stored float32 values; matrices are binary64 affine placements
    from ``_core.matrix``. A hit names two sorted global face indices (concatenated
    in instance order). A completed negative search is not collision clearance.

    Each swept-axis pair between different instances spends one broad step. Each
    full AABB candidate tested spends one exact test. Scratch is O(n) in face count;
    there is no pair list. ``deadline`` is an absolute time.monotonic() cutoff.
    """
    return _find_placed_pair(instances, _crossing_relation, max_broad_steps=max_broad_steps, max_exact_tests=max_exact_tests,
                             caps=(MAX_PLACED_CROSSING_SLAB_STEPS, MAX_PLACED_CROSSING_TESTS), deadline=deadline)


def _crossing_relation(a: _Triangle, b: _Triangle) -> Literal['crossing'] | None:
    return 'crossing' if _crosses_latticed(a, b) else None


def _find_placed_pair(
    instances: Sequence[tuple[Mesh, np.ndarray]],
    classify: Callable[[_Triangle, _Triangle], _PlacedRelation | None],
    *,
    max_broad_steps: int,
    max_exact_tests: int,
    caps: tuple[int, int],
    deadline: float | None,
) -> SurfacePairResult:
    broad_limit, exact_limit = index(max_broad_steps), index(max_exact_tests)
    if not (0 <= broad_limit <= caps[0] and 0 <= exact_limit <= caps[1]):
        raise ValueError("Surface search budgets must be within the helper's limits")
    if deadline is not None and isnan(deadline):
        raise ValueError("Invalid surface search deadline")
    if len(instances) < 2:
        return SurfacePairResult("unconfirmed", 0, 0)

    broad_steps = exact_tests = 0

    def expired() -> bool:
        return deadline is not None and monotonic() >= deadline

    def incomplete(reason: _Limit) -> SurfacePairResult:
        return SurfacePairResult("incomplete", broad_steps, exact_tests, reason=reason)

    if expired():
        return incomplete("deadline")
    if len(instances) > MAX_OBJECTS:
        return incomplete("triangle-budget")
    counts = [len(mesh.faces) for mesh, _ in instances]
    n = sum(counts)
    if n > MAX_TRIANGLES:
        return incomplete("triangle-budget")

    corners = np.empty((n, 3, 3), dtype=np.float32)
    lo, hi = np.empty((n, 3)), np.empty((n, 3))
    group_ids = np.repeat(np.arange(len(instances), dtype=np.uint8), counts)
    start = 0
    transforms = []
    for (mesh, transform), count in zip(instances, counts):
        if (transform.shape != (4, 4) or transform.dtype.kind != "f" or transform.dtype.itemsize != 8
                or not np.isfinite(transform).all() or not np.array_equal(transform[3], [0, 0, 0, 1])):
            raise ValueError("Expected a finite binary64 affine matrix")
        stop = start + count
        stored = _stored_corners(mesh)
        corners[start:stop] = stored
        lo[start:stop], hi[start:stop] = _placed_bounds(stored, transform)
        transforms.append(transform)
        start = stop
        if expired():
            return incomplete("deadline")

    axis, order, stops = _sweep_windows(lo, hi, group_ids=group_ids)
    others = [i for i in range(3) if i != axis]
    lo0, lo1 = lo[order][:, others].T.tolist()
    hi0, hi1 = hi[order][:, others].T.tolist()
    originals = order.tolist()
    groups = group_ids[order].tolist()
    affines = _integer_affines(transforms)
    if expired():
        return incomplete("deadline")

    @lru_cache(maxsize=1024)
    def triangle(i: int) -> _Triangle:
        return _place_triangle(corners[originals[i]], affines[groups[i]])

    for i, j in _cross_group_pairs(groups, stops.tolist()):
        if expired():
            return incomplete("deadline")
        if broad_steps == broad_limit:
            return incomplete("broad-budget")
        broad_steps += 1
        if hi0[i] < lo0[j] or hi0[j] < lo0[i] or hi1[i] < lo1[j] or hi1[j] < lo1[i]:
            continue
        if exact_tests == exact_limit:
            return incomplete("exact-budget")
        exact_tests += 1
        match = classify(triangle(i), triangle(j))
        if expired():
            return incomplete("deadline")
        if match is not None:
            a, b = originals[i], originals[j]
            faces = (min(a, b), max(a, b))
            if match in ('point', 'segment'):
                return SurfacePairResult('contact', broad_steps, exact_tests, faces, contact_kind=match)
            return SurfacePairResult(match, broad_steps, exact_tests, faces)
    if expired():
        return incomplete("deadline")
    return SurfacePairResult("unconfirmed", broad_steps, exact_tests)
