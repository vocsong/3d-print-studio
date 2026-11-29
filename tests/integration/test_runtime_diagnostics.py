"""Read the runtime log and stderr bytes from disposable, offline service fixtures."""

import json
import logging
import os
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from textwrap import dedent
from threading import Event, Thread
from weakref import ref

import pytest
from fastapi.testclient import TestClient

from services.api import app as api_app, runtime_diagnostics, state_gate
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import REPO, ApiError, new_id
from services.api.domain import event_retention
from services.api.settings import Settings
from services.api.state_gate import local_state
from services.api.version import VERSION

LOG_NAME = 'runtime.jsonl'
SLOTS = (LOG_NAME, LOG_NAME + '.1', LOG_NAME + '.2')
REQUEST = 'request_failed correlation=%s category=%s'
JOB = 'job_failed id=%s correlation=%s category=%s'


@pytest.fixture
def warning_logs():
    root_logger = logging.getLogger()
    old_level = root_logger.level
    root_logger.setLevel(logging.WARNING)
    try:
        yield
    finally:
        root_logger.setLevel(old_level)


@pytest.fixture
def log_dir(tmp_path):
    path = tmp_path / 'state' / 'logs'
    path.parent.mkdir(mode=0o700)
    path.mkdir(mode=0o700)
    return path


def _correlation():
    return 'r.' + new_id()


def _event(level, component, code, **fields):
    return {'schemaVersion': 1, 'level': level, 'component': component, 'code': code, **fields}


def _records(raw):
    assert raw.endswith(b'\n'), raw
    rows = [json.loads(line) for line in raw.decode('utf-8').splitlines()]
    for row in rows:
        assert type(row['schemaVersion']) is int
        assert datetime.fromisoformat(row.pop('occurredAt')).utcoffset() == timedelta(0)
    return rows


def test_runtime_file_projects_faults_without_arguments_traces_or_extras(log_dir, warning_logs, monkeypatch):
    server = logging.getLogger('uvicorn.error')
    argument = 'synthetic private query token'
    error = 'synthetic raw exception detail'
    formatted = 'synthetic already-formatted traceback detail'
    cached = 'synthetic cached exception text'
    stack = 'synthetic stack detail'
    extra = 'synthetic extra credential'
    extra_correlation, extra_entity = _correlation(), new_id()

    with monkeypatch.context() as isolated:
        # Do not let pytest's formatter turn the first raw exc_info into cached exc_text.
        isolated.setattr(logging.getLogger(), 'handlers', [])
        with runtime_diagnostics.managed_log(log_dir.parent):
            try:
                raise RuntimeError(error)
            except RuntimeError:
                server.exception('Unexpected error for %s', argument, extra={'credential': extra})
            record = server.makeRecord(
                server.name, logging.WARNING, __file__, 1,
                'Traceback (most recent call last):\n' + formatted, (), None,
                extra={'correlationId': extra_correlation, 'entityId': extra_entity}, sinfo=stack,
            )
            record.exc_text = cached
            server.handle(record)

    raw = (log_dir / LOG_NAME).read_bytes()
    for private in (argument, error, formatted, cached, stack, extra, extra_correlation, extra_entity):
        assert private.encode() not in raw
    assert _records(raw) == [_event('error', 'server', 'framework_fault'), _event('warning', 'server', 'framework_fault')]


def test_runtime_file_retains_ids_only_for_exact_first_party_templates_and_positions(log_dir, warning_logs):
    api, jobs = logging.getLogger('studio.api'), logging.getLogger('studio.jobs')
    request_id, job_id, job_correlation = _correlation(), new_id(), _correlation()
    category, child_id, wrong_logger_id, altered_id, rendered_id, newline_id = (_correlation() for _ in range(6))
    extra_id, legacy_id = new_id(), new_id()
    upper_case = 'r.A' + new_id()[1:]
    with runtime_diagnostics.managed_log(log_dir.parent):
        api.error(REQUEST, request_id, category, extra={'entityId': extra_id})
        jobs.error(JOB, job_id, job_correlation, category)
        logging.getLogger('studio.api.fixture').error(REQUEST, child_id, category)
        api.error(JOB, new_id(), wrong_logger_id, category)
        api.error(REQUEST + ' ', altered_id, category)
        api.error(REQUEST % (rendered_id, category))
        api.error(REQUEST, upper_case, category)
        jobs.error(JOB, job_id, newline_id + '\n', category)
        jobs.error(JOB, job_id, legacy_id, category)  # Pending upgrade-era jobs may contain caller-chosen IDs.
        jobs.error(JOB, job_correlation, job_id, category)  # Right shapes, wrong fields.

    raw = (log_dir / LOG_NAME).read_bytes()
    for private in (category, extra_id, child_id, wrong_logger_id, altered_id, rendered_id, upper_case, newline_id, legacy_id):
        assert private.encode() not in raw
    assert _records(raw) == [
        _event('error', 'api', 'request_failed', correlationId=request_id),
        _event('error', 'jobs', 'job_failed', entityId=job_id, correlationId=job_correlation),
        _event('error', 'dependency', 'framework_fault'),
        *[_event('error', 'api', 'component_fault')] * 3,
        _event('error', 'api', 'request_failed'),
        _event('error', 'jobs', 'job_failed', entityId=job_id),
        _event('error', 'jobs', 'job_failed', entityId=job_id),
        _event('error', 'jobs', 'job_failed'),
    ]


@pytest.mark.parametrize('slot', SLOTS)
def test_managed_log_refuses_hardlinks_without_modifying_the_target(log_dir, tmp_path, slot):
    target = tmp_path / 'outside-log-directory.txt'
    target.touch(mode=0o600)
    target.write_bytes(b'synthetic outside log target')
    before = target.stat()
    alias = log_dir / slot
    os.link(target, alias)
    assert alias.lstat().st_nlink == 2 and alias.samefile(target)

    with pytest.raises(ApiError) as refused, runtime_diagnostics.managed_log(log_dir.parent):
        pytest.fail('managed_log attached with a hardlinked file in its rotation series')

    assert refused.value.code == 'RUNTIME_LOG_UNSAFE'
    assert list(log_dir.iterdir()) == [alias]
    assert alias.samefile(target) and os.path.samestat(target.stat(), before)
    assert target.stat().st_mtime_ns == before.st_mtime_ns
    assert target.read_bytes() == b'synthetic outside log target'


def test_managed_log_refuses_a_linked_log_directory(log_dir, tmp_path):
    target = tmp_path / 'outside-logs'
    target.mkdir(mode=0o700)
    sentinel = target / LOG_NAME
    sentinel.touch(mode=0o600)
    sentinel.write_bytes(b'synthetic outside directory target')
    log_dir.rmdir()
    if os.name == 'nt':
        result = subprocess.run(['cmd.exe', '/d', '/c', 'mklink', '/J', str(log_dir), str(target)],
                                capture_output=True, timeout=10)
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert log_dir.is_junction()
    else:
        log_dir.symlink_to(target, target_is_directory=True)
        assert log_dir.is_symlink()

    with pytest.raises(ApiError) as refused, runtime_diagnostics.managed_log(log_dir.parent):
        pytest.fail('managed_log followed a linked directory')

    assert refused.value.code == 'RUNTIME_LOG_UNSAFE'
    assert log_dir.samefile(target)
    assert list(target.iterdir()) == [sentinel]
    assert sentinel.read_bytes() == b'synthetic outside directory target'


def test_rotation_retains_bounded_complete_records_and_leaves_unowned_files_untouched(log_dir, warning_logs, monkeypatch):
    assert runtime_diagnostics.MAX_BYTES == 1 << 20
    assert runtime_diagnostics.BACKUP_COUNT == 2
    limit = 512
    monkeypatch.setattr(runtime_diagnostics, 'MAX_BYTES', limit)
    untouched = {}
    for name in ('service.log', 'service-errors.log', 'runtime.jsonl.3', 'runtime.jsonl.old', 'unrelated.log'):
        path = log_dir / name
        data = f'synthetic legacy/unknown: {name}\n'.encode() * 32
        path.write_bytes(data)
        untouched[path] = (data, path.stat())

    ids = [_correlation() for _ in range(24)]
    api = logging.getLogger('studio.api')
    with runtime_diagnostics.managed_log(log_dir.parent):
        for ident in ids:
            api.error(REQUEST, ident, 'synthetic error category')

    assert {p.name for p in log_dir.iterdir()} == set(SLOTS) | {p.name for p in untouched}
    retained = []
    for name in reversed(SLOTS):
        raw = (log_dir / name).read_bytes()
        assert 0 < len(raw) <= limit
        retained.extend(_records(raw))
    assert 0 < len(retained) < len(ids)
    assert retained == [_event('error', 'api', 'request_failed', correlationId=ident) for ident in ids[-len(retained):]]
    for path, (data, before) in untouched.items():
        current = path.stat()
        assert os.path.samestat(before, current) and current.st_mtime_ns == before.st_mtime_ns
        assert path.read_bytes() == data


def test_runtime_file_follows_service_lock_and_detaches_on_shutdown(tmp_path, warning_logs, monkeypatch):
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), start_workers=False, managed_logs=True)
    root = app.state.db.root
    path = root / 'logs' / LOG_NAME
    assert not path.exists()
    with local_state(root):
        with pytest.raises(ApiError) as busy, TestClient(app):
            pytest.fail('lifespan started without owning the state')
        assert busy.value.code == 'STATE_BUSY'
        assert not path.exists()

    caller_id = _correlation()  # Even a client-supplied value of the right shape is not authoritative.
    private = 'synthetic request exception detail'

    def fail_lookup(_):
        raise RuntimeError(private)

    with TestClient(app) as client:
        assert client.get('/api/v1/health').status_code == 200
        monkeypatch.setattr(app.state.auth, 'lookup', fail_lookup)
        failed = client.get('/api/v1/health', headers={'X-Request-ID': caller_id})
        assert failed.status_code == 500
        server_id = failed.headers['X-Request-ID']
        assert re.fullmatch(r'r\.[0-9a-f]{32}', server_id) and server_id != caller_id
        assert failed.json()['correlationId'] == server_id
        raw = path.read_bytes()
        assert caller_id.encode() not in raw and private.encode() not in raw
        assert _records(raw) == [_event('error', 'api', 'request_failed', correlationId=server_id)]

    stopped = path.read_bytes()
    with local_state(root):  # A clean shutdown also released the state gate.
        logging.getLogger('studio.api').error(REQUEST, _correlation(), 'synthetic late fault')
        assert path.read_bytes() == stopped


def _expiry_fixture(path, monkeypatch):
    now = datetime(2025, 5, 1, tzinfo=timezone.utc)
    monkeypatch.setattr(runtime_diagnostics, '_utc_now', lambda: now)
    formatter = runtime_diagnostics.RuntimeFormatter()
    record = logging.LogRecord('studio.api', logging.ERROR, __file__, 1, REQUEST, (_correlation(), 'fixture'), None)
    row = []
    for delta in (31, 0):
        record.created = (now - timedelta(days=delta)).timestamp()
        row.append(formatter.format(record).encode('ascii') + b'\n')
    path.touch(mode=0o600)
    path.write_bytes(b''.join(row))
    return b''.join(row), row[1]


@pytest.mark.parametrize('fault', ['fsync', 'replace', 'privacy', 'acl_mismatch'])
def test_expiry_failed_publication_keeps_the_slot_then_retries(log_dir, warning_logs, monkeypatch, caplog, fault):
    path = log_dir / LOG_NAME
    old, kept = _expiry_fixture(path, monkeypatch)
    before = path.stat()
    private = 'synthetic unpublished storage fault detail'
    calls = []

    def refuse(*_):
        calls.append(fault)
        if fault in ('privacy', 'acl_mismatch'):
            if fault == 'acl_mismatch':
                assert _[-1].stat().st_size == 0  # No copy before matching access policy.
            return False
        raise OSError(private)

    with monkeypatch.context() as faulted:
        if fault == 'privacy':
            faulted.setattr(runtime_diagnostics, '_expiry_private', refuse)
        elif fault == 'acl_mismatch':
            faulted.setattr(runtime_diagnostics, '_matching_replacement_acl', refuse)
        else:
            faulted.setattr(runtime_diagnostics.os, fault, refuse)
        with runtime_diagnostics.managed_log(log_dir.parent):
            assert path.read_bytes() == old and os.path.samestat(before, path.stat())
            assert {p.name for p in log_dir.iterdir()} == {LOG_NAME}
    assert calls == [fault]
    assert private not in caplog.text
    assert [r.msg for r in caplog.records if r.name == 'studio.runtime'] == ['runtime_log_expiry_incomplete']

    if os.name == 'nt':
        from services.api.domain.cleanup_storage import _windows_private_descriptor

        original_acl = _windows_private_descriptor(path)
        assert original_acl is not None
    with runtime_diagnostics.managed_log(log_dir.parent):
        assert path.read_bytes() == kept
        if os.name == 'nt':
            assert _windows_private_descriptor(path) == original_acl
        new = _correlation()
        logging.getLogger('studio.api').error(REQUEST, new, 'synthetic fresh append')
    assert not os.path.samestat(before, path.stat())
    assert path.read_bytes().startswith(kept)
    assert _records(path.read_bytes())[-1] == _event('error', 'api', 'request_failed', correlationId=new)


@pytest.mark.parametrize('foreign_contents', [False, True], ids=['orphan', 'foreign-contents'])
def test_expiry_reclaims_only_its_reserved_staged_file(log_dir, warning_logs, monkeypatch, foreign_contents):
    path = log_dir / LOG_NAME
    old, kept = _expiry_fixture(path, monkeypatch)
    reserved = log_dir / runtime_diagnostics._EXPIRY_STAGE
    reserved.mkdir(mode=0o700)
    stage = reserved / 'records'
    stage.touch(mode=0o600)
    stage.write_bytes(kept)
    foreign = reserved / 'untouched.txt'
    if foreign_contents:
        foreign.write_bytes(b'synthetic unrelated file')
    other = log_dir / '.runtime-expiry-unrelated'
    other.write_bytes(b'not a reserved entry')
    with runtime_diagnostics.managed_log(log_dir.parent):
        if foreign_contents:
            assert path.read_bytes() == old
            assert stage.read_bytes() == kept and foreign.read_bytes() == b'synthetic unrelated file'
        else:
            assert path.read_bytes() == kept and not reserved.exists()
        assert other.read_bytes() == b'not a reserved entry'


def test_expiry_skips_changed_slot_after_staging(log_dir, warning_logs, monkeypatch):
    path = log_dir / LOG_NAME
    old, fresh = _expiry_fixture(path, monkeypatch)
    outside = log_dir / 'untouched-fixture.jsonl'
    fsync = os.fsync

    def swap_checked_slot(handle):
        fsync(handle)
        path.rename(outside)
        path.touch(mode=0o600)
        path.write_bytes(fresh + fresh)

    monkeypatch.setattr(runtime_diagnostics.os, 'fsync', swap_checked_slot)
    with runtime_diagnostics.managed_log(log_dir.parent):
        assert outside.read_bytes() == old
        assert path.read_bytes() == fresh + fresh
    assert {p.name for p in log_dir.iterdir()} == {LOG_NAME, outside.name}


@pytest.mark.skipif(os.name != 'nt', reason='requires Windows file sharing semantics')
def test_expiry_preserves_slot_with_live_windows_read_handle(log_dir, warning_logs, monkeypatch):
    path = log_dir / LOG_NAME
    old, kept = _expiry_fixture(path, monkeypatch)
    before = path.stat()
    with path.open('rb') as reader:  # CRT readers do not share deletion on this Windows path.
        with runtime_diagnostics.managed_log(log_dir.parent):
            assert reader.read() == old
            assert path.read_bytes() == old and os.path.samestat(before, path.stat())
    assert {p.name for p in log_dir.iterdir()} == {LOG_NAME}
    with runtime_diagnostics.managed_log(log_dir.parent, retention_days=30):
        assert path.read_bytes() == kept
    assert not os.path.samestat(before, path.stat())


@pytest.mark.parametrize(('output', 'wanted'), [
    (b'-rw-------  1 501  20  512 May  1 11:00 example\n', True),
    (b'-rw-------+ 1 501  20  512 May  1 11:00 example\n 0: group:everyone allow read\n', False),
    (b'-rw-------@ 1 501  20  512 May  1 11:00 example\n', False),
    (b'-rw-------  1 501  20  512 May  1 11:00 example\nunexpected extra row\n', False),
])
def test_macos_expiry_acl_probe_accepts_only_plain_entries(tmp_path, monkeypatch, output, wanted):
    path = tmp_path / 'synthetic log'

    def fixture(args, **kwargs):
        assert args == ['/bin/ls', '-ldenb', os.fspath(path)]
        assert kwargs['check'] and kwargs['timeout'] == 2 and kwargs['stderr'] == subprocess.PIPE
        assert kwargs['env'] == {'LC_ALL': 'C'}
        return subprocess.CompletedProcess(args, 0, stdout=output, stderr=b'')

    monkeypatch.setattr(runtime_diagnostics.subprocess, 'run', fixture)
    assert runtime_diagnostics._plain_macos_acl(path) is wanted


@pytest.mark.parametrize('blocked', ['expiry', 'append'])
def test_stalled_runtime_file_io_detaches_handler_without_releasing_gate(tmp_path, warning_logs, monkeypatch, blocked):
    monkeypatch.setattr(api_app, '_module', lambda _: None)
    monkeypatch.setattr(event_retention, 'INTERVAL_SECONDS', 0.02)
    entered, release = Event(), Event()
    retained, joins = [], []
    monkeypatch.setattr(state_gate, '_undrained_state_locks', retained)
    runtime, sink, teardown = None, None, None
    expire_slot, start, join = runtime_diagnostics._RuntimeLog._expire_slot, event_retention.EventRetention.start, Thread.join

    def start_sweep(worker):
        nonlocal runtime
        runtime = worker
        start(worker)

    def hold(handler):
        nonlocal sink
        if runtime is not None and not entered.is_set():
            sink = handler
            entered.set()
            assert release.wait(8), 'runtime file sink could not detach while blocked'

    def hold_slot(handler, item, cutoff):
        hold(handler)
        expire_slot(handler, item, cutoff)

    def timed_join(thread, timeout=None):
        if runtime is not None and thread is runtime.thread:
            joins.append(timeout)
            timeout = 0
        return join(thread, timeout)

    if blocked == 'expiry':
        monkeypatch.setattr(runtime_diagnostics._RuntimeLog, '_expire_slot', hold_slot)
    else:
        original_open = runtime_diagnostics._RuntimeLog._open

        def hold_open(handler):
            hold(handler)
            return original_open(handler)

        def write_in_worker(*_):
            if runtime is not None:
                logging.getLogger('studio.api').error(REQUEST, _correlation(), 'fixture held append')

        monkeypatch.setattr(runtime_diagnostics._RuntimeLog, '_open', hold_open)
        monkeypatch.setattr(api_app, 'prune_events', write_in_worker)
    monkeypatch.setattr(event_retention.EventRetention, 'start', start_sweep)
    monkeypatch.setattr(Thread, 'join', timed_join)
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets(), managed_logs=True)
    root = app.state.db.root
    path = root / 'logs' / LOG_NAME
    try:
        with TestClient(app):
            assert entered.wait(5)
            if blocked == 'expiry':
                logging.getLogger('studio.api').error(REQUEST, _correlation(), 'fixture while sweep owns file I/O')
            assert path.read_bytes() == b''
        assert joins == [3] and runtime.thread.is_alive()
        assert sink._closed and sink not in logging.getLogger().handlers
        with pytest.raises(ApiError) as busy, local_state(root):
            pytest.fail('stalled log sweep must keep the state gate')
        assert busy.value.code == 'STATE_BUSY'
        # logging.shutdown still sees an abandoned handler through its weakref.
        teardown = Thread(target=logging.shutdown, args=([ref(sink)],), daemon=True)
        teardown.start()
        join(teardown, 2)
        assert not teardown.is_alive(), 'interpreter logging teardown waited for the stalled file sink'
        release.set()
        join(runtime.thread, 5)
        assert not runtime.thread.is_alive()
        assert path.read_bytes() == b''
        with pytest.raises(ApiError) as still_busy, local_state(root):
            pytest.fail('deferred sweep completion must not release the gate')
        assert still_busy.value.code == 'STATE_BUSY'
    finally:
        release.set()
        if teardown is not None:
            join(teardown, 5)
        if runtime is not None and runtime.thread is not None:
            runtime.shutdown.set()
            join(runtime.thread, 5)
        for lock in retained:
            lock.close()
    with local_state(root):
        assert path.read_bytes() == b''


def _production_env(root):
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith(('STUDIO_', 'UVICORN_'))}
    return dict(env, STUDIO_MODE='production', STUDIO_STATE=str(root), STUDIO_ORIGIN='https://127.0.0.1:8443',
                STUDIO_WEB=str(root / 'fixture-web'), WEB_CONCURRENCY='2')


def test_production_cli_projects_real_uvicorn_lifespan_failure(tmp_path):
    root = tmp_path / 'synthetic-private-state-name'
    # Bypass only the platform bind and keychain prerequisites; Uvicorn still runs the real lifespan.
    # Removing the empty logs directory makes startup fail before any listener or worker can start.
    child = dedent('''\
        import logging
        import sys
        from ipaddress import ip_address
        from pathlib import Path
        from services.api import app as api_app, cli
        from services.api.auth import MemorySecrets

        create_app = api_app.create_app

        def fixture_app(settings, **options):
            assert settings.secure and settings.state == Path(sys.argv[1])
            assert options['managed_logs'] is True
            app = create_app(settings, secret_store=MemorySecrets(), start_workers=False, **options)
            app.state.auth.bootstrap('fixture-owner', 'synthetic owner password')
            (app.state.db.root / 'logs').rmdir()
            logging.getLogger('uvicorn.access').critical('synthetic access token')
            orphan = logging.getLogger('synthetic.fixture.orphan')
            orphan.propagate = False
            orphan.handlers = []
            orphan.error('synthetic private fallback message')
            return app

        cli._serve_bind = lambda *_: ip_address('127.0.0.1')
        api_app.create_app = fixture_app
        raise SystemExit(cli.main(['serve', '--port', '0']))
        ''')
    result = subprocess.run([sys.executable, '-B', '-c', child, str(root)], cwd=REPO, env=_production_env(root),
                            capture_output=True, timeout=20)
    assert result.returncode == 3, (result.stdout, result.stderr)
    assert not result.stdout
    for private in (root.name.encode(), b'synthetic access token', b'synthetic private fallback message', b'Traceback'):
        assert private not in result.stderr
    *lines, phase = result.stderr.splitlines(keepends=True)
    assert json.loads(phase) == {'schemaVersion': 1, 'code': 'serve_server_failed', 'version': VERSION}
    rows = _records(b''.join(lines))
    assert _event('error', 'service', 'runtime_log_unavailable', version=VERSION) in rows
    assert [row for row in rows if row['component'] == 'server'] == [
        _event('error', 'server', 'framework_fault'),
        _event('error', 'server', 'server_startup_failed', version=VERSION),
    ]
    assert not (root / 'logs').exists()


def test_production_cli_reports_fixed_config_failure_before_state_initialization(tmp_path):
    root = tmp_path / 'uninitialized'
    host = 'synthetic-private-invalid-host'
    result = subprocess.run([sys.executable, '-B', '-m', 'services.api.cli', 'serve', '--host', host],
                            cwd=REPO, env=_production_env(root), capture_output=True, timeout=20)
    assert result.returncode == 2, (result.stdout, result.stderr)
    assert not result.stdout
    assert host.encode() not in result.stderr
    assert json.loads(result.stderr) == {'schemaVersion': 1, 'code': 'serve_config_failed', 'version': VERSION}
    assert not root.exists()
