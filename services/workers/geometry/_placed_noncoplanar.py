"""A bounded exact noncoplanar contact between distinct placed triangles."""

from collections.abc import Sequence

import numpy as np

from ..mesh_review_limits import MAX_PLACED_NONCOPLANAR_SLAB_STEPS, MAX_PLACED_NONCOPLANAR_TESTS
from ._core import Mesh
from ._noncoplanar import _noncoplanar_contact
from ._placed_crossing import _find_placed_pair
from ._transverse import SurfacePairResult


def find_placed_noncoplanar_contact(
    instances: Sequence[tuple[Mesh, np.ndarray]],
    *,
    max_broad_steps: int = MAX_PLACED_NONCOPLANAR_SLAB_STEPS,
    max_exact_tests: int = MAX_PLACED_NONCOPLANAR_TESTS,
    deadline: float | None = None,
) -> SurfacePairResult:
    """Search for the first point or boundary segment across two different planes.

    Placement and original face order follow find_placed_crossing. This search
    does not count intersections of interiors, common planes, or containment and
    neither a hit nor a completed search establishes collision clearance.
    """
    return _find_placed_pair(instances, _noncoplanar_contact, max_broad_steps=max_broad_steps, max_exact_tests=max_exact_tests,
                             caps=(MAX_PLACED_NONCOPLANAR_SLAB_STEPS, MAX_PLACED_NONCOPLANAR_TESTS), deadline=deadline)
