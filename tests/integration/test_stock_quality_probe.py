"""One test-only stock process comparison; never advertises a new service profile."""

import os
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest

from services.api.adapters.slicers import bambu, catalog, run_slice
from services.api.adapters.slicers.package import ZIP_BYTES, Package
from services.api.adapters.slicers.presets import PROFILE_LIMIT, bounded_read, file_hash, load_json

_FIXTURE = Path(__file__).resolve().parents[1] / 'fixtures' / 'slicer-parity-geometry.3mf'
_FIXTURE_SHA = '7e198d14cdb0acf4f9fee38822abaa1d7082948cdfbcc31f5ea3713aaeaa77a4'
_VARIANT = 'bambu-win-x64-02.09.01.70'
_STANDARD = 'bambu-p2s-04-pla-standard'
_CANDIDATE = 'bambu-p2s-04-pla-stock-quality-probe'
_PROCESS = '0.20mm High Quality @BBL P2S'
_LEAF = f'process/{_PROCESS}.json'
_LEAF_SHA = '2137d0040c3f24ac92d1a01179d540b3fc1b4ff9d2bb2084ef3d5d05df4f99c4'
_PROCESS_SHA = '65fe1bded735f8a87c9c68df6e25016b294afc8c45c5b58c713de98405a2c9d3'
_DIFFERENCES = set('default_acceleration inner_wall_speed internal_solid_infill_speed outer_wall_acceleration '
                   'outer_wall_speed overhang_1_4_speed overhang_2_4_speed overhang_3_4_speed prime_tower_brim_width '
                   'prime_tower_width sparse_infill_pattern sparse_infill_speed top_surface_speed'.split())
_PROFILE_META = {'name', 'setting_id', 'description'}
_BOUNDS = {'min': [118, 118, 0], 'max': [138, 138, 20]}


def _require(ok, label):
    # Do not let diagnostic failures dump full preset maps or archive contents into test logs.
    if not ok:
        pytest.fail(label, pytrace=False)


def _compare_keys(a, b):
    return {key for key in a.keys() | b.keys() if key not in a or key not in b or a[key] != b[key]}


def test_stock_quality_is_not_an_advertised_profile():
    record = next(row for row in catalog.records() if row['variant'] == _VARIANT)
    assert _LEAF not in record['presetFingerprints']
    assert all(preset['id'] != _CANDIDATE and preset['presets']['process'] != _PROCESS for preset in record['profiles'])


@pytest.mark.skipif(os.environ.get('VOCS_RUN_STOCK_QUALITY') != '1', reason='opt in to the disposable pinned Windows stock preset probe')
def test_same_build_stock_quality_vs_standard_in_disposable_sandbox(monkeypatch):
    record = next(row for row in catalog.records() if row['variant'] == _VARIANT)
    standard = next(entry for entry in record['profiles'] if entry['id'] == _STANDARD)
    entry = {**standard, 'id': _CANDIDATE, 'label': 'Test-only stock High Quality',
             'presets': {**standard['presets'], 'process': _PROCESS},
             'effectiveFingerprints': {**standard['effectiveFingerprints'], 'process': _PROCESS_SHA}}
    fixture_record = {**record, 'profiles': [standard, entry],
                      'presetFingerprints': {**record['presetFingerprints'], _LEAF: _LEAF_SHA}}
    exe = catalog.verify({}, record)
    before = catalog.profile(exe, fixture_record, _STANDARD)
    after = catalog.profile(exe, fixture_record, _CANDIDATE)
    effective = [load_json(profile.effective['process']) for profile in (before, after)]
    _require(file_hash(_FIXTURE) == _FIXTURE_SHA, 'Checked-in synthetic cube changed')
    _require(all(before.effective[role] == after.effective[role] for role in ('machine', 'filament')), 'Stock machine or filament differed')
    _require(_compare_keys(*effective) - _PROFILE_META == _DIFFERENCES, 'Unexpected stock process differences')
    _require(all(p['layer_height'] == p['initial_layer_print_height'] == '0.2'
                 and p['enable_support'] == p['spiral_mode'] == '0' for p in effective), 'Unexpected layer or support settings')

    applied = []
    deposited_extents = []
    previews = []
    with TemporaryDirectory(prefix='v3-stock-quality-') as directory, monkeypatch.context() as patch:
        # This replacement exists only in this pytest process. No web service exposes the candidate.
        patch.setattr(catalog, 'records', lambda: [fixture_record])
        for i, prepared in enumerate((before, after)):
            work = Path(directory) / str(i)
            result = run_slice(_FIXTURE, work, {'engine': 'bambu', 'profileId': prepared.info['id'], 'variant': _VARIANT,
                                               'profileHash': prepared.info['profileHash'], 'plate': 1, 'usedFilaments': [1]})
            summary, diagnostics, proof = (result[key] for key in ('summary', 'diagnostics', 'provenance'))
            _require(proof['engine']['runner'] == 'windows-appcontainer-v1' and proof['profile'] == prepared.info
                     and proof['inputSha256'] == _FIXTURE_SHA, 'Native provenance differed')
            _require(summary['objectCount'] == 1 and summary['boundsMm'] == _BOUNDS and summary['usedFilaments'] == [1]
                     and diagnostics['exitCode'] == 0 and not diagnostics['visibleWindow'], 'Native geometry or invocation differed')
            archive, preview = work / result['artifact'], work / result['preview']
            _require(file_hash(archive) == proof['artifactSha256'] and file_hash(preview) == proof['previewSha256'], 'Slice readback hash did not match')
            with Package(bounded_read(archive, ZIP_BYTES)) as package:
                applied.append(load_json(package.read(bambu.SETTINGS_PATH, PROFILE_LIMIT)))
            payload = load_json(bounded_read(preview, 32 * 1024**2))
            _require(len(payload['layers']) == 100, 'Expected 100 deposited layers')
            rows = []
            for layer_index, layer in enumerate(payload['layers'], 1):
                _require(abs(layer['z'] - 0.2 * layer_index) <= .005 and abs(layer['height'] - .2) <= .005, 'Stock layer grid differed')
                deposition = [segment for segment in layer['segments'] if segment[7] is not None]
                _require(bool(deposition) and all(segment[7] == 1 for segment in deposition), 'Missing logical-filament-1 paths')
                rows.extend(deposition)
            deposited_extents.append(([min(min(row[j], row[j+3]) for row in rows) for j in range(3)],
                                      [max(max(row[j], row[j+3]) for row in rows) for j in range(3)]))
            previews.append((payload['depositionMoveCount'], proof['previewSha256']))
    _require(_compare_keys(*applied) == _DIFFERENCES | {'print_settings_id'}, 'Archive settings changed beyond the reviewed process')
    for key in _DIFFERENCES:
        _require(all(a.get(key) == e[key] for a, e in zip(applied, effective)), f'Stock process setting did not echo: {key}')
    assert deposited_extents[0] == deposited_extents[1]
    assert deposited_extents[0][0] == pytest.approx([118.21, 118.21, .2], abs=.005)
    assert deposited_extents[0][1] == pytest.approx([137.79, 137.79, 20], abs=.005)
    assert previews[0][0] != previews[1][0] and previews[0][1] != previews[1][1]
    test_stock_quality_is_not_an_advertised_profile()
