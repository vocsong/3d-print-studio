"""Allowlisted display values from pinned Bambu presets, not a settings editor."""

import re


def _absolute(value, maximum, *, digits):
    if isinstance(value, str) and re.fullmatch(rf'[0-9]{{1,{digits}}}(?:\.[0-9]{{1,6}})?', value):
        amount = float(value)
        if 0 < amount <= maximum:
            return amount
    return None  # Do not guess auto, percentages or other dialects.


def absolute_mm(value, maximum):
    return _absolute(value, maximum, digits=2)


def nominal_outer_wall_width(settings):
    if settings.get('wall_generator') == 'classic' and settings.get('detect_thin_wall') == '0':
        return absolute_mm(settings.get('outer_wall_line_width'), 4)
    return None


def support_flag(value):
    return value == '1' if value in ('0', '1') else None


def process_review(settings):
    walls = settings.get('wall_loops')
    density = settings.get('sparse_infill_density')
    brim = settings.get('brim_type')
    percent = (float(density[:-1]) if isinstance(density, str) and
               re.fullmatch(r'[0-9]{1,3}(?:\.[0-9]{1,6})?%', density) else None)
    return {
        'firstLayerHeightMm': absolute_mm(settings.get('initial_layer_print_height'), 4),
        'wallLoops': int(walls) if isinstance(walls, str) and re.fullmatch(r'[0-9]{1,2}', walls) else None,
        'sparseInfillPercent': percent if percent is not None and percent <= 100 else None,
        'supportsEnabled': support_flag(settings.get('enable_support')),
        'brimPolicy': 'auto' if brim == 'auto_brim' else 'none' if brim == 'no_brim' else None,
    }


def _entry_span(value, maximum, *, size=3):
    # These cardinalities and absolute string values belong to the pinned BBL
    # format. Bounds here guard the projection, not machine-safe operating ranges.
    if not isinstance(value, list) or len(value) != size:
        return None
    numbers = [_absolute(item, maximum, digits=4) for item in value]
    if None in numbers:
        return None
    return {'min': min(numbers), 'max': max(numbers)}


def _uniform_entry(value, maximum, *, size=3):
    span = _entry_span(value, maximum, size=size)
    if span and span['min'] == span['max']:
        return span['min']
    return None  # Don't pick an index for an unresolved nozzle/volume entry.


def advanced_review(process, filament, bed_type):
    pattern = process.get('sparse_infill_pattern')
    textured = bed_type == 'Textured PEI Plate'
    return {
        'sparseInfillPattern': pattern if pattern in ('grid', 'gyroid') else None,
        'nominalOuterWallWidthMm': nominal_outer_wall_width(process),
        'initialLayerSpeedEntriesMmPerSecond': _entry_span(process.get('initial_layer_speed'), 2000),
        'outerWallSpeedEntriesMmPerSecond': _entry_span(process.get('outer_wall_speed'), 2000),
        'volumetricLimitEntriesMm3PerSecond': _entry_span(filament.get('filament_max_volumetric_speed'), 1000),
        'firstLayerNozzleC': _uniform_entry(filament.get('nozzle_temperature_initial_layer'), 500),
        'laterLayerNozzleC': _uniform_entry(filament.get('nozzle_temperature'), 500),
        'firstLayerBedC': _uniform_entry(filament.get('textured_plate_temp_initial_layer'), 160, size=1) if textured else None,
        'laterLayerBedC': _uniform_entry(filament.get('textured_plate_temp'), 160, size=1) if textured else None,
        'flowRatio': _uniform_entry(filament.get('filament_flow_ratio'), 3),
    }
