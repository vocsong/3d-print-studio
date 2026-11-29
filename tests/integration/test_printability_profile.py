"""Verify only data projected from the installed, reviewed effective preset."""

import importlib
import json
import os

import pytest

from services.api.adapters.slicers import catalog
from services.api.adapters.slicers.toolpath import Envelope
from services.api.core import ApiError

adapter = importlib.import_module('services.api.adapters.slicers.printability_profile')
REF = {'id': 'approved', 'engine': 'fixture', 'profileHash': 'b' * 64}
PROCESS = {'wall_generator': 'classic', 'detect_thin_wall': '0', 'outer_wall_line_width': '0.42',
           'initial_layer_print_height': '0.2', 'enable_support': '0'}
HINTS = {'outerWallWidthMm': 0.42, 'firstLayerHeightMm': 0.2, 'supportsEnabled': False}
BED = {'min': [0, 0, 0], 'max': [256, 256, 256]}


@pytest.mark.parametrize('patch,width', [({}, 0.42), ({'outer_wall_line_width': '120%'}, None),
    ({'outer_wall_line_width': '0'}, None), ({'outer_wall_line_width': 'NaN'}, None),
    ({'wall_generator': 'arachne'}, None), ({'detect_thin_wall': '1'}, None)])
def test_profile_hints_only_project_supported_absolute_stock_settings(monkeypatch, patch, width):
    fixture = catalog.Profile({**REF, 'material': 'PLA'}, {'process': json.dumps(PROCESS | patch).encode()}, Envelope((256,) * 3))
    monkeypatch.setattr(adapter, '_approved_profiles', lambda _: iter([fixture]))
    assert adapter.printability_profile({}, REF) == ('PLA', HINTS | {'outerWallWidthMm': width}, None)
    for field, unreviewed in [('profileHash', 'c' * 64), ('engine', 'orca'), ('id', 'other')]:
        with pytest.raises(ApiError) as failure:
            adapter.printability_profile({}, REF | {field: unreviewed})
        assert failure.value.code == 'PRINTABILITY_PROFILE_CHANGED'


@pytest.mark.parametrize('patch', [{'initial_layer_print_height': '0%'}, {'enable_support': True}, {'enable_support': None}])
def test_unknown_first_layer_or_support_flag_is_not_inferred(monkeypatch, patch):
    fixture = catalog.Profile({**REF, 'material': 'PETG'}, {'process': json.dumps(PROCESS | patch).encode()},
                              Envelope((256,) * 3), rectangular_bed=True)
    monkeypatch.setattr(adapter, '_approved_profiles', lambda _: iter([fixture]))
    assert adapter.printability_profile({}, REF) == ('PETG', None, BED)


@pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1', reason='opt in to read the verified installed presets')
def test_pinned_stock_materials_share_the_observed_nominal_hints(monkeypatch):
    def no_engine(*_args, **_kwargs):
        pytest.fail('Mesh inspection must not launch a slicer')

    monkeypatch.setattr('services.api.adapters.slicers.bambu.invoke', no_engine)
    profiles = [p for p in adapter._approved_profiles({}) if p.info['engine'] == 'bambu']
    assert {p.info['material'] for p in profiles} == {'PLA', 'PETG'}
    for profile in profiles:
        assert adapter.printability_profile({}, {key: profile.info[key] for key in REF}) == (profile.info['material'], HINTS, BED)
