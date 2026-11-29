"""Runtime diagnostic expiry over a disposable state root and real ASGI lifespans."""

import logging
from datetime import datetime, timedelta, timezone
from threading import Condition

import pytest
from fastapi.testclient import TestClient

from services.api import app as api_app, runtime_diagnostics
from services.api.auth import MemorySecrets
from services.api.core import ApiError
from services.api.domain import event_retention
from services.api.settings import Settings
from services.api.state_gate import local_state

SLOTS = ('runtime.jsonl', 'runtime.jsonl.1', 'runtime.jsonl.2')
NOW = datetime(2025, 1, 31, 23, 59, 59, tzinfo=timezone.utc)
DAY = timedelta(days=1)
SECOND = timedelta(seconds=1)
WAIT = 5


@pytest.fixture
def make_app(tmp_path, monkeypatch, caplog):
    # Keep lifecycle INFO out of the exact-byte fixtures, without hiding failures.
    caplog.set_level(logging.WARNING, logger='studio.runtime')
    monkeypatch.setattr(api_app, '_slicer_config', lambda _: {})
    monkeypatch.setattr(api_app, '_module', lambda _: None)  # No optional printer/provider integrations.

    def make(*, start_workers=False, managed_logs=True, **settings):
        return api_app.create_app(Settings(tmp_path / 'state', web=tmp_path / 'web', **settings),
                                  secret_store=MemorySecrets(), start_workers=start_workers, managed_logs=managed_logs)

    return make


def _correlation(sequence):
    return f'r.{sequence:032x}'


def _line(when, sequence):
    record = logging.LogRecord('studio.api', logging.ERROR, __file__, 1, 'request_failed correlation=%s category=%s',
                               (_correlation(sequence), 'synthetic fixture'), None)
    record.created = when.timestamp()
    return runtime_diagnostics.RuntimeFormatter().format(record).encode('utf-8') + b'\n'


def _seed(path, data):
    path.touch(mode=0o600, exist_ok=False)
    path.write_bytes(data)


def _file_snapshot(path):
    info = path.stat()
    return info.st_dev, info.st_ino, info.st_mtime_ns, path.read_bytes()


def _seed_history(db, when):
    old = when.isoformat(timespec='milliseconds').replace('+00:00', 'Z')
    with db.tx() as conn:
        conn.execute("INSERT INTO workspaces VALUES ('fixture', 'Synthetic history', ?)", (old,))
        conn.execute("""INSERT INTO projects (id,workspace_id,title,current_revision,created_at,updated_at)
                        VALUES ('project','fixture','Saved project',1,?,?)""", (old, old))
        conn.execute("INSERT INTO revisions VALUES ('project',1,NULL,'{}','{}',?)", (old,))
        conn.execute("""INSERT INTO jobs (id,workspace_id,kind,state,payload,correlation_id,created_at,updated_at)
                        VALUES ('job','fixture','export','cancelled','{}','fixture',?,?)""", (old, old))
        event = db.event(conn, 'fixture', 'job', 'job', 'job.cancelled', 'fixture', {})
        conn.execute('UPDATE events SET occurred_at=? WHERE id=?', (old, event))


def _history(db):
    with db.read() as conn:
        return {table: [tuple(row) for row in conn.execute(f'SELECT * FROM {table}')]
                for table in ('projects', 'revisions', 'jobs', 'events', 'event_watermarks')}


def test_startup_expires_only_older_records_in_each_managed_slot(make_app, monkeypatch):
    # Workerless startup must sweep; don't pass the runtime retention kwarg (default 30 days).
    app = make_app(event_retention_days=60)
    db = app.state.db
    log_dir = db.root / 'logs'
    # Align the synthetic ages with replay retention's separate wall clock for this test.
    now = datetime.now(timezone.utc).replace(microsecond=0)
    samples = []

    def utc_now():
        samples.append(now)
        return now

    monkeypatch.setattr(runtime_diagnostics, '_utc_now', utc_now, raising=False)
    cutoff = now - 30 * DAY
    expected = {}
    for i, name in enumerate(SLOTS):
        newest, expired, equal, newer = (_line(when, 4 * i + j) for j, when in enumerate(
            (now, now - 31 * DAY, cutoff, cutoff + SECOND)))
        # Don't let a file-level decision, prefix trim or sort pass as per-record expiry.
        _seed(log_dir / name, newest + expired + equal + newer)
        expected[name] = newest + equal + newer

    untouched = {}
    paths = [log_dir / name for name in ('service.log', 'service-errors.log', 'runtime.jsonl.3', 'runtime.jsonl.old')]
    for path in [*paths, db.root / SLOTS[0]]:
        _seed(path, _line(now - 31 * DAY, 80))  # Valid, expired JSONL, but not an owned slot.
        untouched[path] = _file_snapshot(path)
    _seed_history(db, now - 31 * DAY)  # Old for diagnostics, still within the 60-day replay window.
    history = _history(db)

    with TestClient(app):  # No request or diagnostic emission triggers the sweep.
        for name, kept in expected.items():
            assert (log_dir / name).read_bytes() == kept, name
        assert _history(db) == history
    assert samples == [now]
    for path, before in untouched.items():
        assert _file_snapshot(path) == before, path.name
    assert {path.name for path in log_dir.iterdir()} == set(SLOTS) | {path.name for path in paths}


def test_stop_and_restart_expires_records_only_with_state_ownership(make_app, monkeypatch):
    app = make_app(start_workers=True, runtime_log_retention_days=2)
    root = app.state.db.root
    path = root / 'logs' / SLOTS[0]
    now = NOW
    monkeypatch.setattr(runtime_diagnostics, '_utc_now', lambda: now, raising=False)
    equal = _line(NOW - 2 * DAY, 0)
    still_equal_after_midnight = _line(NOW - 2 * DAY + SECOND, 1)
    newest = _line(NOW, 2)
    initial = equal + still_equal_after_midnight + newest
    _seed(path, initial)

    with TestClient(app):
        assert path.read_bytes() == initial
        with pytest.raises(ApiError) as busy, local_state(root):
            pytest.fail('another owner acquired the running service gate')
        assert busy.value.code == 'STATE_BUSY'

    now += SECOND  # The record ages past the cutoff while the service is stopped.
    restarted = make_app(start_workers=True, runtime_log_retention_days=2)
    with local_state(root):
        with pytest.raises(ApiError) as busy, TestClient(restarted):
            pytest.fail('restart acquired a busy state gate')
        assert busy.value.code == 'STATE_BUSY'
        assert path.read_bytes() == initial

    with TestClient(restarted):
        assert path.read_bytes() == still_equal_after_midnight + newest
    with local_state(root):
        assert path.read_bytes() == still_equal_after_midnight + newest


def test_unmanaged_startup_does_not_expire_existing_runtime_log(make_app, monkeypatch):
    app = make_app(managed_logs=False)
    path = app.state.db.root / 'logs' / SLOTS[0]
    monkeypatch.setattr(runtime_diagnostics, '_utc_now', lambda: NOW, raising=False)
    _seed(path, _line(NOW - 31 * DAY, 0))
    before = _file_snapshot(path)

    with TestClient(app):
        assert _file_snapshot(path) == before


def _assert_no_fallback(marker, capsys, caplog):
    captured = capsys.readouterr()
    assert marker not in captured.out + captured.err + caplog.text


@pytest.mark.parametrize('defect', ['malformed', 'oversized'])
def test_startup_skips_a_bad_slot_without_spilling_its_contents(make_app, monkeypatch, capsys, caplog, defect):
    app = make_app()
    log_dir = app.state.db.root / 'logs'
    monkeypatch.setattr(runtime_diagnostics, '_utc_now', lambda: NOW, raising=False)
    marker = _correlation(80)
    expired = _line(NOW - 31 * DAY, 80)
    if defect == 'malformed':
        payload = expired + b'{bad record ' + marker.encode('ascii') + b'\n'
    else:
        # Valid JSONL, but larger than the bounded per-slot budget.
        payload = expired * (runtime_diagnostics.MAX_BYTES // len(expired) + 1)
    active, bad, good = (log_dir / name for name in SLOTS)
    _seed(active, _line(NOW, 0))
    _seed(bad, payload)
    before = _file_snapshot(bad)
    kept = _line(NOW, 2)
    _seed(good, _line(NOW - 31 * DAY, 1) + kept)

    with TestClient(app):
        assert good.read_bytes() == kept
        assert _file_snapshot(bad) == before
    assert {path.name for path in log_dir.iterdir()} == set(SLOTS)
    assert marker.encode('ascii') not in active.read_bytes() + good.read_bytes()
    _assert_no_fallback(marker, capsys, caplog)


def _idle_clock(monkeypatch):
    monkeypatch.setattr(event_retention, 'INTERVAL_SECONDS', 0.02)
    monkeypatch.setattr(api_app, 'prune_events', lambda *_: None)
    changed = Condition()
    now = NOW
    samples = 0

    def utc_now():
        nonlocal samples
        with changed:
            samples += 1
            changed.notify_all()
            return now

    def advance(delta):
        nonlocal now, samples
        with changed:
            now += delta
            samples = 0
            # One clock read per sweep; the second tick proves the first has finished.
            assert changed.wait_for(lambda: samples >= 2, timeout=WAIT), f'no completed idle sweep at {now}'

    monkeypatch.setattr(runtime_diagnostics, '_utc_now', utc_now, raising=False)
    return advance


def test_idle_worker_expires_records_on_successive_ticks_without_requests(make_app, monkeypatch):
    app = make_app(start_workers=True)
    advance = _idle_clock(monkeypatch)
    cutoff = NOW - 30 * DAY
    initial, midnight, later = {}, {}, {}
    for i, name in enumerate(SLOTS):
        path = app.state.db.root / 'logs' / name
        equal, next_equal, newest = (_line(when, 3 * i + j) for j, when in enumerate((cutoff, cutoff + SECOND, NOW)))
        initial[path], midnight[path], later[path] = equal + newest + next_equal, newest + next_equal, newest
        _seed(path, initial[path])

    with TestClient(app):
        assert {path: path.read_bytes() for path in initial} == initial
        advance(SECOND)  # UTC midnight: drop the previous boundary, keep the new one.
        assert {path: path.read_bytes() for path in midnight} == midnight
        advance(SECOND)
        assert {path: path.read_bytes() for path in later} == later


def test_idle_sweep_leaves_an_unsafe_slot_and_link_target_untouched(make_app, monkeypatch, capsys, caplog):
    app = make_app(start_workers=True)
    advance = _idle_clock(monkeypatch)
    root = app.state.db.root
    active = root / 'logs' / SLOTS[0]
    _seed(active, _line(NOW, 0))
    outside = root / 'outside-runtime-log.jsonl'
    marker = _correlation(80)
    _seed(outside, _line(NOW - 30 * DAY, 80))
    alias = root / 'logs' / SLOTS[1]

    with TestClient(app):
        # Attach first; an already-unsafe series may instead be rejected at startup.
        alias.hardlink_to(outside)
        before = _file_snapshot(outside)
        advance(SECOND)
        assert alias.samefile(outside) and alias.stat().st_nlink == 2
        assert _file_snapshot(alias) == _file_snapshot(outside) == before
    assert {path.name for path in active.parent.iterdir()} == {active.name, alias.name}
    assert marker.encode('ascii') not in active.read_bytes()
    _assert_no_fallback(marker, capsys, caplog)


@pytest.fixture
def settings_env(tmp_path, monkeypatch):
    monkeypatch.setenv('STUDIO_STATE', str(tmp_path / 'state'))
    monkeypatch.setenv('STUDIO_MODE', 'development')
    monkeypatch.setenv('STUDIO_ORIGIN', 'http://127.0.0.1:8000')
    monkeypatch.setenv('STUDIO_EVENT_RETENTION_DAYS', '17')
    monkeypatch.delenv('STUDIO_RUNTIME_LOG_RETENTION_DAYS', raising=False)


@pytest.mark.parametrize(('value', 'days'), [(None, 30), ('1', 1), ('365', 365)], ids=['default', 'min', 'max'])
def test_runtime_log_retention_env_is_independent_of_event_retention(settings_env, monkeypatch, value, days):
    if value is not None:
        monkeypatch.setenv('STUDIO_RUNTIME_LOG_RETENTION_DAYS', value)
    settings = Settings.from_env()
    assert type(settings.runtime_log_retention_days) is int
    assert settings.runtime_log_retention_days == days
    assert settings.event_retention_days == 17


@pytest.mark.parametrize('value', ['0', '366', 'not-a-number'])
def test_runtime_log_retention_env_rejects_bad_values(settings_env, monkeypatch, value):
    monkeypatch.setenv('STUDIO_RUNTIME_LOG_RETENTION_DAYS', value)
    with pytest.raises(ValueError) as invalid:
        Settings.from_env()
    assert str(invalid.value) == 'Runtime log retention must be between 1 and 365 days.'


@pytest.mark.parametrize('days', [True, 30.0, '30'])
def test_runtime_log_retention_setting_requires_an_int(tmp_path, days):
    with pytest.raises(ValueError):
        Settings(tmp_path / 'state', runtime_log_retention_days=days)
