"""Local, read-only inventory of rowless content-addressed files.

Having no row in the selected database is not proof that bytes are disposable.
This module deliberately has no apply or unlink code.
"""

import hashlib
import os
import re
import sqlite3
import stat
import time

from services.api.core import ASSET_ALLOWANCE, ApiError
from services.api.state_gate import is_linked

_SHARD = re.compile(r'[0-9a-f]{2}\Z')
_REST = re.compile(r'[0-9a-f]{62}\Z')
_SHA = re.compile(r'[0-9a-f]{64}\Z')
_GRACE_SECONDS = 24 * 60 * 60


def _snapshot(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def _plain_folder(path, dev):
    info = path.lstat()
    return not is_linked(info) and stat.S_ISDIR(info.st_mode) and info.st_dev == dev and not path.is_mount()


def _match(path, info, expected):
    flags = os.O_RDONLY | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NONBLOCK', 0) | getattr(os, 'O_NOFOLLOW', 0)
    with os.fdopen(os.open(path, flags), 'rb') as source:
        opened = os.fstat(source.fileno())
        # Windows lstat and fstat can report different meanings for ctime.
        # Match identity and stable fields across APIs; compare change times
        # only between observations made by the same API.
        if (not os.path.samestat(info, opened) or not stat.S_ISREG(opened.st_mode) or opened.st_nlink != 1
                or (opened.st_size, opened.st_mtime_ns) != (info.st_size, info.st_mtime_ns)):
            return False
        actual = hashlib.file_digest(source, 'sha256').hexdigest()
        return (actual == expected and _snapshot(os.fstat(source.fileno())) == _snapshot(opened)
                and _snapshot(path.lstat()) == _snapshot(info))


def inventory(db):
    """Call with an independently validated existing state reader. Return aggregate counts only."""
    dev = db.root.lstat().st_dev
    assets = db.root / 'assets'
    if not _plain_folder(assets, dev):
        raise ApiError('CLEANUP_UNSAFE_ROOT', 'Inspect assets only in a plain local state directory.', 409)
    invalid = ApiError('CLEANUP_INVALID_REGISTRY', 'The asset registry could not be verified.', 409)
    try:
        with db.read() as conn:
            protected = {row[0] for row in conn.execute('SELECT DISTINCT sha256 FROM main.assets')}
    except sqlite3.Error as exc:
        raise invalid from exc
    if any(not isinstance(sha, str) or not _SHA.fullmatch(sha) for sha in protected):
        raise invalid
    cutoff = time.time() - _GRACE_SECONDS
    report = {'verifiedRowlessCount': 0, 'verifiedRowlessLogicalBytes': 0,
              'skipped': {'unsafeShards': 0, 'ineligibleFiles': 0, 'mismatchedOrChanged': 0, 'unreadable': 0},
              'deletionAvailable': False}
    skips = report['skipped']
    for shard in assets.iterdir():
        if not _SHARD.fullmatch(shard.name):
            continue
        try:
            if not _plain_folder(shard, dev):
                skips['unsafeShards'] += 1
                continue
            for path in shard.iterdir():
                sha = shard.name + path.name
                if not _REST.fullmatch(path.name) or sha in protected:
                    continue
                try:
                    info = path.lstat()
                    if (is_linked(info) or not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_dev != dev
                            or info.st_mtime > cutoff or not 0 < info.st_size <= ASSET_ALLOWANCE):
                        skips['ineligibleFiles'] += 1
                    elif not _match(path, info, sha):
                        skips['mismatchedOrChanged'] += 1
                    else:
                        report['verifiedRowlessCount'] += 1
                        report['verifiedRowlessLogicalBytes'] += info.st_size
                except OSError:
                    skips['unreadable'] += 1
        except OSError:
            skips['unreadable'] += 1
    return report
