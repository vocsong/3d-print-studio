"""Opt-in Uvicorn factory for the local slice retry browser test only."""

import errno
import os
import sys
from pathlib import Path

from services.api.adapters import slicers
from services.api.app import create_app as create_studio
from services.api.auth import MemorySecrets
from services.api.core import ApiError, digest
from services.api.domain import slice_integration
from services.api.settings import Settings


def create_app():
    cfg = Settings.from_env()
    state = cfg.state
    root = os.environ.get('STUDIO_E2E_TEMP_ROOT')
    guard_file = getattr(sys.modules.get('sitecustomize'), '__file__', '')
    if (not guard_file or Path(guard_file).resolve() != Path(__file__).with_name('sitecustomize.py').resolve()
            or cfg.secure or not cfg.simulator or not cfg.origin.startswith('http://127.0.0.1:')
            or not root or not state.is_absolute() or not state.name.startswith('se2e-')
            or not state.is_dir() or state.is_symlink() or state.is_junction()
            or state.resolve().parent != Path(root).resolve()):
        raise RuntimeError('The retry fixture requires guarded loopback and disposable E2E state.')

    profile = {
        'id': 'fixture-retry-pla', 'label': 'Synthetic retry PLA', 'engine': 'e2e-synthetic', 'variant': 'e2e-retry',
        'machine': 'E2E fixture', 'material': 'PLA', 'nozzleMm': 0.4, 'layerHeightMm': 0.2, 'bedType': 'Textured PEI',
        'presets': {}, 'effectiveHashes': {}, 'sourceHashes': {}, 'usedFilaments': [1], 'upstreamFilamentId': '1',
        'approvedFor': 'local-slice-review',
    }
    profile['profileHash'] = digest(profile)

    def profiles(_config):
        return [profile.copy()]

    def preparation_profiles(_config):
        return [profile | {'buildEnvelopeMm': {'min': [0, 0, 0], 'max': [256, 256, 256]},
                           'processReview': slicers.process_review({})}]

    first_slice = True

    def fail_slice(data, _work, _checkpoint, *, timeout):
        nonlocal first_slice
        assert data['kind'] == 'slice' and timeout > 0
        for option, field in (('profileId', 'id'), ('engine', 'engine'), ('variant', 'variant'), ('profileHash', 'profileHash')):
            assert data['options'][option] == profile[field]
        if first_slice:
            first_slice = False  # The test restarts the service only after both jobs are terminal.
            raise OSError(errno.ENOSPC, 'Synthetic slice volume full.')
        raise ApiError('FIXTURE_SLICE_FAILED', 'Synthetic non-retryable slice failure.', 422)

    slicers.profiles = profiles
    slicers.preparation_profiles = preparation_profiles
    # Only slice computation is replaced. Import, job classification, and SQLite writes stay real.
    slice_integration.compute = fail_slice
    return create_studio(cfg, secret_store=MemorySecrets())
