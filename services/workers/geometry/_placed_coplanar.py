"""One exact coplanar witness between distinct placed mesh instances."""

from collections.abc import Sequence

import numpy as np

from ..mesh_review_limits import MAX_PLACED_COPLANAR_SLAB_STEPS, MAX_PLACED_COPLANAR_TESTS
from ._contact import _coplanar_relation
from ._core import Mesh
from ._placed_crossing import _find_placed_pair
from ._transverse import SurfacePairResult


def find_placed_coplanar(
    instances: Sequence[tuple[Mesh, np.ndarray]],
    *,
    max_broad_steps: int = MAX_PLACED_COPLANAR_SLAB_STEPS,
    max_exact_tests: int = MAX_PLACED_COPLANAR_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Find the first area overlap, segment or point in deterministic sweep order.

    Placement and original face IDs follow find_placed_crossing. Count each full
    AABB candidate once. A contact can precede an overlap; no result classifies
    unvisited pairs, noncoplanar contact, or the intersection of solids.
    """
    return _find_placed_pair(instances, _coplanar_relation, max_broad_steps=max_broad_steps, max_exact_tests=max_exact_tests,
                             caps=(MAX_PLACED_COPLANAR_SLAB_STEPS, MAX_PLACED_COPLANAR_TESTS), deadline=deadline)
