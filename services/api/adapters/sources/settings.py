"""Workspace-bound provider settings. Only this module resolves generated secret references."""

import json

from fastapi.exceptions import RequestValidationError
from fastapi.routing import APIRoute
from pydantic import SecretStr

from services.api.core import ApiError, json_text, new_id

from .egress import ExternalFailure

KeyInput = SecretStr


class PrivateRoute(APIRoute):
    def get_route_handler(self):
        route = super().get_route_handler()

        async def handle(request):
            try:
                return await route(request)
            except RequestValidationError:
                # Neither Pydantic input excerpts nor untrusted extra field names are returned.
                raise ApiError('EXTERNAL_INVALID_REQUEST', 'Check the provider request fields and types.', 422) from None

        return handle


def connection(conn, workspace_id, provider):
    return conn.execute('SELECT * FROM external_connections WHERE workspace_id=? AND provider=?',
                        (workspace_id, provider)).fetchone()


def configured(db, workspace_id, provider):
    with db.read() as conn:
        return connection(conn, workspace_id, provider)


def options(row):
    return json.loads(row['config']) if row else {}


def credential(store, row):
    if not row or not row['enabled'] or not row['secret_ref']:
        raise ExternalFailure('PROVIDER_NOT_CONNECTED')
    try:
        value = store.get(row['secret_ref'])
    except Exception:
        raise ExternalFailure('PROVIDER_SECRET_UNAVAILABLE') from None
    if not isinstance(value, str) or not 1 <= len(value) <= 1024 or any(not 33 <= ord(c) <= 126 for c in value):
        raise ExternalFailure('PROVIDER_SECRET_UNAVAILABLE')
    return value


def _delete(store, ref):
    try:
        store.delete(ref)
    except Exception:
        # A failed keychain cleanup must not re-attach a disowned secret or log its contents.
        pass


def update_connection(app, workspace_id, provider, *, enabled, api_key=None, clear_key=False, changes=None,
                      require=(), gate=None):
    db, store = app.state.db, app.state.secrets
    if clear_key and (enabled or api_key is not None):
        raise ApiError('PROVIDER_CONFIG_INVALID', 'Disable the provider before removing its key.')
    new_ref = None
    try:
        with db.tx() as conn:
            row = connection(conn, workspace_id, provider)
            old_ref = row['secret_ref'] if row else None
            config = options(row)
            config.update(changes or {})
            if enabled and (not (old_ref or api_key) or any(config.get(name) is None for name in require)):
                raise ApiError('PROVIDER_CONFIG_REQUIRED', 'Set the required connection fields before enabling this provider.')
            # Never send an old key to a newly configured origin/path accidentally.
            if (provider == 'conversation' and old_ref and 'baseUrl' in (changes or {})
                    and options(row).get('baseUrl') != config.get('baseUrl') and api_key is None and not clear_key):
                raise ApiError('PROVIDER_KEY_REQUIRED', 'Supply a new key or clear the old key when changing the base URL.')
            if gate is not None:
                gate(conn, workspace_id, old_ref, api_key is not None or clear_key)
            ref = None if clear_key else old_ref
            if api_key is not None:
                secret = api_key.get_secret_value()
                if not 1 <= len(secret) <= 1024 or any(not 33 <= ord(c) <= 126 for c in secret):
                    raise ApiError('PROVIDER_CONFIG_INVALID', 'Supply a non-empty API key without spaces or control characters.')
                ref = new_ref = f'external-{provider}-{new_id()}'
                try:
                    store.put(ref, secret)
                except Exception:
                    raise ApiError('PROVIDER_SECRET_UNAVAILABLE', 'Could not store the provider key.', 503) from None
            if row and row['enabled'] == enabled and old_ref == ref and options(row) == config:
                return row
            conn.execute('''INSERT INTO external_connections VALUES (?,?,?,?,?,?)
                            ON CONFLICT (workspace_id, provider) DO UPDATE SET
                              enabled=excluded.enabled, secret_ref=excluded.secret_ref,
                              config=excluded.config, version=excluded.version''',
                         (workspace_id, provider, int(enabled), ref, json_text(config), new_id()))
            updated = connection(conn, workspace_id, provider)
    except Exception:
        if new_ref is not None:
            _delete(store, new_ref)
        raise
    if old_ref and ref != old_ref:
        _delete(store, old_ref)
    return updated


def provider_error(exc):
    info = {
        'PROVIDER_NOT_CONNECTED': ('Enable the provider in settings first.', 409, False),
        'PROVIDER_SECRET_UNAVAILABLE': ('The secret store is unavailable or the key is missing.', 503, True),
        'PROVIDER_AUTH_FAILED': ('The provider did not accept the key.', 502, False),
        'AI_MODEL_NOT_AVAILABLE': ('The configured model was not listed for this account.', 409, False),
        'PROVIDER_PERMISSION_DENIED': ('The provider denied access to this operation.', 502, False),
        'PROVIDER_RATE_LIMITED': ('The provider rate limit was reached.', 429, True),
        'OUTBOUND_ADDRESS_REJECTED': ('The provider host did not resolve exclusively to public addresses.', 400, False),
        'OUTBOUND_URL_REJECTED': ('The provider URL is not allowed.', 400, False),
        'OUTBOUND_REDIRECT_REJECTED': ('The provider redirect is not allowed. Use the documented endpoint.', 502, False),
        'PROVIDER_SCHEMA_CHANGED': ('The provider returned an unexpected response shape.', 502, False),
    }
    message, status, retryable = info.get(exc.code, ('The provider did not complete the request.', 502, True))
    return ApiError(exc.code, message, status, retryable=retryable)
