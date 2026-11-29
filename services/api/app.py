"""Authenticated, same-origin web/API service factory."""

from __future__ import annotations

import asyncio
import importlib
import json
import logging
import re
import shutil
import tempfile
import time
from contextlib import ExitStack, asynccontextmanager
from pathlib import Path
from typing import Annotated, Literal
from urllib.parse import urlsplit

from fastapi import APIRouter, FastAPI, File, Form, Query, Request, Response, UploadFile
from fastapi.exceptions import RequestValidationError
from fastapi.responses import FileResponse, JSONResponse, StreamingResponse
from starlette.exceptions import HTTPException
from starlette.middleware.trustedhost import TrustedHostMiddleware

from .auth import COOKIE, SESSION_SECONDS, Auth, MacKeychain, MemorySecrets
from .contracts import (LIBRARY_CURSOR_LENGTH, PRINT_ARCHIVE_BYTES, ApplyEdit, ArchivedPrintFile, Credentials, DimensionReview,
                        EditCommand, ErrorEnvelope, ExportRequest, Id, Job, PreparationProfile, PrintArchivePage, PrintabilityRequest,
                        Project, ProjectChange, ProjectFields, ProjectLibraryPage, ProjectOriginals, ProjectSummary, RestoreRevision,
                        RevisionEntry, Session, SliceRequest, Units)
from .core import BATCH, MAX_UPLOAD, ApiError, AssetStore, check_disk, json_text, new_id
from .domain import print_archive
from .domain.event_retention import EventRetention, prune_events
from .domain.studio import Studio, import_limits
from .runtime_diagnostics import managed_log
from .service_timing import ServiceTiming
from .settings import Settings
from .state_gate import RequestDrain, StateAdmissionMiddleware, acquire_service_lock, initialize_db, retain_until_exit
from .version import VERSION

log = logging.getLogger('studio.api')
runtime_log = logging.getLogger('studio.runtime')
API = '/api/v1'
LITE_MAX = 4 * 1024 * 1024
SAFE_METHODS = frozenset({'GET', 'HEAD', 'OPTIONS'})
PUBLIC = frozenset({('GET', API + '/health'), ('GET', API + '/auth/session'), ('POST', API + '/auth/login'), ('POST', API + '/auth/setup')})


def _upload_limit_error():
    return ApiError('UPLOAD_LIMIT', 'This request exceeds the upload limit.', 413)


def _module(name):
    try:
        return importlib.import_module(name)
    except ModuleNotFoundError as exc:
        if exc.name == name or name.startswith(exc.name + '.'):
            return None
        raise


def _slicer_config(settings):
    import os
    import sys

    configured = dict(settings.slicers)
    if sys.platform == 'darwin':
        candidates = {'bambu': Path('/Applications/BambuStudio.app/Contents/MacOS/BambuStudio'),
                      'orca': Path('/Applications/OrcaSlicer.app/Contents/MacOS/OrcaSlicer')}
    elif os.name == 'nt':
        prefix = Path(os.environ.get('ProgramFiles', 'C:/Program Files'))
        candidates = {'bambu': prefix / 'Bambu Studio' / 'bambu-studio.exe', 'orca': prefix / 'OrcaSlicer' / 'orca-slicer.exe'}
    else:
        candidates = {key: Path(path) for key, executable in [('bambu', 'bambu-studio'), ('orca', 'orca-slicer')]
                      if (path := shutil.which(executable))}
    for key, path in candidates.items():
        field = key + 'Executable'
        if field not in configured and path.is_file():
            configured[field] = str(path)
    return configured


def _event_watermark(conn, workspace):
    row = conn.execute('SELECT deleted_through FROM event_watermarks WHERE workspace_id=?', (workspace,)).fetchone()
    return row[0] if row else 0


def _apply_security(request, response, correlation, settings):
    response.headers['X-Request-ID'] = correlation
    response.headers['X-Content-Type-Options'] = 'nosniff'
    response.headers['Referrer-Policy'] = 'no-referrer'
    response.headers['X-Frame-Options'] = 'DENY'
    response.headers['Permissions-Policy'] = 'camera=(), microphone=(), geolocation=()'
    if settings.secure:
        # Do not apply subdomain-wide HSTS on unrelated household hosts.
        response.headers['Strict-Transport-Security'] = 'max-age=31536000'
    if request.url.path.startswith('/api/'):
        response.headers.setdefault('Cache-Control', 'no-store')
        response.headers.setdefault('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'")
    else:
        response.headers['Content-Security-Policy'] = "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; worker-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'"
    return response


def create_app(settings: Settings | None = None, *, secret_store=None, start_workers=True, managed_logs=False):
    import sys

    cfg = settings or Settings.from_env()
    db = initialize_db(cfg.state)
    drain = RequestDrain()
    timing = ServiceTiming()
    if secret_store is None:
        if sys.platform == 'darwin':
            secret_store = MacKeychain(db.root)
        elif cfg.secure:
            raise RuntimeError('Production uses macOS Keychain; other systems support loopback development only.')
        else:
            secret_store = MemorySecrets()
    assets = AssetStore(db)
    studio = Studio(db, assets, _slicer_config(cfg))
    auth = Auth(db)
    integrations = [m for path in ('services.api.routes.discovery', 'services.api.routes.ai', 'services.api.routes.printer')
                    if (m := _module(path)) is not None]

    @asynccontextmanager
    async def lifespan(app):
        # Hold across idle time and HTTP admission, not just worker activity.
        lock = acquire_service_lock(db.root)
        runtimes = [studio.jobs]
        shutdown_ok = admitted = False
        output = ExitStack()
        handler = None
        try:
            if managed_logs:
                try:
                    handler = output.enter_context(managed_log(db.root, retention_days=cfg.runtime_log_retention_days))
                except (ApiError, OSError) as exc:
                    runtime_log.error('runtime_log_unsafe' if isinstance(exc, ApiError) else 'runtime_log_unavailable')
                    raise
                runtime_log.info('service_starting')
            prune_events(db, cfg.event_retention_days)
            with ExitStack() as shutdown:
                for module in integrations:
                    for name in ('build_printer', 'build_external'):
                        if (builder := getattr(module, name, None)) is not None and (runtime := builder(app)) is not None:
                            runtimes.append(runtime)
                            if hasattr(runtime, 'close'):
                                shutdown.callback(runtime.close)
                            if start_workers and hasattr(runtime, 'start'):
                                runtime.start()
                if start_workers:
                    shutdown.callback(studio.jobs.close)
                    studio.jobs.start()

                    def sweep():
                        if handler is not None:
                            handler.expire(cfg.runtime_log_retention_days)
                        if not retention.shutdown.is_set():
                            prune_events(db, cfg.event_retention_days)

                    retention = EventRetention(sweep)
                    runtimes.append(retention)
                    shutdown.callback(retention.close)
                    retention.start()
                shutdown.callback(timing.close)
                timing.start()
                drain.begin_admission()
                try:
                    admitted = True
                    if managed_logs:
                        runtime_log.info('service_admitting')
                    yield
                finally:
                    drain.stop_admission()
            shutdown_ok = True
        finally:
            # A failed or timed join is not evidence that an in-flight writer
            # has finished. PrinterService.close joins its own threads.
            drained = shutdown_ok and drain.drained() and not any(
                thread.is_alive() for runtime in runtimes if (thread := getattr(runtime, 'thread', None)) is not None
            )
            if not drained:
                retain_until_exit(lock)
                if handler is not None:
                    handler.abandon()
            try:
                if managed_logs:
                    if drained:
                        runtime_log.info('service_stopped')
                    else:
                        runtime_log.warning('shutdown_unverified' if admitted else 'startup_failed')
                if not drained:
                    log.warning('studio_state_held_until_exit reason=unverified_shutdown_drain')
            finally:
                try:
                    output.close()
                finally:
                    if drained:
                        lock.close()

    app = FastAPI(title='Vocs 3D Studio', version=VERSION, lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)
    app.state.db, app.state.assets, app.state.secrets = db, assets, secret_store
    app.state.settings, app.state.studio, app.state.auth = cfg, studio, auth
    app.state.request_drain, app.state.service_timing = drain, timing
    hosts = [urlsplit(cfg.origin).hostname]
    if not cfg.secure:
        hosts.extend(['localhost', '127.0.0.1', 'testserver'])
    app.add_middleware(TrustedHostMiddleware, allowed_hosts=hosts)

    @app.middleware('http')
    async def app_boundary(request, call_next):
        # Never log or store caller-supplied request IDs. The dot also
        # distinguishes the new namespace from all legacy accepted headers.
        correlation = f'r.{new_id()}'
        request.state.correlation_id = correlation
        path, method = request.url.path, request.method
        try:
            if path.startswith('/api/'):
                if method not in SAFE_METHODS:
                    if request.headers.get('Origin') != cfg.origin:
                        raise ApiError('ORIGIN_NOT_ALLOWED', 'Use the configured Studio address to make this change.', 403)
                    length = request.headers.get('content-length')
                    if path == API + '/imports':
                        limit = MAX_UPLOAD + LITE_MAX
                    elif path == API + '/print-archive':
                        limit = PRINT_ARCHIVE_BYTES + LITE_MAX
                    else:
                        limit = 16 * 1024 * 1024
                    if length and (not length.isdecimal() or int(length) > limit):
                        raise _upload_limit_error()
                    # Also enforce the cap on dechunked requests without a declared Content-Length.
                    original, received = request.receive, 0

                    async def bounded_receive():
                        nonlocal received
                        message = await original()
                        received += len(message.get('body', b''))
                        if received > limit:
                            # Multipart parsing can wrap a receive error as HTTP 400.
                            # Keep the reason on this request, not in exception text.
                            request.state.body_limit_exceeded = True
                            raise _upload_limit_error()
                        return message

                    request._receive = bounded_receive
                principal = auth.lookup(request.cookies.get(COOKIE))
                request.state.owner = principal['username'] if principal else None
                request.state.workspace_id = principal['workspace_id'] if principal else None
                if principal is None and (method, path) not in PUBLIC:
                    raise ApiError('SIGNIN_REQUIRED', 'Sign in as the workspace owner.', 401)
            response = await call_next(request)
        except ApiError as exc:
            response = JSONResponse(exc.public_envelope(correlation), status_code=exc.status)
        except Exception as exc:
            # Input values, URLs, SQL messages and exception chains can contain access codes.
            log.error('request_failed correlation=%s category=%s', correlation, type(exc).__name__)
            error = ApiError('INTERNAL_ERROR', 'Studio could not complete this request. Check diagnostics.', 500)
            response = JSONResponse(error.public_envelope(correlation), status_code=error.status)
        return _apply_security(request, response, correlation, cfg)

    app.add_middleware(StateAdmissionMiddleware, drain=drain)

    @app.exception_handler(ApiError)
    async def api_error(request: Request, exc: ApiError):
        return JSONResponse(exc.public_envelope(request.state.correlation_id), status_code=exc.status)

    @app.exception_handler(RequestValidationError)
    async def validation_error(request: Request, exc):
        safe_fields = [{'path': '.'.join(str(p) for p in item['loc'] if type(p) is int or (isinstance(p, str) and re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]{0,40}', p))), 'code': item['type']} for item in exc.errors()][:16]
        error = ApiError('INVALID_REQUEST', 'Check the input fields and try again.', 422, {'fields': safe_fields})
        return JSONResponse(error.public_envelope(request.state.correlation_id), status_code=error.status)

    @app.exception_handler(HTTPException)
    async def http_error(request: Request, exc):
        error = _upload_limit_error() if getattr(request.state, 'body_limit_exceeded', False) else ApiError(
            'HTTP_' + str(exc.status_code), 'This request cannot be served.', exc.status_code,
        )
        return JSONResponse(error.public_envelope(request.state.correlation_id), status_code=error.status)

    r = APIRouter(prefix=API, responses={400: {'model': ErrorEnvelope}, 409: {'model': ErrorEnvelope}})

    @r.get('/health')
    def health():
        return {'status': 'ok', 'version': VERSION}

    @r.get('/auth/session', response_model=Session)
    def session(request: Request):
        return {'authenticated': request.state.owner is not None, 'owner': request.state.owner,
                'setupRequired': not auth.has_owner(), 'canSetup': not cfg.secure}

    def set_session(response, token):
        response.set_cookie(COOKIE, token, max_age=SESSION_SECONDS, httponly=True, secure=cfg.secure, samesite='strict', path='/')

    @r.post('/auth/setup', response_model=Session, status_code=201)
    def setup(data: Credentials, request: Request, response: Response):
        if cfg.secure or not request.client or request.client.host not in ('127.0.0.1', '::1', 'testclient'):
            raise ApiError('LOCAL_BOOTSTRAP_ONLY', 'Create the owner on the Mac using the setup command.', 403)
        owner = auth.bootstrap(data.username, data.password)
        set_session(response, auth.issue(owner))
        return {'authenticated': True, 'owner': owner, 'setupRequired': False, 'canSetup': True}

    @r.post('/auth/login', response_model=Session)
    def login(data: Credentials, request: Request, response: Response):
        token = auth.signin(data.username, data.password, request.client.host if request.client else 'unknown')
        set_session(response, token)
        return {'authenticated': True, 'owner': data.username, 'setupRequired': False, 'canSetup': not cfg.secure}

    @r.post('/auth/logout', status_code=204)
    def logout(request: Request, response: Response):
        auth.signout(request.cookies.get(COOKIE))
        response.delete_cookie(COOKIE, path='/', secure=cfg.secure, httponly=True, samesite='strict')
        response.status_code = 204

    @r.get('/capabilities')
    def capabilities():
        slicers = _module('services.api.adapters.slicers')
        return {'version': VERSION, 'mode': cfg.mode, 'simulator': cfg.simulator, 'slicers': slicers.capabilities(studio.slicers) if slicers and hasattr(slicers, 'capabilities') else {},
                'formats': sorted(ext[1:] for ext in import_limits()), 'maxUploadBytes': MAX_UPLOAD,
                'importLimits': {ext[1:]: limit for ext, limit in import_limits().items()}, 'secretStore': secret_store.mode,
                'externalRoutes': [module.__name__.rsplit('.', 1)[-1] for module in integrations], 'support': {'timezone': 'Asia/Singapore', 'units': 'mm'}}

    @r.get('/projects', response_model=list[ProjectSummary])
    def projects(request: Request, q: str | None = None, collection: str | None = None, tag: str | None = None):
        return studio.list(request.state.workspace_id, q, collection, tag)

    @r.post('/projects', response_model=Project, status_code=201)
    def create_project(data: ProjectFields, request: Request):
        return studio.new(request.state.workspace_id, data, request.state.correlation_id)

    @r.get('/projects/library', response_model=ProjectLibraryPage)
    def library_projects(request: Request,
                         q: Annotated[str | None, Query(max_length=4096)] = None,
                         collection: Annotated[str | None, Query(max_length=120)] = None,
                         tag: Annotated[str | None, Query(max_length=40)] = None,
                         cursor: Annotated[str | None, Query(max_length=LIBRARY_CURSOR_LENGTH)] = None):
        return studio.library_page(request.state.workspace_id, q, collection, tag, cursor)

    @r.get('/projects/{project_id}', response_model=Project)
    def project(project_id: str, request: Request):
        return studio.get(request.state.workspace_id, project_id)

    @r.patch('/projects/{project_id}', response_model=Project)
    def patch_project(project_id: str, data: ProjectChange, request: Request):
        return studio.metadata(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.get('/projects/{project_id}/originals', response_model=ProjectOriginals)
    def project_originals(project_id: Id, request: Request,
                          revision: Annotated[int | None, Query(ge=1, le=2**53 - 1)] = None,
                          offset: Annotated[int, Query(ge=0, le=2**53 - 1)] = 0):
        return studio.originals(request.state.workspace_id, project_id, revision, offset)

    @r.get('/projects/{project_id}/history', response_model=list[RevisionEntry])
    def history(project_id: str, request: Request):
        return studio.history(request.state.workspace_id, project_id)

    @r.post('/projects/{project_id}/history/restore', response_model=Project)
    def restore_revision(project_id: str, data: RestoreRevision, request: Request):
        return studio.restore(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.post('/projects/{project_id}/readiness/dimensions', response_model=Project)
    def review_dimensions(project_id: str, data: DimensionReview, request: Request):
        return studio.review_dimensions(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.get('/operations')
    def operations():
        from services.workers.geometry import operations as catalogue

        return catalogue()

    @r.post('/projects/{project_id}/operations/preview', response_model=Job, status_code=202)
    def begin_preview(project_id: str, data: EditCommand, request: Request):
        return studio.enqueue_edit(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.post('/projects/{project_id}/operations/apply', response_model=Project)
    def apply_preview(project_id: str, data: ApplyEdit, request: Request):
        return studio.apply(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.post('/imports', response_model=Job, status_code=202)
    def imports(request: Request, file: UploadFile = File(), title: str | None = Form(None, max_length=120),
                units: Units = Form('mm'), sourceId: str | None = Form(None, max_length=96), projectId: str | None = Form(None, max_length=96)):
        name = (file.filename or '').replace('\\', '/').rsplit('/', 1)[-1]
        name = ''.join(c for c in name if ord(c) >= 32 and ord(c) != 127)
        print_archive.require_editable_file(name)
        suffix = Path(name).suffix
        limit = import_limits().get(suffix.lower())
        if limit is None:
            raise ApiError('UNSUPPORTED_FORMAT', 'Choose an editable STL, STEP, 3MF, or self-contained GLB/glTF file.', 415)
        if len(name) > 160:
            # Keep the real suffix. A cropped stem must not manufacture a .gcode.3mf role.
            name = f'{name[:159 - len(suffix)]}_{suffix}'
        too_large = ApiError('IMPORT_FORMAT_LIMIT', 'This file exceeds its format limit. Split or simplify it before importing.', 413, {'maxBytes': limit})
        if file.size and file.size > limit:
            raise too_large
        workspace = request.state.workspace_id
        source = None
        if sourceId:
            discovery = _module('services.api.routes.discovery')
            resolver = getattr(discovery, 'resolve_bookmark', None)
            if resolver is None:
                raise ApiError('BOOKMARK_UNAVAILABLE', 'Save the link to your workspace before importing its file.', 409)
            source = resolver(db, workspace, sourceId)
        if projectId:
            with db.read() as conn:
                studio.row(conn, workspace, projectId)
        check_disk(db.root, file.size or 0)
        with drain.storage_request():
            with tempfile.TemporaryDirectory(prefix='upload-', dir=db.root / 'jobs') as root:
                path = Path(root) / 'payload'
                total = 0
                with path.open('wb') as temp:
                    while chunk := file.file.read(BATCH):
                        total += len(chunk)
                        if total > limit:
                            raise too_large
                        temp.write(chunk)
                asset = assets.put(workspace, path, name, 'application/octet-stream', 'original', {'source': source} if source else {})
            return studio.enqueue_import(workspace, asset['id'], title=title, units=units, source=source,
                                         correlation_id=request.state.correlation_id, project_id=projectId)

    @r.get('/print-archive', response_model=PrintArchivePage)
    def list_print_archive(request: Request, before: Id | None = None):
        """List owner-retained print files. No file bytes are opened."""
        return print_archive.archived_page(db, request.state.workspace_id, before)

    @r.post('/print-archive', response_model=ArchivedPrintFile, status_code=201)
    def archive_print_file(request: Request, file: UploadFile = File()):
        """Retain an unverified file without opening it in a slicer or a printer."""
        with drain.storage_request():
            return print_archive.retain(db, assets, request.state.workspace_id, file, request.state.correlation_id)

    @r.get('/assets/{asset_id}')
    def download(asset_id: str, request: Request):
        item = assets.get(request.state.workspace_id, asset_id)
        known_mimes = ('model/gltf-binary', 'model/stl', 'model/3mf', 'model/step', 'application/json',
                       'image/png', 'image/jpeg', 'image/webp', 'application/zip')
        mime = item['mime'] if item['kind'] != print_archive.ARCHIVE_KIND and item['mime'] in known_mimes else 'application/octet-stream'
        return FileResponse(assets.path(request.state.workspace_id, asset_id), media_type=mime, filename=item['filename'])

    @r.get('/profiles', response_model=list[PreparationProfile])
    def list_profiles():
        module = _module('services.api.adapters.slicers')
        return module.preparation_profiles(studio.slicers) if module else []

    @r.post('/projects/{project_id}/printability-reviews', response_model=Job, status_code=202)
    def review_printability(project_id: Id, data: PrintabilityRequest, request: Request):
        from .domain.printability import enqueue

        return enqueue(studio, request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.post('/projects/{project_id}/slices', response_model=Job, status_code=202)
    def slice_project(project_id: str, data: SliceRequest, request: Request):
        return studio.enqueue_slice(request.state.workspace_id, project_id, data, request.state.correlation_id)

    @r.get('/jobs', response_model=list[Job])
    def list_jobs(request: Request, view: Literal['full', 'history'] = 'full'):
        """List recent jobs. The History view returns status and links instead of full results."""
        workspace = request.state.workspace_id
        return studio.jobs.history(workspace) if view == 'history' else studio.jobs.list(workspace)

    @r.get('/jobs/{job_id}', response_model=Job)
    def get_job(job_id: str, request: Request):
        return studio.jobs.describe(request.state.workspace_id, job_id)

    @r.post('/jobs/{job_id}/retry-slice', response_model=Job, status_code=202)
    def retry_local_slice(job_id: Id, request: Request):
        """Repeat only a disk-full local slice after rechecking its saved inputs."""
        from .domain.local_slice_retry import retry

        return retry(studio, request.state.workspace_id, job_id, request.state.correlation_id)

    @r.post('/jobs/{job_id}/cancel', response_model=Job)
    def cancel_job(job_id: str, request: Request):
        return studio.jobs.cancel(request.state.workspace_id, job_id)

    @r.post('/exports', response_model=Job, status_code=202)
    def export(data: ExportRequest, request: Request):
        return studio.enqueue_export(request.state.workspace_id, data, request.state.correlation_id)

    @r.get('/events')
    async def events(request: Request, cursor: int | None = None):
        raw = request.headers.get('Last-Event-ID')
        if raw and not re.fullmatch(r'[0-9]{1,18}', raw):
            raise ApiError('INVALID_EVENT_CURSOR', 'Refresh the page to resync the event stream.', 400)
        workspace = request.state.workspace_id
        last = int(raw) if raw else cursor or 0
        if not 0 <= last < 2**63 - 1:
            raise ApiError('INVALID_EVENT_CURSOR', 'Refresh the page to resync the event stream.', 400)
        with db.read() as conn:
            watermark = _event_watermark(conn, workspace)
        if last and last <= watermark:
            raise ApiError('EVENT_RESYNC_REQUIRED', 'Refresh project and job snapshots to resume.', 409, {'newCursor': watermark})
        if last == 0:
            last = watermark

        async def stream():
            nonlocal last
            heartbeat = 0.0
            token = request.cookies.get(COOKIE)
            while not await request.is_disconnected():
                with db.read() as conn:
                    # Reading both in one SQLite snapshot closes the gap with
                    # the pruning transaction: old rows or a newer watermark.
                    missed = _event_watermark(conn, workspace) > last
                    rows = [] if missed else conn.execute(
                        'SELECT * FROM events WHERE workspace_id=? AND id>? ORDER BY id LIMIT 100', (workspace, last)).fetchall()
                now = time.monotonic()
                if now >= heartbeat:
                    if auth.lookup(token) is None:
                        return
                    yield ': heartbeat\n\n'
                    heartbeat = now + 10
                if missed:
                    # This is a control frame, not a durable event or cursor.
                    yield 'event: resync_required\ndata: {"code":"EVENT_RESYNC_REQUIRED"}\n\n'
                    return
                for row in rows:
                    last = row['id']
                    data = {'schemaVersion': 1, 'eventId': str(last), 'workspaceId': workspace, 'entityType': row['entity_type'],
                            'entityId': row['entity_id'], 'type': row['type'], 'occurredAt': row['occurred_at'],
                            'correlationId': row['correlation_id'], 'payload': json.loads(row['payload'])}
                    yield f'id: {last}\ndata: {json_text(data)}\n\n'
                if len(rows) < 100:
                    await asyncio.sleep(0.6)

        return StreamingResponse(stream(), media_type='text/event-stream', headers={'Cache-Control': 'no-store', 'X-Accel-Buffering': 'no'})

    app.include_router(r)
    from .routes.operations import router as operations_router

    app.include_router(operations_router, prefix=API)
    for module in integrations:
        # A separate module may declare a sub-prefix, but app owns /api/v1.
        router = module.router
        app.include_router(router, prefix='' if router.prefix.startswith(API) else API)

    @app.get('/{path:path}', include_in_schema=False)
    def web(path: str):
        if path.startswith('api/'):
            raise ApiError('NOT_FOUND', 'This Studio API route was not found.', 404)
        root = cfg.web.resolve()
        item = (root / path).resolve()
        if not item.is_relative_to(root):
            raise ApiError('NOT_FOUND', 'This resource was not found.', 404)
        if item.is_file():
            return FileResponse(item, headers={'Cache-Control': 'no-cache'})
        index = root / 'index.html'
        if not index.is_file():
            return JSONResponse({'message': 'Build apps/web or use the Vite development server. API health: /api/v1/health'}, status_code=503)
        return FileResponse(index, headers={'Cache-Control': 'no-store'})

    return app
