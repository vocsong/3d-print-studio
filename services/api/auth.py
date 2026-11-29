"""Single-owner sessions; no anonymous LAN setup and no browser-readable credentials."""

from __future__ import annotations

import hashlib
import hmac
import re
import secrets
import time
from pathlib import Path

from .core import ApiError, new_id, utcnow

COOKIE = 'vocs_studio_session'
SESSION_SECONDS = 12 * 60 * 60
SCRYPT_N = 2**15
MAX_SIGNIN_DELAY = 300


def _hash(password: str, salt: bytes):
    return hashlib.scrypt(password.encode('utf-8'), salt=salt, n=SCRYPT_N, r=8, p=3, maxmem=64 * 1024 * 1024)


def _fingerprint(text: str):
    return hashlib.sha256(text.encode()).hexdigest()


class Auth:
    def __init__(self, db):
        self.db = db

    def has_owner(self):
        with self.db.read() as conn:
            return conn.execute('SELECT 1 FROM owners LIMIT 1').fetchone() is not None

    def bootstrap(self, username: str, password: str):
        if not re.fullmatch(r'[A-Za-z0-9_.-]{2,40}', username):
            raise ApiError('INVALID_USERNAME', 'Use 2–40 letters, numbers, periods, hyphens or underscores.')
        if not 14 <= len(password) <= 256:
            raise ApiError('INVALID_PASSWORD', 'Choose a password of 14–256 characters.')
        salt, now, workspace = secrets.token_bytes(16), utcnow(), new_id()
        password_hash = f'scrypt-v1${salt.hex()}${_hash(password, salt).hex()}'
        with self.db.tx() as conn:
            if conn.execute('SELECT 1 FROM owners LIMIT 1').fetchone():
                raise ApiError('OWNER_EXISTS', 'The owner account is already configured.', 409)
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (workspace, 'Household', now))
            conn.execute('INSERT INTO owners VALUES (?,?,?,?)', (username, workspace, password_hash, now))
        return username

    def signin(self, username, password, client):
        # Reserve one verification per client per second before running memory-hard KDF.
        host_sig = _fingerprint(client)
        now = time.time()
        with self.db.tx() as conn:
            limit = conn.execute('SELECT * FROM signin_limits WHERE client_hash=?', (host_sig,)).fetchone()
            if limit and limit['available_at'] > now:
                raise ApiError('SIGNIN_THROTTLED', 'Wait before trying to sign in again.', 429, retryable=True)
            failures = limit['failures'] if limit and now - limit['updated_at'] < 3600 else 0
            conn.execute('DELETE FROM signin_limits WHERE updated_at<?', (now - 86400,))
            conn.execute('INSERT OR REPLACE INTO signin_limits VALUES (?,?,?,?)', (host_sig, failures, now + 1, now))
            row = conn.execute('SELECT password_hash FROM owners WHERE username=?', (username,)).fetchone()
        encoded = row['password_hash'] if row else 'scrypt-v1$' + '00' * 16 + '$' + '00' * 64
        name, salt, saved = encoded.split('$')
        verified = hmac.compare_digest(bytes.fromhex(saved), _hash(password, bytes.fromhex(salt)))
        if name != 'scrypt-v1' or not row or not verified:
            delay = min(MAX_SIGNIN_DELAY, 2**min(failures, 9))
            with self.db.tx() as conn:
                conn.execute('UPDATE signin_limits SET failures=?,available_at=? WHERE client_hash=?',
                             (failures + 1, time.time() + delay, host_sig))
            raise ApiError('INVALID_CREDENTIALS', 'The username or password did not match.', 401)
        with self.db.tx() as conn:
            conn.execute('DELETE FROM signin_limits WHERE client_hash=?', (host_sig,))
        return self.issue(username)

    def issue(self, username):
        token = secrets.token_urlsafe(32)
        now = time.time()
        with self.db.tx() as conn:
            conn.execute('DELETE FROM sessions WHERE expires_at<=?', (now,))
            conn.execute('INSERT INTO sessions VALUES (?,?,?)', (_fingerprint(token), username, now + SESSION_SECONDS))
        return token

    def lookup(self, token):
        if not token or not re.fullmatch(r'[A-Za-z0-9_-]{43}', token):
            return None
        with self.db.read() as conn:
            return conn.execute('SELECT o.username,o.workspace_id FROM sessions s JOIN owners o ON s.owner=o.username '
                                'WHERE s.token_hash=? AND s.expires_at>?', (_fingerprint(token), time.time())).fetchone()

    def signout(self, token):
        if token:
            with self.db.tx() as conn:
                conn.execute('DELETE FROM sessions WHERE token_hash=?', (_fingerprint(token),))


def _secret_ref(ref):
    if not isinstance(ref, str) or len(ref) > 256 or not re.fullmatch(r'[A-Za-z0-9:_.-]+', ref):
        raise ValueError('Invalid credential reference')
    return ref


class MemorySecrets:
    """Development-only backend. Restart deliberately loses configurable keys."""

    mode = 'memory-development'

    def __init__(self):
        self._store = {}

    def health(self):
        return {'state': 'development_only', 'itemAccessVerified': False}

    def put(self, ref, secret):
        self._store[_secret_ref(ref)] = secret
        return ref

    def get(self, ref):
        return self._store.get(_secret_ref(ref)) if ref else None

    def delete(self, ref):
        if ref:
            self._store.pop(_secret_ref(ref), None)


class MacKeychain:
    """Security.framework bindings; secret values never travel via subprocess arguments."""

    mode = 'macos-keychain'

    def __init__(self, root: Path):
        from ctypes import CDLL, POINTER, c_int32, c_uint32, c_void_p

        self.name = ('org.vocs.studio.' + _fingerprint(str(root))[:24]).encode('ascii')
        self.security = CDLL('/System/Library/Frameworks/Security.framework/Security')
        self.cf = CDLL('/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation')
        self.find = self.security.SecKeychainFindGenericPassword
        self.find.argtypes = [c_void_p, c_uint32, c_void_p, c_uint32, c_void_p, POINTER(c_uint32), POINTER(c_void_p), POINTER(c_void_p)]
        self.add = self.security.SecKeychainAddGenericPassword
        self.add.argtypes = [c_void_p, c_uint32, c_void_p, c_uint32, c_void_p, c_uint32, c_void_p, POINTER(c_void_p)]
        self.modify = self.security.SecKeychainItemModifyAttributesAndData
        self.modify.argtypes = [c_void_p, c_void_p, c_uint32, c_void_p]
        self.remove = self.security.SecKeychainItemDelete
        self.remove.argtypes = [c_void_p]
        self.free = self.security.SecKeychainItemFreeContent
        self.free.argtypes = [c_void_p, c_void_p]
        for fn in (self.find, self.add, self.modify, self.remove, self.free):
            fn.restype = c_int32
        self.cf.CFRelease.argtypes = [c_void_p]
        self.cf.CFRelease.restype = None
        self.copy_default = self.security.SecKeychainCopyDefault
        self.copy_default.argtypes = [POINTER(c_void_p)]
        self.copy_default.restype = c_int32
        self.status = self.security.SecKeychainGetStatus
        self.status.argtypes = [c_void_p, POINTER(c_uint32)]
        self.status.restype = c_int32

    def health(self):
        """Inspect default login-store flags without reading or writing a password."""
        from ctypes import byref, c_uint32, c_void_p

        item, flags = c_void_p(), c_uint32()
        code = self.copy_default(byref(item))
        try:
            if code == 0 and item:
                code = self.status(item, byref(flags))
            state = 'unavailable' if code or not item else 'unlocked' if flags.value & 1 else 'locked'
            return {'state': state, 'itemAccessVerified': False, 'statusCode': code}
        finally:
            if item:
                self.cf.CFRelease(item)

    @staticmethod
    def _check(status):
        if status != 0:
            raise ApiError('KEYCHAIN_UNAVAILABLE', 'Unlock the login Keychain or allow this service to access it.', 503,
                           details={'keychainStatus': status}, retryable=True)

    def _lookup(self, ref, data=False):
        from ctypes import byref, c_uint32, c_void_p

        account = _secret_ref(ref).encode('ascii')
        length, value, item = c_uint32(), c_void_p(), c_void_p()
        result = self.find(None, len(self.name), self.name, len(account), account,
                           byref(length) if data else None, byref(value) if data else None, byref(item))
        return result, item, length.value, value

    def get(self, ref):
        from ctypes import string_at

        if not ref:
            return None
        result, item, length, value = self._lookup(ref, True)
        if result == -25300:  # errSecItemNotFound
            return None
        self._check(result)
        try:
            return string_at(value, length).decode()
        finally:
            if value:
                self.free(None, value)
            if item:
                self.cf.CFRelease(item)

    def put(self, ref, secret):
        account, data = _secret_ref(ref).encode('ascii'), secret.encode()
        result, item, _, _ = self._lookup(ref)
        if result == -25300:
            self._check(self.add(None, len(self.name), self.name, len(account), account, len(data), data, None))
        else:
            self._check(result)
            try:
                self._check(self.modify(item, None, len(data), data))
            finally:
                self.cf.CFRelease(item)
        return ref

    def delete(self, ref):
        if not ref:
            return
        result, item, _, _ = self._lookup(ref)
        if result == -25300:
            return
        self._check(result)
        try:
            self._check(self.remove(item))
        finally:
            self.cf.CFRelease(item)
