"""Exact boundary-only contact between edge-connected components of one local STL."""

from typing import Literal

import numpy as np

from ..mesh_review_limits import MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS
from ._coplanar import _orient, _project_latticed_pair
from ._transverse import SurfacePairResult, _ContactKind, _Triangle, _find_pair, _lattice


def _contact(first: np.ndarray, second: np.ndarray) -> _ContactKind | None:
    kind = _coplanar_relation(_lattice(first), _lattice(second))
    return None if kind == 'overlap' else kind


def _coplanar_relation(a: _Triangle, b: _Triangle) -> Literal['overlap'] | _ContactKind | None:
    """Classify the intersection of two nondegenerate coplanar triangles on one exact lattice."""
    pair = _project_latticed_pair(a, b)
    if pair is None:
        return None
    pa, pb = pair

    for triangle in (pa, pb):
        for start, end in zip(triangle, (*triangle[1:], triangle[0])):
            sa = tuple(_orient(start, end, p) for p in pa)
            sb = tuple(_orient(start, end, p) for p in pb)
            lo, hi = max(min(sa), min(sb)), min(max(sa), max(sb))
            if lo > hi:
                return None
            if lo < hi:
                continue

            # Equality confines the entire intersection to the common support line.
            # Each support is the hull of the extremal corners; a coordinate along
            # the line's direction projects both supports injectively.
            axis = 0 if start[0] != end[0] else 1
            a_support = [p[axis] for p, s in zip(pa, sa) if s == lo]
            b_support = [p[axis] for p, s in zip(pb, sb) if s == lo]
            support_lo, support_hi = max(min(a_support), min(b_support)), min(max(a_support), max(b_support))
            if support_lo < support_hi:
                return "segment"
            return "point" if support_lo == support_hi else None
    return 'overlap'  # Strict overlap on all axes means a positive-area intersection.


def find_coplanar_contact(
    vertices: np.ndarray,
    faces: np.ndarray,
    component_ids: np.ndarray,
    *,
    max_broad_steps: int = MAX_CONTACT_SLAB_STEPS,
    max_exact_tests: int = MAX_CONTACT_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Find one boundary-only coplanar contact across edge-connected components.

    Inputs, original indices, candidate order and deadlines follow find_crossing.
    Supply one nonnegative integer component ID per original face, assigned by
    edge connectivity. Every swept pair costs a broad step, but only across
    components with overlapping full AABBs can a pair cost an exact test.
    """
    return _find_pair(vertices, faces, _contact, "contact", component_ids=component_ids,
                      max_broad_steps=max_broad_steps, max_exact_tests=max_exact_tests,
                      caps=(MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS), deadline=deadline)
