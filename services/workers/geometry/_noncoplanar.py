"""Exact closed triangle-plane cuts and a bounded within-mesh contact search."""

import numpy as np

from ..mesh_review_limits import MAX_NONCOPLANAR_SLAB_STEPS, MAX_NONCOPLANAR_TESTS
from ._transverse import (
    SurfacePairResult, _chord, _ContactKind, _cross, _find_pair, _lattice, _less, _Ratio, _sides, _sub, _Triangle,
)


def _closed_cut(triangle: _Triangle, sides: tuple[int, ...], axis: int) -> tuple[_Ratio, _Ratio, bool] | None:
    """Projected closed interval, and whether its open interior cuts the triangle's interior."""
    lo, hi = min(sides), max(sides)
    if lo < 0 < hi:
        start, stop = _chord(triangle, sides, axis)
        return start, stop, True
    if lo == hi == 0 or lo > 0 or hi < 0:
        return None
    # Plane supports this triangle at a single corner or a whole boundary edge.
    endpoints = [p[axis] for p, side in zip(triangle, sides) if side == 0]
    return (min(endpoints), 1), (max(endpoints), 1), False


def _noncoplanar_contact(a: _Triangle, b: _Triangle) -> _ContactKind | None:
    na = _cross(_sub(a[1], a[0]), _sub(a[2], a[0]))
    sb = _sides(b, na, a[0])
    if min(sb) > 0 or max(sb) < 0 or not any(sb):
        return None
    nb = _cross(_sub(b[1], b[0]), _sub(b[2], b[0]))
    direction = _cross(na, nb)
    if not any(direction):  # Includes parallel planes and degenerate triangles.
        return None
    # A nonzero component of the common line direction is an injective projection.
    axis = 0 if direction[0] else 1 if direction[1] else 2
    sa = _sides(a, nb, b[0])
    first, second = _closed_cut(a, sa, axis), _closed_cut(b, sb, axis)
    if first is None or second is None:
        return None
    alo, ahi, interior_a = first
    blo, bhi, interior_b = second
    lo = blo if _less(alo, blo) else alo
    hi = ahi if _less(ahi, bhi) else bhi
    if _less(hi, lo):
        return None
    if not _less(lo, hi):
        return 'point'
    # Positive overlap of two interior chords is already a transverse crossing.
    return None if interior_a and interior_b else 'segment'


def _local_contact(a: np.ndarray, b: np.ndarray) -> _ContactKind | None:
    return _noncoplanar_contact(_lattice(a), _lattice(b))


def find_noncoplanar_contact(
    vertices: np.ndarray,
    faces: np.ndarray,
    *,
    max_broad_steps: int = MAX_NONCOPLANAR_SLAB_STEPS,
    max_exact_tests: int = MAX_NONCOPLANAR_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Return one point or boundary segment within one canonical ordered STL.

    Pass the saved binary32 corners and *welded* face indices from mesh_asset.
    Pairs sharing even one welded vertex aren't tested, regardless of component.
    Local geometry is authoritative: a common invertible placement preserves
    the relation. A miss or cutoff does not establish clearance.
    """
    return _find_pair(vertices, faces, _local_contact, 'contact', exclude_shared_vertices=True,
                      max_broad_steps=max_broad_steps, max_exact_tests=max_exact_tests,
                      caps=(MAX_NONCOPLANAR_SLAB_STEPS, MAX_NONCOPLANAR_TESTS), deadline=deadline)
