"""Opt-in wall calibration proof through HTTP, SQLite and the real local slicer child."""

from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import pytest
from fastapi.testclient import TestClient
from test_slicer_wall_count_probe import (
    _BOUNDS, _CUBE, _CUBE_SHA, _GCODE_LIMIT, _LAYERS, _PRESET, _RUNNER, _STOCK_SHA, _VARIANT,
    _check_unconditional_body, _wall_tracks,
)
from test_stock_quality_worker import _asset
from test_studio import AUTH, request, slice_profile_ref

from scripts.slicer_reference import check_placed_cuboids
from services.api.adapters.slicers import SliceError, bambu, catalog, toolpath
from services.api.adapters.slicers.package import Package
from services.api.adapters.slicers.presets import PROFILE_LIMIT, bounded_read, json_bytes, load_json
from services.api.adapters.slicers.toolpath import Envelope
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import digest, json_text
from services.api.domain import computation
from services.api.settings import Settings
from tests.fixtures import wall_calibration

_PROFILE = 'fixture-only-pla-wall-calibration'
_BASE = 'fixture/base-profile'
_RECEIPT = 'fixture/calibration-receipt'
_DISPLAY = {'buildEnvelopeMm', 'processReview', 'advancedReview'}


def _choice(client, resolved):
    choice, = (p for p in request(client, 'GET', '/profiles') if p['id'] == _PROFILE)
    assert choice['processReview']['wallLoops'] == 3
    assert (choice['engine'], choice['variant'], choice['material']) == ('bambu', _VARIANT, 'PLA')
    sources = choice['sourceHashes']
    assert sources[_BASE] == _STOCK_SHA and re.fullmatch(r'[0-9a-f]{64}', sources[_RECEIPT])
    assert {key: value for key, value in choice.items() if key not in _DISPLAY} == resolved.info
    return choice


def _no_printer_writes(conn):
    for table in ('printers', 'print_intents', 'printer_preflights', 'print_attempts', 'printer_job_actions'):
        assert conn.execute(f'SELECT count(*) FROM {table}').fetchone()[0] == 0, table


def _no_slice_outputs(conn):
    assert conn.execute('SELECT id FROM slice_artifacts').fetchall() == []
    assert conn.execute("SELECT id FROM assets WHERE kind IN ('slice', 'toolpath')").fetchall() == []
    _no_printer_writes(conn)


def _admit(app, client, project_id, endpoint, body, profile):
    queued = request(client, 'POST', endpoint, json=body, expected=202)
    assert (queued['state'], queued['attempts']) == ('queued', 0)
    expected = body | {'projectId': project_id, 'options': {}, 'profileSnapshot': profile}
    with app.state.db.read() as conn:
        row = conn.execute('SELECT payload FROM jobs WHERE id=?', (queued['id'],)).fetchone()
        assert row['payload'] == json_text(expected)
    row = app.state.studio.jobs._claim()
    assert (row['id'], row['state'], row['attempts'], row['payload']) == (queued['id'], 'running', 1, json_text(expected))
    return row


def _check_child(app, launch, scene, profile):
    data, process = launch
    assert process.returncode == 0 and data['kind'] == 'slice'
    assert data['scene'] == scene and data['plate'] == '1'
    assert data['options'] == slice_profile_ref(profile) | {
        'config': app.state.studio.slicers, 'plate': 1, 'usedFilaments': [1], 'profileSnapshotHash': digest(profile),
    }


def _readback(client, result, profile, record):
    proof, summary, diag = (result[key] for key in ('provenance', 'summary', 'diagnostics'))
    assert result['scope'] == 'local-slice-review' and result['plate'] == 1
    snapshot_hash = digest(proof['profile'])
    assert snapshot_hash == digest(profile.info)
    assert result['profile'] == profile.info | {'plateType': 'textured_plate'}
    assert proof['engine'] == {key: record[key] for key in ('id', 'variant', 'version', 'fingerprints', 'recipe', 'runner')}
    assert proof['engine']['runner'] == _RUNNER and diag['exitCode'] == 0 and diag['visibleWindow'] is False
    assert summary['objectCount'] == summary['plate'] == 1 and summary['usedFilaments'] == [1]
    assert summary['boundsMm'] == {'min': list(_BOUNDS[0]), 'max': list(_BOUNDS[1])}
    assert result['filaments'] == [{'projectFilamentId': 'profile-filament-1', 'material': 'PLA', 'used': True,
                                    'index': 0, 'assignment': 'selected_profile'}]
    assert result['artifactSha256'] == proof['artifactSha256'] and result['internalPath'] == bambu.INTERNAL_PATH
    archive = _asset(client, result['assetId'], 'model/3mf', 4 * 1024**2, proof['artifactSha256'])
    preview = _asset(client, result['previewAssetId'], 'application/json', 4 * 1024**2, proof['previewSha256'])
    with Package(archive) as pkg:
        check_placed_cuboids(pkg, (_BOUNDS,))
        settings = pkg.read(bambu.SETTINGS_PATH, PROFILE_LIMIT)
        gcode = pkg.read(bambu.INTERNAL_PATH, _GCODE_LIMIT)
    assert proof['archive'] == {'settingsPath': bambu.SETTINGS_PATH, 'settingsSha256': sha256(settings).hexdigest(),
                                'gcodePath': bambu.INTERNAL_PATH, 'gcodeSha256': sha256(gcode).hexdigest()}
    applied = load_json(settings)
    assert applied.get('wall_loops') == '3' and applied.get('print_settings_id') == _PRESET
    _check_unconditional_body(gcode)
    parsed = toolpath.parse(gcode, profile.envelope, 1, record['version'], expected_objects=1)
    assert json_bytes(parsed) == preview
    layers = parsed['layers']
    assert len(layers) == summary['layerCount'] == 100
    tracks = {n: _wall_tracks(parsed['legend'], layers[n - 1]['segments'], 3) for n in _LAYERS}
    return {key: proof[key] for key in ('inputSha256', 'stagedInputSha256', 'artifactSha256', 'previewSha256', 'archive')} | {
        'profileSnapshotHash': snapshot_hash, 'sampledTracksMm': tracks,
    }


def _exercise(app, client, exe, record, home, launches):
    jobs = app.state.studio.jobs
    marker = home / wall_calibration.NATIVE_COUNT_FILE

    def set_mode(mode):
        (home / wall_calibration.MODE_FILE).write_bytes(mode.encode('ascii') + b'\n')

    cube = bounded_read(_CUBE, 64 * 1024)
    assert sha256(cube).hexdigest() == _CUBE_SHA
    imported = request(client, 'POST', '/imports', expected=202, files={'file': ('calibration-cube.3mf', cube, 'model/3mf')})
    row = jobs._claim()
    assert row['id'] == imported['id']
    jobs._execute(row)
    imported = request(client, 'GET', '/jobs/' + row['id'])
    assert imported['state'] == 'completed' and imported['attempts'] == 1
    project_id = imported['result']['projectId']
    with app.state.db.read() as conn:
        original = conn.execute('SELECT sha256 FROM assets WHERE id=?', (imported['result']['originalAssetId'],)).fetchone()
        assert original['sha256'] == _CUBE_SHA
        scene = json.loads(conn.execute('SELECT scene FROM revisions WHERE project_id=? AND number=1', (project_id,)).fetchone()['scene'])
    assert len(scene['objects']) == len(scene['plates']) == 1
    endpoint = f'/projects/{project_id}/slices'

    def profile():
        return catalog.profile(exe, record, _PROFILE)

    set_mode('initial')
    initial = profile()
    choice = _choice(client, initial)
    body = {'expectedRevision': 1, 'plate': '1', **slice_profile_ref(choice)}
    assert request(client, 'POST', endpoint, json=body | {'options': {'wall_loops': '3'}}, expected=422)[
        'code'] == 'UNSUPPORTED_SLICE_SETTINGS'
    assert request(client, 'POST', endpoint, json=body | {'profileSnapshotHash': digest(initial.info)}, expected=422)[
        'code'] == 'INVALID_REQUEST'
    for wrong_hash in (_STOCK_SHA, initial.info['sourceHashes'][_RECEIPT]):
        assert request(client, 'POST', endpoint, json=body | {'profileHash': wrong_hash}, expected=409)[
            'code'] == 'SLICE_PROFILE_CHANGED'

    set_mode('reissued')
    renewed = profile()
    _choice(client, renewed)
    assert renewed.effective == initial.effective
    assert renewed.info['profileHash'] != initial.info['profileHash']
    assert renewed.info['sourceHashes'][_RECEIPT] != initial.info['sourceHashes'][_RECEIPT]
    assert request(client, 'POST', endpoint, json=body, expected=409)['code'] == 'SLICE_PROFILE_CHANGED'
    with app.state.db.read() as conn:
        assert [r['id'] for r in conn.execute('SELECT id FROM jobs')] == [imported['id']]
        _no_slice_outputs(conn)
    assert jobs._claim() is None and not marker.exists()
    assert [data['kind'] for data, _ in launches] == ['import']

    failures = {'reissued': 'profile_changed', 'wrong-base': 'profile_unapproved', 'metadata-drift': 'profile_changed'}
    for mode, code in failures.items():
        set_mode('initial')
        row = _admit(app, client, project_id, endpoint, body, initial.info)
        # Change the test catalogue after claim, before the supervisor starts a fresh child.
        set_mode(mode)
        if mode == 'wrong-base':
            with pytest.raises(SliceError) as refused:
                profile()
            assert refused.value.code == code
        elif mode == 'metadata-drift':
            drift = profile()
            _choice(client, drift)
            assert drift.effective == initial.effective and drift.info['profileHash'] == initial.info['profileHash']
            assert digest(drift.info) != digest(initial.info)
        jobs._execute(row)
        terminal = request(client, 'GET', '/jobs/' + row['id'])
        assert (terminal['state'], terminal['attempts'], terminal['result']) == ('failed', 1, None), mode
        assert terminal['error']['code'] == code, mode
        assert not marker.exists(), mode
        _check_child(app, launches[-1], scene, initial.info)
        with app.state.db.read() as conn:
            saved = conn.execute('SELECT state,result,error FROM jobs WHERE id=?', (row['id'],)).fetchone()
            assert (saved['state'], saved['result'], json.loads(saved['error'])['code']) == ('failed', None, code)
            _no_slice_outputs(conn)

    set_mode('initial')
    row = _admit(app, client, project_id, endpoint, body, initial.info)
    jobs._execute(row)
    completed = request(client, 'GET', '/jobs/' + row['id'])
    assert completed['state'] == 'completed' and completed['attempts'] == 1 and completed['error'] is None
    assert bounded_read(marker, 8) == b'1\n'
    assert [data['kind'] for data, _ in launches] == ['import'] + ['slice'] * (len(failures) + 1)
    _check_child(app, launches[-1], scene, initial.info)
    result = completed['result']
    assert (result['id'], result['projectId'], result['revision'], result['projectPlate']) == (row['id'], project_id, 1, '1')
    proof = result['provenance']
    assert result['sliceFingerprint'] == digest({'scene': scene, 'projectId': project_id, 'revision': 1, 'plate': '1',
                                                'options': {}, 'profile': initial.info, 'engine': proof['engine'],
                                                'inputSha256': proof['inputSha256']})
    with app.state.db.read() as conn:
        saved, = conn.execute('SELECT id, asset_id, preview_asset_id, payload FROM slice_artifacts')
        assert tuple(saved) == (row['id'], result['assetId'], result['previewAssetId'], json_text(result))
        assert {r['id']: r['sha256'] for r in conn.execute("SELECT id,sha256 FROM assets WHERE kind IN ('slice', 'toolpath')")} == {
            result['assetId']: proof['artifactSha256'], result['previewAssetId']: proof['previewSha256'],
        }
        _no_printer_writes(conn)
    receipt = _readback(client, result, initial, record)
    return receipt | {'fixtureSha256': _CUBE_SHA, 'variant': _VARIANT, 'runner': _RUNNER, 'refusals': failures,
                      'profileHash': initial.info['profileHash'], 'nativeInvocations': 1,
                      'calibrationReceiptSha256': initial.info['sourceHashes'][_RECEIPT]}


def test_wrong_base_receipt_is_compared_with_the_resolved_base(tmp_path, monkeypatch):
    record, = (r for r in catalog.records() if r['variant'] == _VARIANT)
    calls = []
    installed = catalog.Profile({'id': wall_calibration.STOCK_ID, 'variant': _VARIANT, 'profileHash': _STOCK_SHA},
                                {}, Envelope((256, 256, 256)))

    def resolve_stock(_exe, base_record, selection):
        calls.append((base_record, selection))
        return installed

    monkeypatch.setattr(catalog, 'profile', resolve_stock)
    home = tmp_path.resolve()
    with wall_calibration.install(home):
        (home / wall_calibration.MODE_FILE).write_bytes(b'wrong-base\n')
        with pytest.raises(SliceError) as error:
            catalog.profile(Path('fixture-only'), record, _PROFILE)
        assert error.value.code == 'profile_unapproved'
    assert calls == [(record, wall_calibration.STOCK_ID)]
    assert not (home / wall_calibration.NATIVE_COUNT_FILE).exists()


@pytest.mark.skipif(os.environ.get('VOCS_RUN_WALL_CALIBRATION') != '1',
                    reason='opt in to the pinned Windows Bambu wall calibration worker')
def test_wall_calibration_through_http_and_native_worker(monkeypatch):
    records = catalog.records()
    assert all(p['id'] != _PROFILE for record in records for p in record.get('profiles', ()))
    record, = (record for record in records if record['variant'] == _VARIANT)
    exe = catalog.verify({}, record)
    with TemporaryDirectory(prefix='v3-wall-cal-') as directory, monkeypatch.context() as patch:
        home = Path(directory).resolve()
        child_repo = wall_calibration.prepare_child(home)
        launches = []

        def observe_launch(command, **kwargs):
            assert command[:3] == [sys.executable, '-m', 'services.workers.runner']
            assert kwargs['env']['PYTHONPATH'] == str(child_repo)
            data = load_json(bounded_read(Path(command[3]), PROFILE_LIMIT))
            child = subprocess.Popen(command, **kwargs)
            launches.append((data, child))
            return child

        patch.setattr(computation, 'REPO', child_repo)
        patch.setattr(computation, 'subprocess', SimpleNamespace(Popen=observe_launch, DEVNULL=subprocess.DEVNULL))
        app = create_app(Settings(home / 'state', slicers={'bambuExecutable': str(exe)}),
                         secret_store=MemorySecrets(), start_workers=False)
        with TestClient(app) as client:
            request(client, 'GET', '/profiles', expected=401)
            request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
            default = request(client, 'GET', '/profiles')
            assert any(p['profileHash'] == _STOCK_SHA and p['processReview']['wallLoops'] == 2 for p in default)
            assert _PROFILE not in {p['id'] for p in default}
            with wall_calibration.install(home):
                receipt = _exercise(app, client, exe, record, home, launches)
            assert request(client, 'GET', '/profiles') == default
    print('wall-calibration-worker', json_text(receipt))
