"""Private fixture for the pinned Windows Standard PLA wall-count rehearsal."""

import re
from contextlib import contextmanager, suppress
from dataclasses import replace
from hashlib import sha256
from pathlib import Path
from shutil import copyfile, copytree, ignore_patterns
from tempfile import NamedTemporaryFile, mkdtemp

from services.api.adapters.slicers import SliceError, bambu, catalog
from services.api.adapters.slicers.presets import bounded_read, json_bytes, load_json

CANDIDATE_ID = 'fixture-only-pla-wall-calibration'
CANDIDATE_LABEL = 'Fixture PLA wall calibration'
MODE_FILE = 'wall-calibration-mode'
NATIVE_COUNT_FILE = 'wall-calibration-native-count'
VARIANT = 'bambu-win-x64-02.09.01.70'
STOCK_ID = 'bambu-p2s-04-pla-standard'
STOCK_PROFILE_HASH = '95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a'
_RECORD_HASH = 'bd717302941aeaf8fe24da4769c9b01d0b10510df884c65d0ce2bf968e0762a0'
_DISCOVERY_ENTRY = {'id': CANDIDATE_ID, 'label': CANDIDATE_LABEL}
_REVISIONS = {b'initial': 'A', b'reissued': 'B'}
_MODES = {*_REVISIONS, b'wrong-base', b'metadata-drift'}
_MANIFEST = Path('profiles/slicer-capabilities.json')
_FIXTURE = Path('tests/fixtures/wall_calibration.py')


def _digest(data):
    return sha256(data).hexdigest()


def _unapproved():
    return SliceError('profile_unapproved', 'The wall calibration fixture requires the exact pinned Standard PLA base.')


def _pinned_record(record):
    return record.get('variant') == VARIANT and _digest(json_bytes(record)) == _RECORD_HASH


def _base_record(record):
    rows = record.get('profiles', [])
    if rows and rows[-1] == _DISCOVERY_ENTRY:
        record = record | {'profiles': rows[:-1]}
    if not _pinned_record(record):
        raise _unapproved()
    return record


def _home(home):
    if (not home.is_absolute() or home.is_symlink() or home.is_junction() or not home.is_dir()
            or home.resolve(strict=True) != home):
        raise ValueError('Wall calibration needs an existing, private test directory.')
    return home


def _seed_mode(home):
    with suppress(FileExistsError), (home / MODE_FILE).open('xb') as mode:
        mode.write(b'initial\n')


def _mode(home):
    try:
        raw = bounded_read(home / MODE_FILE, 16)
        value = raw[:-2] if raw.endswith(b'\r\n') else raw.removesuffix(b'\n')
        if value in _MODES:
            return value
    except (OSError, ValueError):
        pass
    raise SliceError('profile_unapproved', 'The wall calibration fixture mode is missing or invalid.')


def _candidate(stock, entry, mode):
    # The negative fixture changes the claim, not the installed stock or the resolver.
    claim = {
        'schemaVersion': 1, 'baseVariant': VARIANT, 'baseProfileId': STOCK_ID,
        'baseProfileHash': '0' * 64 if mode == b'wrong-base' else STOCK_PROFILE_HASH,
        'multiplierAllowed': False, 'wallLoops': 3, 'revision': _REVISIONS.get(mode, 'A'),
    }
    if ((stock.info['id'], stock.info['variant'], stock.info['profileHash']) !=
            (claim['baseProfileId'], claim['baseVariant'], claim['baseProfileHash'])
            or stock.info['profileHash'] != STOCK_PROFILE_HASH):
        raise _unapproved()
    base_hashes = {key: _digest(data) for key, data in stock.effective.items()}
    if (stock.info['presets'] != entry['presets'] or base_hashes != entry['effectiveFingerprints']
            or base_hashes != stock.info['effectiveHashes']):
        raise _unapproved()
    process = load_json(stock.effective['process'])
    if process.get('wall_loops') != '2' or json_bytes(process) != stock.effective['process']:
        raise _unapproved()
    effective = stock.effective | {'process': json_bytes(process | {'wall_loops': '3'})}
    hashes = base_hashes | {'process': _digest(effective['process'])}
    receipt = _digest(json_bytes(claim))
    sources = stock.info['sourceHashes'] | {'fixture/base-profile': STOCK_PROFILE_HASH, 'fixture/calibration-receipt': receipt}
    if mode == b'metadata-drift':
        # Deliberately outside the reduced hash, to exercise full-snapshot comparison.
        sources['fixture/metadata-drift'] = _digest(b'wall calibration fixture provenance drift\n')
    info = stock.info | {
        'id': CANDIDATE_ID, 'label': CANDIDATE_LABEL, 'sourceHashes': sources, 'effectiveHashes': hashes,
        'profileHash': _digest(json_bytes({'effectiveHashes': hashes, 'calibrationReceiptSha256': receipt})),
    }
    return replace(stock, info=info, effective=effective)


def _record_invoke(home):
    # The real supervisor runs one computation job at a time in a fixture home.
    # Publish one small number atomically so readers never see a partial count.
    destination = home / NATIVE_COUNT_FILE
    try:
        raw = bounded_read(destination, 8)
    except FileNotFoundError:
        raw = b'0\n'
    if not re.fullmatch(rb'(?:0|[1-9][0-9]{0,5})\n', raw) or int(raw) >= 999_999:
        raise RuntimeError('Invalid wall calibration native count.')
    with NamedTemporaryFile(dir=home, prefix='.wall-calibration-count-', delete=False) as stream:
        pending = Path(stream.name)
        try:
            stream.write(f'{int(raw) + 1}\n'.encode('ascii'))
            stream.close()
            pending.replace(destination)
        finally:
            stream.close()
            pending.unlink(missing_ok=True)


@contextmanager
def _installed(home, observe_native):
    records, profile, invoke = catalog.records, catalog.profile, bambu.invoke
    resolved = None

    def discover():
        return [row | {'profiles': [*row['profiles'], _DISCOVERY_ENTRY.copy()]} if _pinned_record(row) else row
                for row in records()]

    def resolve(exe, record, selection):
        nonlocal resolved
        if selection != CANDIDATE_ID:
            return profile(exe, record, selection)
        resolved = None
        mode = _mode(home)
        base = _base_record(record)
        entry = next(row for row in base['profiles'] if row['id'] == STOCK_ID)
        candidate = _candidate(profile(exe, base, STOCK_ID), entry, mode)
        resolved = (exe, mode, candidate)
        return candidate

    def observed_invoke(exe, stage, selected):
        _record_invoke(home)
        mode = _mode(home)
        if (mode not in _REVISIONS or resolved is None or resolved[:2] != (exe, mode) or resolved[2] is not selected):
            raise SliceError('fixture_native_blocked', 'An unbound wall calibration invocation was blocked before launching Bambu.')
        return invoke(exe, stage, selected)

    catalog.records, catalog.profile = discover, resolve
    if observe_native:
        bambu.invoke = observed_invoke
    try:
        yield
    finally:
        catalog.records, catalog.profile = records, profile
        if observe_native:
            bambu.invoke = invoke


@contextmanager
def install(home: Path, *, observe_native=False):
    """Temporarily expose the candidate. The caller owns and cleans up its private home.

    An absent mode is created as ``initial``; update it only between test steps.
    With observation enabled, the count starts absent (zero) and even a blocked
    would-invoke counts. Only the resolved candidate in initial/reissued can run.
    """
    home = _home(home)
    _seed_mode(home)
    with _installed(home, observe_native):
        yield


def prepare_child(home: Path) -> Path:
    """Build a disposable ``computation.REPO`` for jobs run serially below home."""
    home = _home(home)
    _seed_mode(home)
    repo = Path(__file__).resolve().parents[2]
    child = Path(mkdtemp(prefix='wall-calibration-child-', dir=home))
    copytree(repo / 'services', child / 'services', ignore=ignore_patterns('__pycache__', '*.pyc'))
    for relative in (_MANIFEST, _FIXTURE):
        target = child / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        copyfile(repo / relative, target)
    (child / 'sitecustomize.py').write_text(_BOOTSTRAP, encoding='ascii')
    return child


_BOOTSTRAP = '''\
# Private copy only. Fail closed: site would swallow ordinary import exceptions.
import sys

if sys.orig_argv[1:3] == ['-m', 'services.workers.runner']:
    sys.dont_write_bytecode = True
    try:
        from pathlib import Path

        from tests.fixtures.wall_calibration import _child_install

        _fixture = _child_install(Path(__file__).resolve().parent, sys.orig_argv[3:])
        _fixture.__enter__()  # Hold for this one computation process.
    except Exception:
        raise SystemExit('Wall calibration worker bootstrap refused.') from None
'''


def _child_install(child, args):
    home, work = _home(child.parent), Path.cwd().resolve()
    request, out = work / 'request.json', work / 'out'
    if (not work.is_relative_to(home) or work == home or work.is_relative_to(child)
            or list(map(Path, args)) != [request, out] or catalog._MANIFEST != child / _MANIFEST
            or request.resolve(strict=True) != request or out.resolve(strict=True) != out):
        raise RuntimeError('Wall calibration worker is outside its private home or supervisor invocation.')
    # Do not recreate a mode file removed after admission in the parent.
    return _installed(home, observe_native=True)
