"""Fixed test-only PLA cube contrast; not a selectable preset or print workflow."""

from collections import Counter
from dataclasses import replace
from hashlib import sha256
from io import BytesIO
import os
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest

from scripts.slicer_reference import check_placed_cuboids
from services.api.adapters.slicers import SliceError, bambu, catalog, run_slice
from services.api.adapters.slicers.package import ZIP_BYTES, MeshInfo, Package, meshes
from services.api.adapters.slicers.presets import PROFILE_LIMIT, bounded_read, file_hash, json_bytes, load_json
from services.api.adapters.slicers.toolpath import DIALECT, parse

_CUBE = Path(__file__).resolve().parents[1] / 'fixtures' / 'slicer-parity-geometry.3mf'
_CUBE_SHA = '7e198d14cdb0acf4f9fee38822abaa1d7082948cdfbcc31f5ea3713aaeaa77a4'
_BOUNDS = ((118, 118, 0), (138, 138, 20))
_VARIANT = 'bambu-win-x64-02.09.01.70'
_CAPABILITY_SHA = 'bd717302941aeaf8fe24da4769c9b01d0b10510df884c65d0ce2bf968e0762a0'
_RUNNER = 'windows-appcontainer-v1'
_STOCK = 'bambu-p2s-04-pla-standard'
_STOCK_SHA = '95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a'
_FIXTURE = 'fixture-only-pla-three-wall-cube'
_PRESET = '0.20mm Standard @BBL P2S'
_LAYERS = (25, 50, 75)
_COLUMNS = ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId']
_CENTER = 128
_BODY_START, _BODY_END = 'MACHINE_START_GCODE_END', 'MACHINE_END_GCODE_START'
_GCODE_LIMIT = 512 * 1024


def _require(ok, message):
    # Fixtures are synthetic, but avoid dumping any full settings map or macro on failure.
    if not ok:
        raise AssertionError(message)


def _digest(data):
    return sha256(data).hexdigest()


def _check_effective_delta(stock, candidate):
    _require(stock.keys() == candidate.keys() == {'machine', 'process', 'filament'}, 'Unexpected profile inputs.')
    _require(all(stock[key] == candidate[key] for key in ('machine', 'filament')), 'Non-process settings changed.')
    before = load_json(stock['process'])
    _require(before.get('wall_loops') == '2' and candidate['process'] == json_bytes(before | {'wall_loops': '3'}),
             'Not the fixed wall-only change.')


def _three_wall(stock):
    effective = stock.effective | {'process': json_bytes(load_json(stock.effective['process']) | {'wall_loops': '3'})}
    _check_effective_delta(stock.effective, effective)
    hashes = {role: _digest(value) for role, value in effective.items()}
    return replace(stock, effective=effective, info=stock.info | {
        'id': _FIXTURE, 'label': 'Test-only three-wall PLA cube', 'approvedFor': 'test-only',
        'effectiveHashes': hashes, 'profileHash': _digest(json_bytes(hashes)),
    })


def _check_unconditional_body(gcode):
    # Only a lexical refusal, not an evaluation of Bambu's vendor conditionals.
    _require(0 < len(gcode) <= _GCODE_LIMIT, 'Unexpected cube G-code length.')
    section, nesting = 'before', 0
    state_ops = {'G0', 'G1', 'G2', 'G3', 'G17', 'G20', 'G21', 'G90', 'G91', 'G92', 'M82', 'M83'}
    for raw in BytesIO(gcode):
        _require(len(raw) <= 32768, 'Oversized cube G-code line.')
        # Match the production parser's UTF-8 whitespace/token rules.
        command, _, comment = raw.decode('utf-8').partition(';')
        words, tag = command.split(maxsplit=1), comment.strip()
        if not words and tag == _BODY_START:
            _require(section == 'before', 'Unordered cube body boundaries.')
            section = 'body'
        elif not words and tag == _BODY_END:
            _require(section == 'body' and nesting == 0, 'Unbalanced cube body conditionals.')
            section = 'after'
        elif words and section == 'body':
            op = words[0]
            if op == 'M622':
                nesting += 1
            elif op == 'M623':
                _require(nesting > 0, 'Unbalanced cube body conditionals.')
                nesting -= 1
            elif nesting:
                _require(op not in state_ops and not op.startswith('T'), 'Conditional cube motion or modal change.')
    _require(section == 'after', 'Missing cube body boundaries.')


def _wall_tracks(legend, segments, walls):
    # Count straight deposited tracks at the two centre cuts, not paths or labels
    # in the abstract. Half-open intervals count a split segment only once.
    count_by_role = {'Outer wall': 1, 'Inner wall': walls - 1}
    shared_object = set()
    result = []
    for axis in (0, 1):
        other = 1 - axis
        sides = ([], [])
        for row in segments:
            if row[7] != 1 or legend[row[6]] not in count_by_role:
                continue
            lo, hi = sorted((row[other], row[other + 3]))
            if not lo <= _CENTER < hi:
                continue
            offset = abs(row[axis] - _CENTER)
            _require(row[axis] == row[axis + 3] and 0 < offset < 10, 'Ambiguous cube wall crossing.')
            _require(type(row[8]) is int, 'Unattributed cube wall crossing.')
            shared_object.add(row[8])
            sides[row[axis] > _CENTER].append((round(offset, 5), legend[row[6]]))
        distances = []
        for hits in sides:
            hits.sort(reverse=True)
            _require(Counter(role for _, role in hits) == count_by_role, 'Unexpected number of deposited wall tracks.')
            _require(hits[0][1] == 'Outer wall' and all(a[0] - b[0] > .01 for a, b in zip(hits, hits[1:])),
                     'Ambiguous cube wall tracks (order or duplicate).')
            distances.append(tuple(offset for offset, _ in hits))
        _require(distances[0] == distances[1], 'Asymmetric cube wall tracks.')
        result.append(distances[0])
    _require(len(shared_object) == 1, 'Cube wall tracks use different objects.')
    return tuple(result)


def _readback(result, work, profile, walls):
    summary, diag, proof = (result[k] for k in ('summary', 'diagnostics', 'provenance'))
    _require(diag['exitCode'] == 0 and diag['visibleWindow'] is False, 'Native runner did not exit cleanly and headlessly.')
    _require(proof['engine']['runner'] == _RUNNER and proof['engine']['variant'] == _VARIANT
             and proof['inputSha256'] == _CUBE_SHA and proof['profile'] == profile.info, 'Wrong native slice binding.')
    _require(summary['plate'] == summary['objectCount'] == 1 and summary['usedFilaments'] == [1]
             and summary['layerCount'] == 100 and summary['boundsMm'] == dict(zip(('min', 'max'), map(list, _BOUNDS))),
             'Wrong slice geometry, layer count, or material.')
    archive, preview = work / result['artifact'], work / result['preview']
    _require(file_hash(archive) == proof['artifactSha256'] and file_hash(preview) == proof['previewSha256'], 'Wrong artifact digest.')
    with Package(bounded_read(archive, ZIP_BYTES)) as pkg:
        # Production has already checked the archive model structure and mesh parity.
        check_placed_cuboids(pkg, (_BOUNDS,))
        settings_raw = pkg.read(bambu.SETTINGS_PATH, PROFILE_LIMIT)
        gcode = pkg.read(bambu.INTERNAL_PATH, _GCODE_LIMIT)
    _require(_digest(settings_raw) == proof['archive']['settingsSha256'] and _digest(gcode) == proof['archive']['gcodeSha256'],
             'Wrong archive member digest.')
    _check_unconditional_body(gcode)
    parsed = parse(gcode, profile.envelope, 1, proof['engine']['version'], expected_objects=1)
    _require(parsed['schemaVersion'] == 1 and parsed['dialect'] == DIALECT and parsed['segmentColumns'] == _COLUMNS
             and json_bytes(parsed) == bounded_read(preview, 32 * 1024**2), 'Reparse did not reproduce the pinned preview.')
    _require(len(parsed['layers']) == 100 and all(layer['index'] == i - 1 and abs(layer['z'] - .2 * i) <= .005
             and abs(layer['height'] - .2) <= .005 for i, layer in enumerate(parsed['layers'], 1)), 'Wrong cube layer grid.')
    tracks = {n: _wall_tracks(parsed['legend'], parsed['layers'][n - 1]['segments'], walls) for n in _LAYERS}
    settings = load_json(settings_raw)
    _require(settings.get('wall_loops') == str(walls) and settings.get('print_settings_id') == _PRESET, 'Wrong wall setting echo.')
    evidence = {key: proof[key] for key in ('artifactSha256', 'previewSha256', 'stagedInputSha256')}
    evidence.update(wallLoops=walls, profileHash=profile.info['profileHash'], archive=proof['archive'], sampledTracksMm=tracks)
    return settings, evidence


def test_wall_probe_id_is_excluded_from_the_unpatched_catalog():
    assert all(p['id'] != _FIXTURE for r in catalog.records() for p in r.get('profiles', ()))
    record = next(r for r in catalog.records() if r['variant'] == _VARIANT)
    with pytest.raises(SliceError) as error:
        catalog.profile(None, record, _FIXTURE)  # Selection must refuse before reading a preset path.
    assert error.value.code == 'profile_unapproved'


def test_custom_wall_setting_cannot_reach_native_selection(tmp_path, monkeypatch):
    monkeypatch.setattr(catalog, 'verify', lambda *_: pytest.fail('Native selection ran for a caller-supplied wall count.'))
    work = tmp_path / 'refused'
    with pytest.raises(SliceError) as error:
        run_slice(_CUBE, work, {'engine': 'bambu', 'profileId': _STOCK, 'variant': _VARIANT, 'profileHash': _STOCK_SHA,
                                'plate': 1, 'usedFilaments': [1], 'wall_loops': '3'})
    assert error.value.code == 'unsupported_settings' and not work.exists()


@pytest.mark.parametrize('role, settings', [
    ('machine', {'other': 1}), ('filament', {'other': 1}),
    ('process', {'wall_loops': '3', 'other': 2}), ('process', {'wall_loops': '3', 'other': True}),
    ('process', {'wall_loops': 3, 'other': 1}), ('process', {'other': 1}),
])
def test_second_field_or_wrong_wall_value_cannot_enter_the_probe(role, settings):
    before = {'machine': json_bytes({}), 'filament': json_bytes({}),
              'process': json_bytes({'wall_loops': '2', 'other': 1})}
    after = before | {'process': json_bytes({'wall_loops': '3', 'other': 1})}
    _check_effective_delta(before, after)
    with pytest.raises(AssertionError, match='settings changed|wall-only change'):
        _check_effective_delta(before, after | {role: json_bytes(settings)})


@pytest.mark.parametrize('third_offset, filament, object_id, matches', [
    (None, None, None, 'number of deposited wall tracks'),  # Missing third wall.
    (9, None, 8, 'number of deposited wall tracks'),       # Same role comment on travel is not deposition.
    (9.4, 1, 8, 'duplicate'),                              # Duplicate and sub-threshold near-duplicate cannot inflate counts.
    (9.395, 1, 8, 'duplicate'),
    (9, 1, None, 'Unattributed'),
    (9, 1, 9, 'different objects'),
    (9, 1, 8, None),
])
def test_wall_bisector_requires_distinct_attributed_deposition(third_offset, filament, object_id, matches):
    legend = ['Travel', 'Inner wall', 'Outer wall']  # Real cube indices need not equal the order of the roles.
    rows = []
    tracks = [(9.8, 2, 1, 8), (9.4, 1, 1, 8)]
    if third_offset is not None:
        tracks.append((third_offset, 1, filament, object_id))
    for offset, role, tool, obj in tracks:
        for sign in (-1, 1):
            edge = _CENTER + sign * offset
            # Split each intersection at the centre to exercise half-open ownership.
            for start, end in ((127, 128), (128, 129)):
                rows.extend(([edge, start, 5, edge, end, 5, role, tool, obj],
                             [start, edge, 5, end, edge, 5, role, tool, obj]))
    assert _wall_tracks(legend, rows[:16], 2) == ((9.8, 9.4), (9.8, 9.4))
    if matches:
        with pytest.raises(AssertionError, match=matches):
            _wall_tracks(legend, rows, 3)
    else:
        assert _wall_tracks(legend, rows, 3) == ((9.8, 9.4, 9), (9.8, 9.4, 9))


@pytest.mark.parametrize('commands, matches', [
    (b'M622 J1\nM1004 S0\nM623\nG1 X1 E.1', None),
    (b'M622 J1\nG1 X1 E.1\nM623', 'Conditional'),
    (b'M622 J1\nG92 E0\nM623', 'Conditional'),
    (b'M622 J1\nM622 J0\nM623\nG1 F999\nM623', 'Conditional'),
    pytest.param(b'M622\xc2\xa0J1\nG1 X1 E.1\nM623\xc2\xa0', 'Conditional', id='utf8-spacing'),
    (b'M622.1 S1\nG1 X1 E.1', None),
    (b'M623', 'Unbalanced'),
    (b'M622 J1', 'Unbalanced'),
])
def test_cube_probe_refuses_or_ignores_vendor_branches_without_evaluating_them(commands, matches):
    data = b'G1 X1\n; ' + _BODY_START.encode() + b'\n' + commands + b'\n; ' + _BODY_END.encode() + b'\nG1 X1\n'
    if matches:
        with pytest.raises(AssertionError, match=matches):
            _check_unconditional_body(data)
    else:
        _check_unconditional_body(data)


@pytest.mark.skipif(os.environ.get('VOCS_RUN_WALL_COUNT') != '1', reason='opt in to the pinned Windows wall-count cube pair')
def test_pinned_pla_cube_wall_count_pair(monkeypatch):
    record, = (r for r in catalog.records() if r['variant'] == _VARIANT)
    _require(_digest(json_bytes(record)) == _CAPABILITY_SHA and record['runner'] == _RUNNER, 'Wrong pinned capability.')
    cube = bounded_read(_CUBE, 64 * 1024)
    _require(_digest(cube) == _CUBE_SHA, 'Wrong synthetic cube digest.')
    with Package(cube) as pkg:
        pkg.check_root(input_only=True)
        _require(meshes(pkg, input_only=True) == [MeshInfo(12, *_BOUNDS)], 'Wrong fixture cube geometry.')
        check_placed_cuboids(pkg, (_BOUNDS,))
    original = catalog.profile
    stock = original(catalog.verify({}, record), record, _STOCK)
    _require(stock.info['profileHash'] == _STOCK_SHA, 'Stock snapshot changed.')
    candidate = _three_wall(stock)
    assert stock.info['profileHash'] != candidate.info['profileHash']

    def fixture_only(exe, row, selection):
        if selection == _FIXTURE and row == record:
            return _three_wall(original(exe, row, _STOCK))  # Re-verify the actual pinned source at selection.
        return original(exe, row, selection)

    def opts(profile):
        return {'engine': 'bambu', 'variant': _VARIANT, 'plate': 1, 'usedFilaments': [1],
                'profileId': profile.info['id'], 'profileHash': profile.info['profileHash']}

    with TemporaryDirectory(prefix='v3-wall-count-') as directory:
        work = Path(directory)
        # An unpatched request cannot select the fixture even on a qualified Windows host.
        with pytest.raises(SliceError) as error:
            run_slice(_CUBE, work / 'unapproved', opts(candidate))
        assert error.value.code == 'profile_unapproved' and not list(work.iterdir())
        a, before = _readback(run_slice(_CUBE, work / 'stock', opts(stock)), work / 'stock', stock, 2)
        with monkeypatch.context() as patch:
            patch.setattr(catalog, 'profile', fixture_only)
            with pytest.raises(SliceError) as error:
                run_slice(_CUBE, work / 'wrong-hash', opts(candidate) | {'profileHash': _STOCK_SHA})
            assert error.value.code == 'profile_changed' and not (work / 'wrong-hash').exists()
            native = run_slice(_CUBE, work / 'three', opts(candidate))
        b, after = _readback(native, work / 'three', candidate, 3)
        _require(json_bytes(b) == json_bytes(a | {'wall_loops': '3'}), 'Archive echo changed beyond the reviewed wall field.')
        for changed in (b | {'wall_loops': '2'}, b | {'wall_loops': 3}, {k: v for k, v in b.items() if k != 'wall_loops'}):
            with pytest.raises(SliceError) as error:
                bambu._check_settings(changed, candidate)
            assert error.value.code == 'effective_settings_mismatch'
        assert all(after['sampledTracksMm'][n][axis][:2] == before['sampledTracksMm'][n][axis]
                   for n in _LAYERS for axis in range(2))
        assert after['previewSha256'] != before['previewSha256']
    assert not work.exists() and catalog.profile is original
    print(json_bytes({'scope': 'fixture-only', 'inputSha256': _CUBE_SHA, 'variant': _VARIANT, 'runner': _RUNNER,
                      'changedSettings': ['wall_loops'], 'samples': [before, after]}).decode().rstrip())
