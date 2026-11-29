"""Exact positive-area overlap of coplanar local STL triangles, not clearance."""

import numpy as np

from ..mesh_review_limits import MAX_COPLANAR_SLAB_STEPS, MAX_COPLANAR_TESTS
from ._transverse import SurfacePairResult, _Triangle, _cross, _find_pair, _lattice, _sides, _sub

_Point2 = tuple[int, int]
_Triangle2 = tuple[_Point2, ...]


def _orient(a: _Point2, b: _Point2, c: _Point2) -> int:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _project_coplanar_pair(first: np.ndarray, second: np.ndarray) -> tuple[_Triangle2, _Triangle2] | None:
    return _project_latticed_pair(_lattice(first), _lattice(second))


def _project_latticed_pair(a: _Triangle, b: _Triangle) -> tuple[_Triangle2, _Triangle2] | None:
    normal = _cross(_sub(a[1], a[0]), _sub(a[2], a[0]))
    if normal == (0, 0, 0) or any(_sides(b, normal, a[0])):
        return None

    # Dropping any axis with a nonzero normal component gives an injective
    # planar projection, preserving positive area and intersection dimension.
    dropped = max(range(3), key=lambda axis: abs(normal[axis]))
    i, j = (axis for axis in range(3) if axis != dropped)
    pa, pb = tuple((p[i], p[j]) for p in a), tuple((p[i], p[j]) for p in b)
    return (pa, pb) if _orient(*pb) else None


def _overlaps(first: np.ndarray, second: np.ndarray) -> bool:
    pair = _project_coplanar_pair(first, second)
    if pair is None:
        return False
    pa, pb = pair

    # The separating-axis test on both sets of edge normals distinguishes
    # interior overlap from boundary-only contact (projection equality).
    for triangle in (pa, pb):
        for start, end in zip(triangle, (*triangle[1:], triangle[0])):
            sa = tuple(_orient(start, end, p) for p in pa)
            sb = tuple(_orient(start, end, p) for p in pb)
            if max(min(sa), min(sb)) >= min(max(sa), max(sb)):
                return False
    return True


def find_coplanar_overlap(
    vertices: np.ndarray,
    faces: np.ndarray,
    *,
    max_broad_steps: int = MAX_COPLANAR_SLAB_STEPS,
    max_exact_tests: int = MAX_COPLANAR_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Find one pair on the same exact plane with overlapping open interiors.

    Inputs, original indices, candidate order and deadlines follow find_crossing.
    Duplicate nondegenerate triangles qualify; touching boundaries do not. The
    work budgets belong to this search, not to transverse crossing detection.
    """
    return _find_pair(vertices, faces, _overlaps, 'overlap', max_broad_steps=max_broad_steps,
                      max_exact_tests=max_exact_tests, caps=(MAX_COPLANAR_SLAB_STEPS, MAX_COPLANAR_TESTS), deadline=deadline)
