"""Prepare exposes only bounded display facts, never a new slice input."""

import json
import os

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, request

from services.api.adapters import slicers
from services.api.adapters.slicers import bambu, catalog
from services.api.adapters.slicers.toolpath import Envelope
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.settings import Settings

BED = 'Textured PEI Plate'
PRIVATE = 'synthetic-private-profile-field'
PROCESS = {
    'initial_layer_print_height': '0.2', 'wall_loops': '2', 'sparse_infill_density': '15%',
    'enable_support': '0', 'sparse_infill_pattern': 'grid', 'wall_generator': 'classic',
    'detect_thin_wall': '0', 'outer_wall_line_width': '0.42', 'initial_layer_speed': ['50'] * 3,
    'outer_wall_speed': ['200', '500', '500'], 'machine_start_gcode': PRIVATE,
}
FILAMENT = {
    'nozzle_temperature_initial_layer': ['220'] * 3, 'nozzle_temperature': ['220'] * 3,
    'textured_plate_temp_initial_layer': ['55'], 'textured_plate_temp': ['55'],
    'filament_flow_ratio': ['0.98'] * 3, 'filament_max_volumetric_speed': ['21', '40', '21'],
    'filament_start_gcode': [PRIVATE],
}
ADVANCED = {
    'sparseInfillPattern': 'grid', 'nominalOuterWallWidthMm': 0.42,
    'initialLayerSpeedEntriesMmPerSecond': {'min': 50, 'max': 50},
    'outerWallSpeedEntriesMmPerSecond': {'min': 200, 'max': 500},
    'volumetricLimitEntriesMm3PerSecond': {'min': 21, 'max': 40},
    'firstLayerNozzleC': 220, 'laterLayerNozzleC': 220, 'firstLayerBedC': 55, 'laterLayerBedC': 55,
    'flowRatio': 0.98,
}
PETG = ADVANCED | {'firstLayerNozzleC': 230, 'laterLayerNozzleC': 245, 'firstLayerBedC': 70, 'laterLayerBedC': 70, 'flowRatio': 0.95}


def _synthetic(process=PROCESS, filament=FILAMENT, bed=BED):
    info = {'id': 'fixture-pla', 'label': 'Synthetic PLA', 'engine': 'bambu', 'variant': 'fixture-bambu',
            'machine': 'Synthetic P2S', 'bedType': bed, 'nozzleMm': 0.4, 'material': 'PLA', 'layerHeightMm': 0.2,
            'presets': {'machine': 'Pinned fixture', 'process': 'Pinned fixture process', 'filament': 'Pinned fixture PLA'},
            'effectiveHashes': {'process': 'a' * 64}, 'sourceHashes': {}, 'profileHash': 'b' * 64,
            'usedFilaments': [1], 'upstreamFilamentId': 'fixture', 'approvedFor': 'local-slice-review'}
    return catalog.Profile(info, {'process': json.dumps(process).encode(), 'filament': json.dumps(filament).encode()},
                           Envelope((256, 256, 256)))


def _never_launch(*args, **kwargs):
    pytest.fail('Reviewing advanced profile data must not launch a slicer.')


def test_profiles_endpoint_projects_advanced_values_without_copying_raw_settings(tmp_path, monkeypatch):
    fixture = _synthetic()
    snapshot = dict(fixture.info)
    monkeypatch.setattr(slicers, '_approved_profiles', lambda *_: iter([fixture]))
    monkeypatch.setattr(bambu, 'invoke', _never_launch)
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False)
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        [profile] = request(client, 'GET', '/profiles')
        assert profile.get('advancedReview') == ADVANCED
        assert {key: profile[key] for key in snapshot} == snapshot
        assert PRIVATE not in json.dumps(profile)
        assert request(client, 'GET', '/jobs') == []
    assert slicers.profiles({}) == [snapshot] and fixture.info == snapshot


@pytest.mark.parametrize('process_patch,filament_patch,bed,key', [
    ({'sparse_infill_pattern': PRIVATE}, {}, BED, 'sparseInfillPattern'),
    ({'wall_generator': 'arachne'}, {}, BED, 'nominalOuterWallWidthMm'),
    ({'detect_thin_wall': '1'}, {}, BED, 'nominalOuterWallWidthMm'),
    ({'outer_wall_line_width': '105%'}, {}, BED, 'nominalOuterWallWidthMm'),
    ({'initial_layer_speed': ['50', '50']}, {}, BED, 'initialLayerSpeedEntriesMmPerSecond'),
    ({'outer_wall_speed': ['100', '50%', '500']}, {}, BED, 'outerWallSpeedEntriesMmPerSecond'),
    ({'outer_wall_speed': ['100', 50, '500']}, {}, BED, 'outerWallSpeedEntriesMmPerSecond'),
    ({}, {'filament_max_volumetric_speed': ['21', '0', '40']}, BED, 'volumetricLimitEntriesMm3PerSecond'),
    ({}, {'nozzle_temperature': ['220', '230', '220']}, BED, 'laterLayerNozzleC'),
    ({}, {'nozzle_temperature_initial_layer': '220'}, BED, 'firstLayerNozzleC'),
    ({}, {'nozzle_temperature_initial_layer': ['220', 'NaN', '220']}, BED, 'firstLayerNozzleC'),
    ({}, {'textured_plate_temp': ['55', '55', '55']}, BED, 'laterLayerBedC'),
    ({}, {'textured_plate_temp_initial_layer': ['0']}, BED, 'firstLayerBedC'),
    ({}, {}, 'Unqualified surface', 'laterLayerBedC'),
    ({}, {'filament_flow_ratio': ['0.98', '0.98', '1.0']}, BED, 'flowRatio'),
    ({}, {'filament_flow_ratio': [True] * 3}, BED, 'flowRatio'),
])
def test_unfamiliar_process_or_filament_entries_are_unknown(monkeypatch, process_patch, filament_patch, bed, key):
    fixture = _synthetic(PROCESS | process_patch, FILAMENT | filament_patch, bed)
    monkeypatch.setattr(slicers, '_approved_profiles', lambda *_: iter([fixture]))
    [profile] = slicers.preparation_profiles({})
    expected = ADVANCED | {key: None}
    if bed != BED:
        expected['firstLayerBedC'] = None
    assert profile.get('advancedReview') == expected


@pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1', reason='opt in to read the verified Windows system presets')
def test_two_pinned_profiles_project_exact_preset_entries_without_launching(monkeypatch):
    monkeypatch.setattr(bambu, 'invoke', _never_launch)
    projections = slicers.preparation_profiles({})
    assert {p['material']: p.get('advancedReview') for p in projections} == {'PLA': ADVANCED, 'PETG': PETG}
    zipped = zip(projections, slicers.profiles({}), strict=True)
    for display, snapshot in zipped:
        assert {key: display[key] for key in snapshot} == snapshot
        assert 'advancedReview' not in snapshot
