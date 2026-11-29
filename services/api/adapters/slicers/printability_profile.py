"""Extract narrow advisory values from a currently verified profile, not imported settings."""

from services.api.core import ApiError

from . import _approved_profiles
from .presets import load_json
from .process_review import absolute_mm, nominal_outer_wall_width, support_flag


def printability_profile(config, reference):
    profile = next((p for p in _approved_profiles(config) if all(p.info.get(k) == v for k, v in reference.items())), None)
    if profile is None:
        raise ApiError('PRINTABILITY_PROFILE_CHANGED', 'The verified profile changed or is unavailable. Refresh Prepare before reviewing again.', 409)
    # Bind the nominal rectangle and process hints from one resolved snapshot.
    # The rectangle does not depend on wall width, layer height, or support settings.
    bed = {'min': [0, 0, 0], 'max': list(profile.envelope.high)} if profile.rectangular_bed else None
    process = load_json(profile.effective['process'])
    first = absolute_mm(process.get('initial_layer_print_height'), 4)
    supports = support_flag(process.get('enable_support'))
    hints = None if first is None or supports is None else {
        'firstLayerHeightMm': first, 'outerWallWidthMm': nominal_outer_wall_width(process), 'supportsEnabled': supports,
    }
    return profile.info['material'], hints, bed
