import platform
import shutil
import sqlite3
import sys
from typing import Literal

import psutil
from fastapi import APIRouter, Request

from services.api.adapters.ai.conversation import PROVIDER as CHAT_PROVIDER
from services.api.adapters.ai.generation import PROVIDER as GENERATION_PROVIDER, restore_hold
from services.api.adapters.sources.catalogue import PROVIDERS
from services.api.contracts import Job, Shape
from services.api.domain.portability import cleanup_plan

router = APIRouter()


class WorkerDiagnostic(Shape):
    running: bool
    observedAt: str | None
    maxConcurrent: int


class SecretStoreDiagnostic(Shape):
    state: str
    itemAccessVerified: bool
    statusCode: int | None = None


class AssetTotals(Shape):
    count: int
    logicalBytes: int


class ProviderDiagnostic(Shape):
    id: str
    label: str
    route: Literal['assisted_import', 'native_search', 'indexed_search', 'conversation', 'generation']
    state: Literal['assisted_only', 'disabled', 'configured_not_checked', 'key_required', 'restore_hold']


class PrinterDiagnostic(Shape):
    id: str
    label: str
    adapter: Literal['simulator', 'p2s_lan']
    adapterVersion: str
    firmware: str | None
    identityVerified: bool
    connection: str
    fresh: bool
    observedAt: str | None
    cameraHealth: str
    features: dict[str, Literal['supported', 'unsupported', 'unverified']]
    unresolvedStart: str | None
    unresolvedControl: str | None
    restoreHeld: bool
    maintenanceState: str | None


class ServiceGap(Shape):
    seconds: int
    observedAt: str | None
    clock: Literal['monotonic', 'wall']


class ServiceTimingDiagnostic(Shape):
    state: Literal['sampling', 'no_gap_observed', 'gap_observed']
    lastGap: ServiceGap | None


class DiagnosticsReport(Shape):
    version: str
    operatingSystem: str
    release: str
    architecture: str
    python: str
    sqlite: str
    migrations: list[str]
    memoryBytes: int
    logicalCPUs: int | None
    diskFreeBytes: int
    assets: AssetTotals
    jobs: dict[str, int]
    worker: WorkerDiagnostic
    mode: str
    secretStore: str
    secretStoreHealth: SecretStoreDiagnostic
    restoredInstallation: bool
    serviceLifecycle: str
    serviceTiming: ServiceTimingDiagnostic
    developmentHost: bool
    printers: list[PrinterDiagnostic]
    providers: list[ProviderDiagnostic]


def report(app, workspace):
    """Export-safe host and aggregate statistics. Do not add owner/device/provider details here."""
    db = app.state.db
    with db.read() as conn:
        migrations = [r['name'] for r in conn.execute('SELECT name FROM schema_migrations ORDER BY name')]
        counts = {r['state']: r['count'] for r in conn.execute('SELECT state,COUNT(*) AS count FROM jobs WHERE workspace_id=? GROUP BY state', (workspace,))}
        assets = conn.execute('SELECT COUNT(*) AS count,COALESCE(SUM(size),0) AS total FROM assets WHERE workspace_id=?', (workspace,)).fetchone()
    worker = app.state.studio.jobs
    store = app.state.secrets
    health = getattr(store, 'health', None)
    store_health = health() if health else {'state': 'unknown', 'itemAccessVerified': False}
    from services.api.app import VERSION

    return {'version': VERSION, 'operatingSystem': platform.system(), 'release': platform.release(), 'architecture': platform.machine(),
            'python': platform.python_version(), 'sqlite': sqlite3.sqlite_version, 'migrations': migrations,
            'memoryBytes': psutil.virtual_memory().total, 'logicalCPUs': psutil.cpu_count(), 'diskFreeBytes': shutil.disk_usage(db.root).free,
            'assets': {'count': assets['count'], 'logicalBytes': assets['total']}, 'jobs': counts,
            'worker': {'running': bool(worker.thread and worker.thread.is_alive()), 'observedAt': worker.last_heartbeat, 'maxConcurrent': 1},
            'mode': app.state.settings.mode, 'secretStore': store.mode, 'secretStoreHealth': store_health,
            'restoredInstallation': (db.root / 'restore-hold').exists(), 'serviceLifecycle': 'LaunchAgent requires an active owner login on macOS.',
            'developmentHost': sys.platform != 'darwin'}


def _provider_diagnostics(db, workspace):
    # Read presence of local references, without resolving any credential or making a live check.
    with db.read() as conn:
        saved = {r['provider']: r for r in conn.execute('''SELECT provider,enabled,length(secret_ref)>0 AS has_key
                                                          FROM external_connections WHERE workspace_id=?''', (workspace,))}
    routes = [(ident, source.name, 'native_search' if source.native else 'assisted_import') for ident, source in PROVIDERS.items()]
    routes.extend([('brave', 'Brave Search', 'indexed_search'),
                   (CHAT_PROVIDER, 'OpenAI-compatible AI', 'conversation'), (GENERATION_PROVIDER, 'Meshy', 'generation')])
    result = []
    generation_held = restore_hold(db)
    for ident, label, route in routes:
        row = saved.get(ident)
        if route == 'assisted_import':
            state = 'assisted_only'
        elif ident == GENERATION_PROVIDER and generation_held:
            state = 'restore_hold'
        elif not row or not row['enabled']:
            state = 'disabled'
        else:
            state = 'configured_not_checked' if row['has_key'] else 'key_required'
        result.append({'id': ident, 'label': label, 'route': route, 'state': state})
    return result


@router.get('/diagnostics', response_model=DiagnosticsReport, response_model_exclude_unset=True)
def diagnostics(request: Request):
    app, workspace = request.app, request.state.workspace_id
    return {**report(app, workspace), 'serviceTiming': app.state.service_timing.snapshot(),
            'printers': app.state.printer.diagnostic_status(workspace),
            'providers': _provider_diagnostics(app.state.db, workspace)}


@router.post('/diagnostics/bundle', response_model=Job, status_code=202)
def support_bundle(request: Request):
    app, workspace = request.app, request.state.workspace_id
    snapshot = report(app, workspace)
    with app.state.db.tx() as conn:
        return app.state.studio.jobs.enqueue(conn, workspace, 'support', snapshot, request.state.correlation_id)


@router.post('/backups', response_model=Job, status_code=202)
def backup(request: Request):
    with request.app.state.db.tx() as conn:
        return request.app.state.studio.jobs.enqueue(conn, request.state.workspace_id, 'backup', {}, request.state.correlation_id)


@router.get('/storage/cleanup')
def cleanup(request: Request):
    return cleanup_plan(request.app.state.db)
