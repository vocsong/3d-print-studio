"""Offline, metadata-only inventory of possible interrupted AssetStore staging."""

import os
import re
import stat
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

from services.api.core import ASSET_ALLOWANCE, ASSET_STAGING_PREFIX, ApiError
from services.api.domain.cleanup_storage import (
    _TreeChanged,
    _check_member,
    _directory,
    _existing_state,
    _fingerprint,
    _offline_state,
    _private_directory,
    _read,
)
from services.api.state_gate import is_linked

# CPython 3.13 mkstemp name suffix. A match is a candidate, not proof of origin.
_NAME = re.compile(re.escape(ASSET_STAGING_PREFIX) + r'[a-z0-9_]{8}')
_SHARD = re.compile(r'[0-9a-fA-F]{2}')
MAX_SCAN_ENTRIES = 25_000  # Every enumerated name consumes the shared cap, even non-matches.
_SKIP_REASONS = ('unsafeShards', 'unsafeEntries', 'linkedEntries', 'changedOrUnreadable')


@dataclass
class _Scan:
    entries: int = 0
    count: int = 0
    size: int = 0
    skipped: Counter = field(default_factory=Counter)

    def names(self, iterator):
        while self.entries < MAX_SCAN_ENTRIES:
            entry = next(iterator, None)
            if entry is None:
                break
            self.entries += 1
            yield entry.name


def _unsafe_assets():
    return ApiError('CLEANUP_UNSAFE_ROOT', 'Inspect staging only in a private, plain local asset store.', 409)


def _plain_private_directory(scope, path, info):
    return _directory(info) and scope.on_volume(path, info) and _private_directory(path, info)


def _check_assets(scope, assets, info):
    scope.check()
    try:
        _check_member(scope, assets, info, unchanged=True)
    except (OSError, _TreeChanged) as exc:
        raise _unsafe_assets() from exc


def _measure(scope, path):
    """Return logical bytes or a fixed skip reason, never read file contents."""
    if path in scope.mounts:
        return 'unsafeEntries'
    info = path.lstat()
    if (not info.st_ino or is_linked(info) or not stat.S_ISREG(info.st_mode)
            or not scope.on_volume(path, info)):
        return 'unsafeEntries'
    if info.st_nlink > 1:
        # A crash after os.link can leave the canonical file and temporary name on the same inode.
        return 'linkedEntries'
    if info.st_nlink != 1 or not 0 <= info.st_size <= ASSET_ALLOWANCE:
        return 'unsafeEntries'
    if _fingerprint(path.lstat()) != _fingerprint(info):
        return 'changedOrUnreadable'
    return info.st_size


def _scan_shard(scope, assets, assets_info, shard, scan):
    _check_assets(scope, assets, assets_info)
    canonical = shard.with_name(shard.name.lower())
    if shard in scope.mounts or canonical in scope.mounts:
        scan.skipped['unsafeShards'] += 1
        return
    try:
        info = shard.lstat()
        if not _plain_private_directory(scope, shard, info):
            scan.skipped['unsafeShards'] += 1
            return
        if canonical.name != shard.name:
            # On a case-insensitive volume the writer can use a directory that
            # enumerates with other casing. Never treat a distinct directory as its shard.
            try:
                target = canonical.lstat()
            except FileNotFoundError:
                return
            if not _directory(target) or not os.path.samestat(target, info):
                return
        _check_member(scope, shard, info, unchanged=True)
        count, size, skipped = 0, 0, Counter()
        with os.scandir(shard) as entries:
            for name in scan.names(entries):
                if not _NAME.fullmatch(name):
                    continue
                _check_assets(scope, assets, assets_info)
                _check_member(scope, shard, info, unchanged=True)
                try:
                    result = _measure(scope, shard / name)
                except OSError:
                    result = 'changedOrUnreadable'
                if isinstance(result, str):
                    skipped[result] += 1
                else:
                    count += 1
                    size += result
        _check_assets(scope, assets, assets_info)
        _check_member(scope, shard, info, unchanged=True)
        if not _private_directory(shard, info):
            raise _TreeChanged()
    except (OSError, _TreeChanged):
        # Do not include provisional totals from a changed or unreadable directory.
        scan.skipped['changedOrUnreadable'] += 1
        return
    scan.count += count
    scan.size += size
    scan.skipped.update(skipped)


def _scan(scope):
    scope.check()
    assets = scope.root / 'assets'
    if assets in scope.mounts:
        raise _unsafe_assets()
    try:
        info = assets.lstat()
        if not _plain_private_directory(scope, assets, info):
            raise _unsafe_assets()
    except OSError as exc:
        raise _unsafe_assets() from exc
    _check_assets(scope, assets, info)
    scan = _Scan()
    with os.scandir(assets) as entries:
        for name in scan.names(entries):
            if scan.entries < MAX_SCAN_ENTRIES and _SHARD.fullmatch(name):
                _scan_shard(scope, assets, info, assets / name, scan)
    _check_assets(scope, assets, info)
    if not _private_directory(assets, info):
        raise _unsafe_assets()
    limit_reached = scan.entries == MAX_SCAN_ENTRIES
    return {'candidateCount': scan.count, 'candidateLogicalBytes': scan.size, 'entriesScanned': scan.entries,
            'entryLimit': MAX_SCAN_ENTRIES, 'limitReached': limit_reached,
            'complete': not (limit_reached or scan.skipped), 'deletionAvailable': False,
            'skipped': {kind: scan.skipped[kind] for kind in _SKIP_REASONS}}


def inspect_staging(path: Path):
    """Hold the service and both worker fences through the bounded, aggregate read."""
    try:
        state = _existing_state(path)
        with _offline_state(state) as current:
            with _read(current):
                pass  # Validate the existing schema without migrating or keeping a SQLite snapshot open.
            return _scan(current._scope)
    except (OSError, ValueError) as exc:
        raise ApiError('STAGING_INSPECTION_UNAVAILABLE', 'Asset staging could not be inspected. Check local storage.', 409) from exc
