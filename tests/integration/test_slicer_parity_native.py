"""Opt-in peer controls only: two genuine headless CLI runs, never a GUI claim."""

import json
import os
from pathlib import Path
import subprocess
import sys

import pytest

from services.api.adapters.slicers import run_slice
from services.api.adapters.slicers.presets import file_hash

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / 'tests' / 'fixtures' / 'slicer-parity-geometry.3mf'
COMPARATOR = ROOT / 'scripts' / 'compare-slicer-parity'


@pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1', reason='opt in to pinned local CLI peers')
@pytest.mark.parametrize('material,segments', [('pla', 7842), ('petg', 14556)])
def test_pinned_cli_peers_calibrate_offline_comparator(tmp_path, material, segments):
    profile_id = f'bambu-p2s-04-{material}-standard'
    pairs = []
    args = ['--material', material]
    for side in ('cli', 'reference'):
        stage = tmp_path / side
        result = run_slice(FIXTURE, stage, {'engine': 'bambu', 'profileId': profile_id, 'plate': 1, 'usedFilaments': [1]})
        path = stage / result['artifact']
        digest = file_hash(path)
        assert digest == result['provenance']['artifactSha256']
        assert result['diagnostics']['visibleWindow'] is False
        pairs.append((side, path, digest, result))
        args.extend([f'--{side}', str(path), f'--{side}-sha256', digest])

    inspected = subprocess.run([sys.executable, '-IB', str(COMPARATOR), *args], cwd=ROOT,
                               capture_output=True, text=True, timeout=30)
    assert inspected.returncode == 0, inspected.stdout
    assert not inspected.stderr and str(tmp_path) not in inspected.stdout
    report = json.loads(inspected.stdout)
    assert report['status'] == 'comparison_matches' and report['manualReviewRequired'] and not report['guiParityVerified']
    assert report['fixtureSha256'] == file_hash(FIXTURE)
    assert report['profileId'] == profile_id and report['differentSettingsKeys'] == 0
    assert report['differences'] == []
    for side, path, digest, baseline in pairs:
        evidence = report[side]
        summary = baseline['summary']
        assert report['profileSha256'] == baseline['provenance']['profile']['profileHash']
        assert evidence['sha256'] == file_hash(path) == digest
        assert evidence['gcodeSha256'] == baseline['provenance']['archive']['gcodeSha256']
        assert evidence['segmentCount'] == summary['segmentCount'] == segments
        assert evidence['engineToolIndex'] == 0 and evidence['layerCount'] == summary['layerCount'] == 100
        # Embedded archive fields have less precision than the native receipt.
        assert abs(evidence['estimatedSeconds'] - summary['estimatedSeconds']) <= 2
        assert abs(evidence['estimatedGrams'] - summary['estimatedGrams']) <= .015
