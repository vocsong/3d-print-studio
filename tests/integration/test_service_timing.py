"""Owner-only service timing reports timer gaps, not sleep or printer activity."""

import asyncio
import json
import zipfile
from contextlib import contextmanager
from io import BytesIO
from unittest.mock import Mock

import pytest
from httpx import ASGITransport, AsyncClient

from services.api import service_timing
from services.api.adapters.ai.generation import GenerationWorker
from services.api.adapters.sources import egress
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.domain.printer import PrinterService
from services.api.settings import Settings

API = '/api/v1'
DIAGNOSTICS = API + '/diagnostics'
ORIGIN = 'http://localhost:8461'
AUTH = {'username': 'synthetic-timing-owner', 'password': 'synthetic timing password only'}
NS = 1_000_000_000
SAMPLING = {'state': 'sampling', 'lastGap': None}
NO_GAP = {'state': 'no_gap_observed', 'lastGap': None}


def _gap(seconds, observed_at, clock):
    return {'state': 'gap_observed', 'lastGap': {'seconds': seconds, 'observedAt': observed_at, 'clock': clock}}


class _ManualTicks:
    def __init__(self, monkeypatch):
        self.now = (1_000 * NS, 1_735_689_600 * NS + 123_678_901)  # 2025-01-01 00:00:00.123678901 UTC
        self.sample = Mock(side_effect=lambda: self.now)
        self._scheduled = []
        monkeypatch.setattr(service_timing, '_sample', self.sample)
        loop = asyncio.get_running_loop()
        call_later = loop.call_later

        def schedule(delay, callback, *args, context=None):
            if getattr(callback, '__func__', None) is not service_timing.ServiceTiming._tick:
                return call_later(delay, callback, *args, context=context)
            assert delay == 5 and not args
            # Keep real cancellation behavior, but don't let these handles run on real time.
            handle = asyncio.TimerHandle(loop.time() + delay, callback, args, loop, context=context)
            self._scheduled.append((handle, callback))
            return handle

        monkeypatch.setattr(loop, 'call_later', schedule)

    @property
    def pending(self):
        return [(handle, callback) for handle, callback in self._scheduled if not handle.cancelled()]

    def advance(self, monotonic_delta, wall_delta):
        monotonic, wall = self.now
        self.now = monotonic + monotonic_delta, wall + wall_delta

    def tick(self, monotonic_delta, wall_delta):
        ((handle, callback),) = self.pending
        self._scheduled.remove((handle, callback))
        self.advance(monotonic_delta, wall_delta)
        before = self.sample.call_count
        callback()
        assert self.sample.call_count == before + 1
        ((next_handle, next_callback),) = self.pending
        assert next_handle is not handle and next_callback == callback


@pytest.mark.parametrize('steps', [
    pytest.param([
        (5 * NS, 5 * NS, NO_GAP),
        (30 * NS - 1, 30 * NS - 1, NO_GAP),  # Below threshold even though >30 s since startup.
        (45 * NS + 875_000_000, 45 * NS + 875_000_000, _gap(45, '2025-01-01T00:01:20.998Z', 'monotonic')),
        (5 * NS, 5 * NS, _gap(45, '2025-01-01T00:01:20.998Z', 'monotonic')),
        (30 * NS, 30 * NS, _gap(30, '2025-01-01T00:01:55.998Z', 'monotonic')),  # Latest, not largest.
    ], id='normal-threshold-and-latest'),
    pytest.param([
        (5 * NS, -90 * NS, NO_GAP),  # A backward adjustment isn't a gap.
        (5 * NS, 5 * NS, NO_GAP),
        (5 * NS, 35 * NS, _gap(35, '2024-12-31T23:59:10.123Z', 'wall')),  # Still earlier than startup UTC.
        (45 * NS, -60 * NS, _gap(45, '2024-12-31T23:58:10.123Z', 'monotonic')),
        (38 * NS, 100 * NS, _gap(38, '2024-12-31T23:59:50.123Z', 'monotonic')),  # Prefer monotonic, not max.
    ], id='wall-adjustment-and-monotonic-precedence'),
    pytest.param([
        (-NS, 90 * NS, SAMPLING),
        (5 * NS, 5 * NS, NO_GAP),  # Rebase after the invalid monotonic step; don't count the wall jump later.
    ], id='negative-monotonic-is-ignored-and-rebased'),
    pytest.param([
        (40 * NS, 10**24, _gap(40, None, 'monotonic')),
        (5 * NS, 5 * NS - 10**24, _gap(40, None, 'monotonic')),
        (5 * NS, 30 * NS, _gap(30, '2025-01-01T00:00:35.123Z', 'wall')),
    ], id='unrepresentable-wall-timestamp'),
])
def test_service_timing_observes_one_interval_at_a_time(monkeypatch, steps):
    assert (service_timing.TICK_SECONDS, service_timing.GAP_SECONDS) == (5, 30)

    async def run():
        ticks = _ManualTicks(monkeypatch)
        monitor = service_timing.ServiceTiming()
        monitor.start()
        try:
            ticks.sample.assert_called_once_with()
            assert monitor.snapshot() == SAMPLING
            for monotonic_delta, wall_delta, expected in steps:
                ticks.tick(monotonic_delta, wall_delta)
                view = monitor.snapshot()
                assert view == expected
                if view['lastGap'] is not None:
                    assert type(view['lastGap']['seconds']) is int
            ((pending, _),) = ticks.pending
        finally:
            monitor.close()
        assert pending.cancelled()
        assert not ticks.pending

    asyncio.run(run())


@contextmanager
def _forbid_calls(monkeypatch, targets):
    with monkeypatch.context() as scoped:
        guards = []
        for target, method in targets:
            guard = Mock(name=method, side_effect=AssertionError(f'Service timing must not call {method}'))
            scoped.setattr(target, method, guard)
            guards.append(guard)
        yield
        for guard in guards:
            guard.assert_not_called()  # Also detect a swallowed exception.


@pytest.fixture
def offline_app(tmp_path, monkeypatch):
    settings = Settings(tmp_path / 'synthetic-service-timing-state', origin=ORIGIN)
    targets = [(PrinterService, name) for name in ('start', 'observe_once', 'dispatch_once', '_adapter')]
    targets += [(GenerationWorker, 'start'), (egress.PublicTransport, '_request'), (egress, '_resolve')]
    targets += [(MemorySecrets, name) for name in ('get', 'put', 'delete')]

    def new_app():
        return create_app(settings, secret_store=MemorySecrets(), start_workers=False)

    with _forbid_calls(monkeypatch, targets):
        yield new_app


def _client(app, **kwargs):
    return AsyncClient(transport=ASGITransport(app=app), base_url=ORIGIN, headers={'Origin': ORIGIN}, **kwargs)


async def _setup(client):
    response = await client.post(API + '/auth/setup', json=AUTH)
    assert response.status_code == 201, response.text


async def _diagnostics(client, expected):
    response = await client.get(DIAGNOSTICS)
    assert response.status_code == 200, response.text
    assert response.headers['Cache-Control'] == 'no-store'
    report = response.json()
    assert report['serviceTiming'] == expected
    assert report['worker']['running'] is False
    return report


def test_owner_service_timing_is_read_only_and_restarts_with_no_pending_old_timer(offline_app, monkeypatch):
    async def run():
        app = offline_app()
        ticks = _ManualTicks(monkeypatch)
        restore_hold = app.state.db.root / 'restore-hold'
        restore_hold.write_text('synthetic restore marker', encoding='utf-8')
        async with app.router.lifespan_context(app), _client(app) as owner:
            await _setup(owner)
            ((_, callback),) = ticks.pending
            assert callback.__self__ is app.state.service_timing
            with _forbid_calls(monkeypatch, [(app.state.db, 'tx')]):
                await _diagnostics(owner, SAMPLING)
                ticks.sample.assert_called_once_with()
                ticks.tick(5 * NS, 5 * NS)
                await _diagnostics(owner, NO_GAP)
                ticks.tick(5 * NS, 35 * NS + 500_000_000)
                observed = _gap(35, '2025-01-01T00:00:40.623Z', 'wall')
                report = await _diagnostics(owner, observed)
                assert report['restoredInstallation'] is True
                assert restore_hold.read_text(encoding='utf-8') == 'synthetic restore marker'

                async with _client(app) as anonymous:
                    denied = await anonymous.get(DIAGNOSTICS)
                assert denied.status_code == 401, denied.text
                assert denied.json()['code'] == 'SIGNIN_REQUIRED'
                assert 'serviceTiming' not in denied.json()
                assert observed['lastGap']['observedAt'] not in denied.text
                assert ticks.sample.call_count == 3  # Startup and two callbacks, never a request.
            ((pending, _),) = ticks.pending
            cookies = owner.cookies
        assert pending.cancelled()
        assert not ticks.pending

        # A fresh app opens the same state root; downtime must not contaminate the next interval.
        ticks.advance(3_600 * NS, 3_600 * NS)
        restarted = offline_app()
        async with restarted.router.lifespan_context(restarted), _client(restarted, cookies=cookies) as owner:
            ((_, callback),) = ticks.pending
            assert callback.__self__ is restarted.state.service_timing
            await _diagnostics(owner, SAMPLING)
            ticks.tick(5 * NS, 5 * NS)
            await _diagnostics(owner, NO_GAP)
            ((pending, _),) = ticks.pending
        assert pending.cancelled()
        assert not ticks.pending

    asyncio.run(run())


def test_support_bundle_omits_an_observed_service_timer_gap(offline_app, monkeypatch):
    async def run():
        app = offline_app()
        ticks = _ManualTicks(monkeypatch)
        async with app.router.lifespan_context(app), _client(app) as client:
            await _setup(client)
            ticks.tick(36 * NS, 36 * NS)
            observed_at = '2025-01-01T00:00:36.123Z'
            local = await _diagnostics(client, _gap(36, observed_at, 'monotonic'))

            accepted = await client.post(DIAGNOSTICS + '/bundle')
            assert accepted.status_code == 202, accepted.text
            jobs = app.state.studio.jobs
            row = jobs._claim()
            assert row['id'] == accepted.json()['id'] and row['kind'] == 'support'
            jobs._execute(row)  # Run the real job without starting a worker.
            response = await client.get(f'{API}/jobs/{row["id"]}')
            assert response.status_code == 200, response.text
            completed = response.json()
            assert completed['state'] == 'completed', completed
            download = await client.get(f'{API}/assets/{completed["result"]["assetId"]}')
            assert download.status_code == 200, download.text
            assert download.headers['Content-Type'] == 'application/zip'

        with zipfile.ZipFile(BytesIO(download.content)) as archive:
            assert sorted(archive.namelist()) == ['diagnostics.json', 'manifest.json']
            diagnostics = archive.read('diagnostics.json')
            assert set(json.loads(diagnostics)) == set(local) - {'serviceTiming', 'printers', 'providers'}
            for member in archive.namelist():
                raw = archive.read(member)
                for private in (b'serviceTiming', b'lastGap', b'gap_observed', observed_at.encode()):
                    assert private not in raw

    asyncio.run(run())
