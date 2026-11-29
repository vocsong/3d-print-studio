"""Workspace catalogue and bounded, partial discovery. Source pages are never fetched."""

import asyncio
import json
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import aclosing
from threading import BoundedSemaphore, Event
from typing import Annotated, Literal

from fastapi import APIRouter, Query, Request, Response
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import StreamingResponse
from pydantic import Field, StringConstraints

from services.api.adapters.sources.catalogue import (DOC_DATE, PROVIDERS, assisted, indexed_search, model_reference,
                                                      native_search)
from services.api.adapters.sources.egress import ExternalFailure, transport_for
from services.api.adapters.sources.settings import (KeyInput, PrivateRoute, configured, credential,
                                                      update_connection)
from services.api.contracts import Id, Shape
from services.api.core import ApiError, new_id, utcnow
from services.api.domain.source_attribution import bookmark_fields, canonical_source_url

router = APIRouter(route_class=PrivateRoute, tags=['discovery'])
ProviderId = Literal['makerworld', 'printables', 'thingiverse', 'cults3d', 'myminifactory', 'thangs']
Text = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=240)]
Evidence = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=1000)]
URL = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=8192)]


class SourceURL(Shape):
    url: URL


class BookmarkFields(Shape):
    title: Text | None = None
    creator: Text | None = None
    license: Text | None = None
    licenseEvidence: Evidence | None = None


class BookmarkCreate(BookmarkFields):
    url: URL


class Search(Shape):
    query: Text
    sources: Annotated[list[ProviderId], Field(max_length=6)] | None = None
    limit: Annotated[int, Field(strict=True, ge=1, le=30)] = 12


class SearchConnection(Shape):
    approved: Annotated[bool, Field(strict=True)]
    apiKey: KeyInput | None = None
    clearKey: Annotated[bool, Field(strict=True)] = False


def _ref(url):
    try:
        return model_reference(url)
    except ExternalFailure:
        raise ApiError('UNSUPPORTED_MODEL_URL', 'Use a recognized public model page, not a download or a collection URL.', 422) from None


def _bookmark_data(row):
    return {'title': row['title'], 'creator': row['creator'], 'license': row['license'], 'licenseEvidence': row['license_evidence']}


def _bookmark(row):
    link = {'provider': row['provider'], 'sourceId': row['source_id'], 'canonicalUrl': row['canonical_url']}
    return {'id': row['id'], **link, 'canonicalUrl': canonical_source_url(link), **bookmark_fields(_bookmark_data(row)),
            'createdAt': row['created_at'], 'updatedAt': row['updated_at'], 'accessRoute': 'assisted_import'}


def _get(conn, workspace_id, bookmark_id):
    row = conn.execute('SELECT * FROM source_bookmarks WHERE workspace_id=? AND id=?', (workspace_id, bookmark_id)).fetchone()
    if row is None:
        raise ApiError('BOOKMARK_NOT_FOUND', 'This bookmark was not found in your library.', 404)
    return row


def resolve_bookmark(db, workspace_id, bookmark_id):
    """Return workspace-owned provenance to merge with the import's actual date and file hash."""
    with db.read() as conn:
        result = _bookmark(_get(conn, workspace_id, bookmark_id))
    result['bookmarkId'] = result.pop('id')
    return result


def _bookmarks(db, workspace_id, text, providers, limit):
    if not providers:
        return []
    like = '%' + text.lower().replace('\\', '\\\\').replace('%', '\\%').replace('_', '\\_') + '%'
    slots = ','.join('?' for _ in providers)
    with db.read() as conn:
        rows = conn.execute(f'''SELECT * FROM source_bookmarks WHERE workspace_id=? AND provider IN ({slots})
            AND lower(coalesce(title,'') || ' ' || coalesce(creator,'') || ' ' || coalesce(license,'')
                || ' ' || canonical_url) LIKE ? ESCAPE '\\' ORDER BY updated_at DESC, id LIMIT ?''',
                            (workspace_id, *providers, like, limit))
        return [_bookmark(row) for row in rows]


@router.post('/sources/resolve')
@router.post('/sources/acquire')
def source_action(body: SourceURL):
    return assisted(_ref(body.url))


@router.get('/bookmarks')
def list_bookmarks(request: Request, q: Annotated[str, Query(max_length=240)] = '',
                   limit: Annotated[int, Query(ge=1, le=100)] = 50):
    return {'bookmarks': _bookmarks(request.app.state.db, request.state.workspace_id, q.strip(), tuple(PROVIDERS), limit)}


@router.post('/bookmarks')
def make_bookmark(body: BookmarkCreate, request: Request):
    ref = _ref(body.url)
    db, workspace = request.app.state.db, request.state.workspace_id
    with db.tx() as conn:
        existing = conn.execute('SELECT * FROM source_bookmarks WHERE workspace_id=? AND provider=? AND source_id=?',
                                (workspace, ref['provider'], ref['sourceId'])).fetchone()
        if existing:
            return _bookmark(existing)
        fields = bookmark_fields(body.model_dump())
        bookmark_id, now = new_id(), utcnow()
        conn.execute('INSERT INTO source_bookmarks VALUES (?,?,?,?,?,?,?,?,?,?,?)',
                     (bookmark_id, workspace, ref['provider'], ref['sourceId'], ref['canonicalUrl'], fields['title'],
                      fields['creator'], fields['license'], fields['licenseEvidence'], now, now))
        db.event(conn, workspace, 'source_bookmark', bookmark_id, 'bookmark.created', request.state.correlation_id,
                 {'provider': ref['provider']})
        return _bookmark(_get(conn, workspace, bookmark_id))


@router.patch('/bookmarks/{bookmark_id}')
def correct_bookmark(bookmark_id: Id, body: BookmarkFields, request: Request):
    db, workspace = request.app.state.db, request.state.workspace_id
    changes = bookmark_fields(body.model_dump(exclude_unset=True))
    with db.tx() as conn:
        row = _get(conn, workspace, bookmark_id)
        previous = _bookmark_data(row)
        if all(previous[k] == v for k, v in changes.items()):
            return _bookmark(row)
        fields = previous | changes  # Don't alter untouched legacy metadata.
        conn.execute('UPDATE source_bookmarks SET title=?, creator=?, license=?, license_evidence=?, updated_at=? WHERE workspace_id=? AND id=?',
                     (fields['title'], fields['creator'], fields['license'], fields['licenseEvidence'], utcnow(), workspace, bookmark_id))
        db.event(conn, workspace, 'source_bookmark', bookmark_id, 'bookmark.corrected', request.state.correlation_id, {})
        return _bookmark(_get(conn, workspace, bookmark_id))


@router.delete('/bookmarks/{bookmark_id}', status_code=204)
def delete_bookmark(bookmark_id: Id, request: Request):
    db, workspace = request.app.state.db, request.state.workspace_id
    with db.tx() as conn:
        _get(conn, workspace, bookmark_id)
        conn.execute('DELETE FROM source_bookmarks WHERE workspace_id=? AND id=?', (workspace, bookmark_id))
        db.event(conn, workspace, 'source_bookmark', bookmark_id, 'bookmark.deleted', request.state.correlation_id, {})
    return Response(status_code=204)


def _approval(row):
    return {'approved': bool(row and row['enabled']), 'keyConfigured': bool(row and row['secret_ref']),
            'health': 'not_checked' if row and row['enabled'] else 'disabled'}


def _capability(name, row):
    spec = PROVIDERS[name]
    status = 'configured' if row and row['enabled'] else 'connect_account' if spec.native else 'not_supported'
    return {'id': name, 'name': spec.name, 'accessRoute': 'assisted_import', 'acquireStatus': 'open_source_to_obtain_file',
            'modelUrls': True, 'bookmarks': True, 'assistedImport': True, 'metadata': False, 'fileList': False,
            'directDownload': False, 'nativeSearch': status, 'documentation': spec.documentation,
            'documentationCheckedAt': DOC_DATE, 'note': spec.automation, **_approval(row)}


@router.get('/sources')
def capabilities(request: Request):
    db, workspace = request.app.state.db, request.state.workspace_id
    return {'sources': [_capability(name, configured(db, workspace, name) if spec.native else None)
                        for name, spec in PROVIDERS.items()], 'brave': _approval(configured(db, workspace, 'brave'))}


@router.put('/sources/{provider}/connection')
def connect_native(provider: ProviderId, body: SearchConnection, request: Request):
    if not PROVIDERS[provider].native:
        raise ApiError('NATIVE_SEARCH_NOT_SUPPORTED', 'This source currently supports opening its page and importing a local file.', 409)
    row = update_connection(request.app, request.state.workspace_id, provider, enabled=body.approved,
                            api_key=body.apiKey, clear_key=body.clearKey)
    return _capability(provider, row)


@router.put('/discovery/brave/connection')
def connect_brave(body: SearchConnection, request: Request):
    row = update_connection(request.app, request.state.workspace_id, 'brave', enabled=body.approved,
                            api_key=body.apiKey, clear_key=body.clearKey)
    return _approval(row)


# Bound submitted work across both endpoints; at most seven routes for one search.
_SEARCH_WORKERS = 12
_SEARCH_POOL = ThreadPoolExecutor(max_workers=_SEARCH_WORKERS, thread_name_prefix='discovery')
_SEARCH_SLOTS = BoundedSemaphore(_SEARCH_WORKERS)
_SEARCH_WAIT_SECONDS = 7  # Existing adapters have 5-second network deadlines.

# Only adapter/egress codes, never arbitrary exception text, status details or URLs.
_SEARCH_FAILURE_CODES = frozenset({
    'NATIVE_SEARCH_NOT_SUPPORTED', 'OUTBOUND_ADDRESS_REJECTED', 'OUTBOUND_REDIRECT_REJECTED',
    'OUTBOUND_URL_REJECTED', 'PROVIDER_AUTH_FAILED', 'PROVIDER_BUSY', 'PROVIDER_DNS_FAILED',
    'PROVIDER_NETWORK_ERROR', 'PROVIDER_NOT_CONNECTED', 'PROVIDER_NOT_FOUND', 'PROVIDER_PAYMENT_REQUIRED',
    'PROVIDER_PERMISSION_DENIED', 'PROVIDER_RATE_LIMITED', 'PROVIDER_REJECTED', 'PROVIDER_RESPONSE_INVALID',
    'PROVIDER_RESPONSE_TOO_LARGE', 'PROVIDER_SCHEMA_CHANGED', 'PROVIDER_SECRET_UNAVAILABLE', 'PROVIDER_TIMEOUT',
    'PROVIDER_UNAVAILABLE', 'SEARCH_NO_TERMS',
})


def _unavailable(code):
    return {'status': 'unavailable', 'code': code}


class _SearchRun:
    def __init__(self, body: Search, request: Request):
        app, workspace = request.app, request.state.workspace_id
        db = app.state.db
        self.body, self.secrets, self.transport = body, app.state.secrets, transport_for(app)
        self.providers = list(dict.fromkeys(tuple(PROVIDERS) if body.sources is None else body.sources))
        local = _bookmarks(db, workspace, body.query, self.providers, 30)
        local_counts = Counter(record['provider'] for record in local)
        self.local = {}
        for record in local:
            result = {k: v for k, v in record.items() if k not in {'id', 'createdAt', 'updatedAt'}}
            result.update(discoveredVia='local', bookmarkId=record['id'])
            self.local[(record['provider'], record['sourceId'])] = result

        self.coverage = {'local': {'status': 'searched', 'resultCount': len(local)}, 'sources': {}}
        self.responses = {}
        self.routes = []
        brave = configured(db, workspace, 'brave') if self.providers else None
        for provider in self.providers:
            spec = PROVIDERS[provider]
            native = configured(db, workspace, provider) if spec.native else None
            state = {'localCount': local_counts[provider], 'acquisition': 'assisted_import'}
            self.coverage['sources'][provider] = state
            for route, supported, row in [('native', spec.native, native), ('index', True, brave)]:
                if not supported:
                    state[route] = {'status': 'not_supported'}
                elif row and row['enabled']:
                    state[route] = {'status': 'pending'}
                    self.routes.append((provider, route, row))
                else:
                    state[route] = {'status': 'not_configured'}

    def _run(self, provider, route, row, stopped):
        try:
            if not stopped.is_set():
                key = credential(self.secrets, row)
                if not stopped.is_set():
                    adapter = native_search if route == 'native' else indexed_search
                    found, skipped = adapter(self.transport, provider, key, self.body.query, self.body.limit)
                    return found, {'status': 'partial' if skipped else 'searched',
                                   'resultCount': len(found), 'discardedCount': skipped}
            return [], _unavailable('PROVIDER_TIMEOUT')
        except ExternalFailure as err:
            code = err.code
            return [], _unavailable(code if isinstance(code, str) and code in _SEARCH_FAILURE_CODES else 'PROVIDER_UNAVAILABLE')
        except Exception:
            return [], _unavailable('PROVIDER_UNAVAILABLE')
        finally:
            # Disconnect/timeout stops waiting, not in-flight synchronous I/O. Hold its slot until it really exits.
            _SEARCH_SLOTS.release()

    async def updates(self):
        loop = asyncio.get_running_loop()
        stopped = Event()
        tasks = {}
        busy = False
        states = self.coverage['sources']
        try:
            for provider, route, row in self.routes:
                if _SEARCH_SLOTS.acquire(blocking=False):
                    try:
                        task = loop.run_in_executor(_SEARCH_POOL, self._run, provider, route, row, stopped)
                    except RuntimeError:
                        _SEARCH_SLOTS.release()
                    else:
                        tasks[task] = (provider, route)
                        continue
                states[provider][route] = _unavailable('PROVIDER_BUSY')
                busy = True
            if busy:
                yield

            try:
                async for task in asyncio.as_completed(tasks, timeout=_SEARCH_WAIT_SECONDS):
                    provider, route = tasks.pop(task)
                    self.responses[provider, route], states[provider][route] = task.result()
                    yield
            except TimeoutError:
                for provider, route in tasks.values():
                    states[provider][route] = _unavailable('PROVIDER_TIMEOUT')
        finally:
            stopped.set()

    def snapshot(self):
        results = self.local.copy()
        for route in ('native', 'index'):
            # Preserve upstream ranking and provider rotation, regardless of arrival order.
            for rank in range(self.body.limit):
                for provider in self.providers:
                    ranked = self.responses.get((provider, route), ())
                    if rank < len(ranked):
                        result = ranked[rank]
                        results.setdefault((provider, result['sourceId']), result)
        states = self.coverage['sources']
        partial = any(state['native']['status'] != 'searched' or state['index']['status'] in {'pending', 'partial', 'unavailable'}
                      for state in states.values())
        return {'results': list(results.values())[:self.body.limit], 'coverage': self.coverage, 'partial': partial}


@router.post('/discovery/search')
async def search(body: Search, request: Request):
    run = await run_in_threadpool(_SearchRun, body, request)
    async for _ in run.updates():
        pass
    return run.snapshot()


class _SearchStream(StreamingResponse):
    media_type = 'application/x-ndjson'

    async def stream_response(self, send):
        # Close the generator even if the response is interrupted while sending a chunk.
        async with aclosing(self.body_iterator):
            await super().stream_response(send)


@router.post('/discovery/search/stream', response_class=_SearchStream)
async def search_stream(body: Search, request: Request):
    """Stream local results first, then updated coverage/results, then one `type: final` line.

    Each line has the JSON search result fields plus `type` (`snapshot` or `final`).
    Only approved routes can be `pending`, and only before the final line.
    """
    run = await run_in_threadpool(_SearchRun, body, request)

    def line(kind):
        return json.dumps({'type': kind, **run.snapshot()}, separators=(',', ':')) + '\n'

    async def stream():
        yield line('snapshot')
        async with aclosing(run.updates()) as updates:
            async for _ in updates:
                yield line('snapshot')
        yield line('final')

    return _SearchStream(stream(), headers={'Cache-Control': 'no-store', 'X-Accel-Buffering': 'no'})
