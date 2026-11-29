"""One native, test-only PLA plate; no catalog enablement or same-build GUI claim."""

from collections import Counter
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZipInfo

import pytest
from fastapi.testclient import TestClient
from test_studio import AUTH, request, slice_profile_ref, wait_job

from services.api.adapters.slicers import bambu, catalog, toolpath
from services.api.adapters.slicers.package import (
    CORE, CT, MODEL, MODEL_REL, MODEL_TYPE, REL, RELS_TYPE, ROOT_RELS, TYPES, ZIP_BYTES, Package, meshes,
)
from services.api.adapters.slicers.presets import PROFILE_LIMIT, bounded_read, json_bytes, load_json
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import REPO, digest
from services.api.domain import computation
from services.api.settings import Settings

_VERSION = '02.09.01.70'
_VARIANT = f'bambu-win-x64-{_VERSION}'
_STANDARD = 'bambu-p2s-04-pla-standard'
_CANDIDATE = 'bambu-p2s-04-pla-stock-quality-probe'
_PROCESS = '0.20mm High Quality @BBL P2S'
_LEAF = f'process/{_PROCESS}.json'
_LEAF_SHA = '2137d0040c3f24ac92d1a01179d540b3fc1b4ff9d2bb2084ef3d5d05df4f99c4'
_PROCESS_SHA = '65fe1bded735f8a87c9c68df6e25016b294afc8c45c5b58c713de98405a2c9d3'
_PROFILE_SHA = '038d5364bdb1131da83e3f540e5b68a70e67c59d755fc1fbff2e7e97526def4f'
_FIXTURE_SHA = 'ba1a9d3ef00144016099a3bc7c343b24213d1a036ee95a26c3294e3023735365'
_ECHOES = set('default_acceleration inner_wall_speed internal_solid_infill_speed outer_wall_acceleration '
              'outer_wall_speed overhang_1_4_speed overhang_2_4_speed overhang_3_4_speed prime_tower_brim_width '
              'prime_tower_width sparse_infill_pattern sparse_infill_speed top_surface_speed'.split())
_BOXES = {'short': ((70, 80, 0), (86, 92, 8)), 'tall': ((140, 130, 0), (160, 146, 14))}
_CORNERS = ((0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1))
_FACES = ((0, 2, 1), (0, 3, 2), (0, 1, 5), (0, 5, 4), (1, 2, 6), (1, 6, 5),
          (2, 3, 7), (2, 7, 6), (3, 0, 4), (3, 4, 7), (4, 5, 6), (4, 6, 7))


def _plate():
    # Fixed ZIP headers and only standard geometry; never use a vendor project/preset as input.
    model = ET.Element('model', xmlns=CORE[1:-1], unit='millimeter')
    resources, build = ET.SubElement(model, 'resources'), ET.SubElement(model, 'build')
    for i, (name, (lo, hi)) in enumerate(_BOXES.items(), 1):
        obj = ET.SubElement(resources, 'object', id=str(i), type='model', name=name)
        mesh = ET.SubElement(obj, 'mesh')
        vertices, triangles = ET.SubElement(mesh, 'vertices'), ET.SubElement(mesh, 'triangles')
        for corner in _CORNERS:
            xyz = {axis: str(a + c * (b - a)) for axis, a, b, c in zip('xyz', lo, hi, corner, strict=True)}
            ET.SubElement(vertices, 'vertex', xyz)
        for a, b, c in _FACES:
            ET.SubElement(triangles, 'triangle', v1=str(a), v2=str(b), v3=str(c))
        ET.SubElement(build, 'item', objectid=str(i))
    types = ET.Element('Types', xmlns=TYPES[1:-1])
    for ext, mime in [('rels', RELS_TYPE), ('model', MODEL_TYPE)]:
        ET.SubElement(types, 'Default', Extension=ext, ContentType=mime)
    rel = ET.Element('Relationships', xmlns=REL[1:-1])
    ET.SubElement(rel, 'Relationship', Id='model', Type=MODEL_REL, Target='/' + MODEL)
    out = BytesIO()
    with ZipFile(out, 'w') as archive:
        for name, node in [(CT, types), (ROOT_RELS, rel), (MODEL, model)]:
            archive.writestr(ZipInfo(name), ET.tostring(node, encoding='utf-8', xml_declaration=True))
    return out.getvalue()


def test_stock_quality_worker_does_not_change_the_production_catalog():
    records = catalog.records()
    pinned = next(record for record in records if record['variant'] == _VARIANT)
    assert {entry['id'] for entry in pinned['profiles']} == {_STANDARD, 'bambu-p2s-04-petg-standard'}
    for record in records:
        assert _LEAF not in record.get('presetFingerprints', {})
        assert all(entry['id'] != _CANDIDATE and entry['presets']['process'] != _PROCESS
                   for entry in record.get('profiles', []))


def _asset(client, asset_id, mime, limit, expected_sha):
    data = bytearray()
    with client.stream('GET', '/api/v1/assets/' + asset_id) as response:
        assert response.status_code == 200 and response.headers['content-type'] == mime
        size = int(response.headers['content-length'])
        assert 0 < size <= limit
        for chunk in response.iter_bytes(64 * 1024):
            data.extend(chunk)
            assert len(data) <= size
    assert len(data) == size and sha256(data).hexdigest() == expected_sha
    return bytes(data)


def _check_preview(preview, summary):
    layers = preview['layers']
    assert preview['plate'] == 1 and preview['coordinateSpace'] == 'machine' and preview['units'] == 'mm'
    assert preview['segmentColumns'] == ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId']
    assert len(layers) == summary['layerCount'] == 70 <= toolpath.MAX_LAYERS
    segments = sum(len(layer['segments']) for layer in layers)
    assert 0 < segments == preview['segmentCount'] == summary['segmentCount'] <= toolpath.MAX_SEGMENTS
    object_ids, layer_counts, deposited = {}, Counter(), Counter()
    for i, layer in enumerate(layers, 1):
        assert layer['index'] == i - 1
        assert (layer['z'], layer['height']) == pytest.approx((i * .2, .2), abs=.005)
        seen = set()
        for x0, y0, z0, x1, y1, z1, _, slot, object_id in layer['segments']:
            if slot is None:
                continue  # travel between the objects is allowed, deposition is not
            assert slot == 1 and type(object_id) is int
            assert max(abs(z0 - layer['z']), abs(z1 - layer['z'])) <= .005
            hits = [name for name, (lo, hi) in _BOXES.items()
                    if lo[0] - .005 <= min(x0, x1) <= max(x0, x1) <= hi[0] + .005
                    and lo[1] - .005 <= min(y0, y1) <= max(y0, y1) <= hi[1] + .005]
            assert len(hits) == 1, f'Deposition outside both disjoint XY regions on layer {i}'
            name = hits[0]
            assert object_ids.setdefault(name, object_id) == object_id
            deposited[name] += 1
            seen.add(name)
        assert seen == ({'short', 'tall'} if i <= 40 else {'tall'}), f'Wrong objects depositing on layer {i}'
        layer_counts.update(seen)
    assert len(set(object_ids.values())) == 2
    assert layer_counts == {'short': 40, 'tall': 70}
    assert 0 < preview['depositionMoveCount'] <= sum(deposited.values()) <= segments
    return {name: {'layers': layer_counts[name], 'depositedChords': deposited[name], 'topMm': hi[2]}
            for name, (_, hi) in _BOXES.items()}


def _check_outputs(client, result, candidate, effective_process):
    summary, native = result['summary'], result['provenance']
    assert result['scope'] == 'local-slice-review' and result['plate'] == summary['plate'] == 1
    assert result['internalPath'] == bambu.INTERNAL_PATH and result['artifactSha256'] == native['artifactSha256']
    assert result['filaments'] == [{'projectFilamentId': 'profile-filament-1', 'material': 'PLA', 'used': True,
                                    'index': 0, 'assignment': 'selected_profile'}]
    assert summary['objectCount'] == 2 and summary['usedFilaments'] == [1]
    assert len(summary['filaments']) == 1 and summary['filaments'][0]['engineToolIndex'] == 0
    archive = _asset(client, result['assetId'], 'model/3mf', ZIP_BYTES, native['artifactSha256'])
    preview_bytes = _asset(client, result['previewAssetId'], 'application/json', 96 * 1024**2, native['previewSha256'])
    with Package(archive) as pkg:
        pkg.check_root()
        assert pkg.zip.testzip() is None
        actual = sorted(meshes(pkg, input_only=False), key=lambda obj: obj.low[0])
        for obj, (lo, hi) in zip(actual, _BOXES.values(), strict=True):
            assert obj.faces == 12
            assert obj.low == pytest.approx(lo, abs=.025) and obj.high == pytest.approx(hi, abs=.025)
        assert {name for name in pkg.names if name.endswith('.gcode')} == {bambu.INTERNAL_PATH}
        settings = pkg.read(bambu.SETTINGS_PATH, PROFILE_LIMIT)
        gcode = pkg.read(bambu.INTERNAL_PATH)
    assert native['archive'] == {'settingsPath': bambu.SETTINGS_PATH, 'settingsSha256': sha256(settings).hexdigest(),
                                 'gcodePath': bambu.INTERNAL_PATH, 'gcodeSha256': sha256(gcode).hexdigest()}
    applied = load_json(settings)
    assert applied['print_settings_id'] == _PROCESS
    assert not [key for key in sorted(_ECHOES) if applied.get(key) != effective_process[key]]
    parsed = toolpath.parse(gcode, candidate.envelope, 1, _VERSION, expected_objects=2)
    assert sha256(json_bytes(parsed)).hexdigest() == native['previewSha256'], 'Preview does not match archived G-code'
    preview = load_json(preview_bytes)
    return {'archiveBytes': len(archive), 'archiveSha256': native['artifactSha256'], 'previewBytes': len(preview_bytes),
            'previewSha256': native['previewSha256'], 'gcodeSha256': native['archive']['gcodeSha256'],
            'layers': summary['layerCount'], 'segments': summary['segmentCount'],
            'depositionMoves': preview['depositionMoveCount'], 'objects': _check_preview(preview, summary),
            'estimatedSeconds': summary['estimatedSeconds'], 'estimatedGrams': summary['estimatedGrams'],
            'processFieldEchoes': len(_ECHOES)}


@pytest.mark.skipif(os.environ.get('VOCS_RUN_STOCK_QUALITY') != '1',
                    reason='set VOCS_RUN_STOCK_QUALITY=1 on the pinned Windows x64 host for the stock-quality worker')
def test_stock_quality_pla_through_http_and_native_worker(monkeypatch):
    records = catalog.records()
    record = next(row for row in records if row['variant'] == _VARIANT)
    standard = next(entry for entry in record['profiles'] if entry['id'] == _STANDARD)
    entry = {**standard, 'id': _CANDIDATE, 'label': 'Test-only stock High Quality',
             'presets': standard['presets'] | {'process': _PROCESS},
             'effectiveFingerprints': standard['effectiveFingerprints'] | {'process': _PROCESS_SHA}}
    extended = record | {'profiles': [*record['profiles'], entry],
                         'presetFingerprints': record['presetFingerprints'] | {_LEAF: _LEAF_SHA}}
    exe = catalog.verify({}, record)
    original = catalog.profile(exe, record, _STANDARD)
    candidate = catalog.profile(exe, extended, _CANDIDATE)
    assert candidate.info['sourceHashes'][_LEAF] == _LEAF_SHA and candidate.info['profileHash'] == _PROFILE_SHA
    assert all(candidate.effective[role] == original.effective[role] for role in ('machine', 'filament'))
    stock, effective = (load_json(p.effective['process']) for p in (original, candidate))
    changed = {key for key in stock.keys() | effective.keys() if stock.get(key) != effective.get(key)}
    assert changed - {'name', 'setting_id', 'description'} == _ECHOES

    plate = _plate()
    assert sha256(plate).hexdigest() == _FIXTURE_SHA
    with TemporaryDirectory(prefix='v3-quality-') as directory, monkeypatch.context() as parent:
        home = Path(directory).resolve()
        # A fresh Python child won't inherit monkeypatches. Its byte-for-byte services copy
        # has only a different catalog data file, not a different executable/recipe/validator.
        source = home / 'child'
        shutil.copytree(REPO / 'services', source / 'services', ignore=shutil.ignore_patterns('__pycache__', '*.pyc'))
        manifest = source / 'profiles' / 'slicer-capabilities.json'
        manifest.parent.mkdir()
        manifest.write_bytes(json_bytes({'schemaVersion': 1, 'engines': [extended if row is record else row for row in records]}))
        launches = []

        def observe_launch(command, **kwargs):
            assert command[:3] == [sys.executable, '-m', 'services.workers.runner']
            assert kwargs['env']['PYTHONPATH'] == str(source)
            data = load_json(bounded_read(Path(command[3]), PROFILE_LIMIT))
            child = subprocess.Popen(command, **kwargs)
            launches.append((data, child))
            return child

        parent.setattr(computation, 'REPO', source)
        parent.setattr(computation, 'subprocess', SimpleNamespace(Popen=observe_launch, DEVNULL=subprocess.DEVNULL))
        # Do not start provider or printer runtimes. The slice below uses the real job loop.
        app = create_app(Settings(home / 'state', slicers={'bambuExecutable': str(exe)}),
                         secret_store=MemorySecrets(), start_workers=False)
        jobs = app.state.studio.jobs
        with TestClient(app) as client:
            request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
            project = request(client, 'POST', '/projects', json={'title': 'Synthetic unequal-height PLA plate'}, expected=201)
            path = f"/projects/{project['id']}"
            queued = request(client, 'POST', '/imports', expected=202, data={'projectId': project['id']},
                             files={'file': ('stock-quality-plate.3mf', plate, 'model/3mf')})
            row = jobs._claim()
            assert row['id'] == queued['id']
            jobs._execute(row)
            wait_job(client, queued, timeout=5)
            current = request(client, 'GET', path)
            assert project['currentRevision'] == 1 and current['currentRevision'] == 2
            assert len(current['scene']['objects']) == 2 and len(current['scene']['plates']) == 1
            with app.state.db.read() as conn:
                scene = json.loads(conn.execute('SELECT scene FROM revisions WHERE project_id=? AND number=2',
                                                (project['id'],)).fetchone()['scene'])
            endpoint = path + '/slices'
            body = {'expectedRevision': 2, 'plate': '1', **slice_profile_ref(candidate.info)}
            assert _CANDIDATE not in {p['id'] for p in request(client, 'GET', '/profiles')}
            assert request(client, 'POST', endpoint, json=body, expected=409)['code'] == 'PROFILE_UNAVAILABLE'

            with monkeypatch.context() as patch:
                patch.setattr(catalog, '_MANIFEST', manifest)
                choice = next(p for p in request(client, 'GET', '/profiles') if p['id'] == _CANDIDATE)
                assert {key: choice[key] for key in candidate.info} == candidate.info
                caps = request(client, 'GET', '/capabilities')['slicers']
                assert caps['transmit'] is False
                assert caps['limitations']['guiParityVerified'] is caps['limitations']['customSettings'] is False
                body = {'expectedRevision': 2, 'plate': '1', **slice_profile_ref(choice)}
                stale = [('expectedRevision', 1, 'STALE_PROJECT_REVISION'),
                         ('variant', 'bambu-win-stale', 'SLICE_PROFILE_CHANGED'),
                         ('profileHash', '0' * 64, 'SLICE_PROFILE_CHANGED')]
                for field, value, code in stale:
                    denied = request(client, 'POST', endpoint, json=body | {field: value}, expected=409)
                    assert denied['code'] == code
                with app.state.db.read() as conn:
                    assert conn.execute("SELECT id FROM jobs WHERE kind='slice'").fetchall() == []
                    assert conn.execute('SELECT id FROM slice_artifacts').fetchall() == []
                assert jobs._claim() is None
                assert [data['kind'] for data, _ in launches] == ['import']

                queued = request(client, 'POST', endpoint, expected=202, json=body)
                assert queued['state'] == 'queued' and queued['attempts'] == 0
                with app.state.db.read() as conn:
                    row = conn.execute('SELECT payload FROM jobs WHERE id=?', (queued['id'],)).fetchone()
                    assert json.loads(row['payload']) == body | {'projectId': project['id'], 'options': {},
                                                                'profileSnapshot': candidate.info}
                # A different revision becomes current before the supervised worker starts.
                # The accepted revision must still yield the exact two-object plate, not this empty scene.
                restored = request(client, 'POST', path + '/history/restore', json={'revision': 1, 'expectedRevision': 2})
                assert restored['currentRevision'] == 3 and restored['scene']['objects'] == []
                jobs.start()
                try:
                    complete = wait_job(client, queued, timeout=155)
                finally:
                    jobs.close()
                assert complete['attempts'] == 1 and complete['error'] is None

            assert _CANDIDATE not in {p['id'] for p in request(client, 'GET', '/profiles')}
            assert [data['kind'] for data, _ in launches] == ['import', 'slice']
            data, worker = launches[-1]
            assert worker.returncode == 0 and data['scene'] == scene and data['plate'] == '1'
            assert data['options'] == slice_profile_ref(candidate.info) | {
                'config': app.state.studio.slicers, 'profileSnapshotHash': digest(candidate.info), 'plate': 1, 'usedFilaments': [1],
            }
            assert data['options']['config']['bambuExecutable'] == str(exe)
            result = complete['result']
            proof = result['provenance']
            assert result['revision'] == 2 and result['projectId'] == project['id'] and result['projectPlate'] == '1'
            assert proof['profile'] == candidate.info and result['profile'] == candidate.info | {'plateType': 'textured_plate'}
            assert proof['engine'] == {key: record[key] for key in ('id', 'variant', 'version', 'fingerprints', 'recipe', 'runner')}
            assert (proof['engine']['version'], proof['engine']['runner']) == (_VERSION, 'windows-appcontainer-v1')
            assert result['diagnostics']['exitCode'] == 0 and result['diagnostics']['visibleWindow'] is False
            assert result['sliceFingerprint'] == digest({'scene': scene, 'projectId': project['id'], 'revision': 2,
                                                         'plate': '1', 'options': {}, 'profile': candidate.info,
                                                         'engine': proof['engine'], 'inputSha256': proof['inputSha256']})
            receipt = _check_outputs(client, result, candidate, effective)
            print('stock-quality-worker', json.dumps(receipt | {'fixtureSha256': _FIXTURE_SHA,
                                                                'profileSha256': _PROFILE_SHA}, sort_keys=True))
