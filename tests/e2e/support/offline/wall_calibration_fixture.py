"""Opt-in Uvicorn factory for the offline wall calibration browser test only."""

import os
import sys
from contextlib import asynccontextmanager
from pathlib import Path

from services.api.adapters.printers import AdapterError
from services.api.adapters.sources.egress import ExternalFailure
from services.api.app import create_app as create_studio
from services.api.auth import MemorySecrets
from services.api.domain import computation
from services.api.routes import printer
from services.api.settings import Settings


class _OfflineTransport:
    def json(self, *args, **kwargs):
        raise ExternalFailure('FIXTURE_OFFLINE')

    download = json


def create_app():
    cfg = Settings.from_env()
    state = cfg.state
    root = os.environ.get('STUDIO_E2E_TEMP_ROOT')
    guard = sys.modules.get('sitecustomize')
    guard_file = getattr(guard, '__file__', None)
    if (os.environ.get('STUDIO_E2E_WALL_CALIBRATION') != '1'
            or not callable(getattr(guard, 'loopback_only', None)) or not guard_file
            or Path(guard_file).resolve() != Path(__file__).with_name('sitecustomize.py').resolve()
            or cfg.mode != 'development' or not cfg.simulator or not cfg.origin.startswith('http://127.0.0.1:')
            or not root or not Path(root).is_absolute() or not state.is_absolute() or not state.name.startswith('se2e-')
            or not state.is_dir() or state.is_symlink() or state.is_junction() or state.resolve() != state
            or state.parent != Path(root).resolve()):
        raise RuntimeError('Wall calibration requires explicit opt-in, guarded loopback and disposable E2E state.')

    from tests.fixtures.wall_calibration import install, prepare_child

    # The parent temp root is shared. It is only an admission check, never a fixture destination.
    child = prepare_child(state)
    app = create_studio(cfg, secret_store=MemorySecrets())
    app.state.external_transport = _OfflineTransport()
    production_lifespan = app.router.lifespan_context

    @asynccontextmanager
    async def lifespan(app):
        previous_repo, build_printer = computation.REPO, printer.build_printer

        def build_simulator_only(app):
            runtime = build_printer(app)
            adapter = runtime._adapter

            def simulator_only(row):
                if row['adapter'] != 'simulator':
                    raise AdapterError('FIXTURE_OFFLINE')
                return adapter(row)

            # Refuse before the printer runtime can acquire a physical device lock.
            runtime._adapter = simulator_only
            return runtime

        with install(state):
            computation.REPO, printer.build_printer = child, build_simulator_only
            try:
                async with production_lifespan(app):
                    yield
            finally:
                computation.REPO, printer.build_printer = previous_repo, build_printer

    app.router.lifespan_context = lifespan
    return app
