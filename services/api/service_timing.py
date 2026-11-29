"""Local timer observations, not an OS sleep detector or a reconciliation trigger."""

import asyncio
from datetime import UTC, datetime
from time import monotonic_ns, time_ns
from typing import Literal, NamedTuple

TICK_SECONDS = 5
GAP_SECONDS = 30
_NANOSECONDS = 1_000_000_000


class _Gap(NamedTuple):
    seconds: int
    observed_at: str | None
    clock: Literal['monotonic', 'wall']


def _sample() -> tuple[int, int]:
    return monotonic_ns(), time_ns()


def _observed_at(wall: int) -> str | None:
    seconds, nanos = divmod(wall, _NANOSECONDS)
    try:
        instant = datetime.fromtimestamp(seconds, tz=UTC).replace(microsecond=nanos // 1_000)
        return instant.isoformat(timespec='milliseconds').replace('+00:00', 'Z')
    except (ValueError, OSError, OverflowError):
        return None


class ServiceTiming:
    """Exactly one callback on the ASGI loop, with a thread-safe immutable readout.

    A monotonic gap can reflect scheduling delays and platform-specific suspend
    behavior. A wall-only gap can also be a clock step. Neither is printer evidence.
    """

    def __init__(self):
        self._loop: asyncio.AbstractEventLoop | None = None
        self._timer: asyncio.TimerHandle | None = None
        self._previous: tuple[int, int] | None = None
        self._view: tuple[str, _Gap | None] = ('sampling', None)

    def start(self):
        self.close()
        self._loop = asyncio.get_running_loop()
        self._previous = _sample()
        self._schedule()

    def close(self):
        if self._timer is not None:
            self._timer.cancel()
        self._timer = self._loop = self._previous = None
        self._view = ('sampling', None)

    def _schedule(self):
        if self._loop is not None:
            self._timer = self._loop.call_later(TICK_SECONDS, self._tick)

    def _tick(self):
        if self._previous is None:
            return
        elapsed, wall = _sample()
        previous_elapsed, previous_wall = self._previous
        self._previous = elapsed, wall  # Rebase after clock steps; don't accumulate short intervals.
        timer_seconds = (elapsed - previous_elapsed) // _NANOSECONDS
        wall_seconds = (wall - previous_wall) // _NANOSECONDS
        if timer_seconds >= GAP_SECONDS:
            self._view = ('gap_observed', _Gap(timer_seconds, _observed_at(wall), 'monotonic'))
        elif 0 <= timer_seconds and wall_seconds >= GAP_SECONDS:
            self._view = ('gap_observed', _Gap(wall_seconds, _observed_at(wall), 'wall'))
        elif timer_seconds >= 0 and self._view[0] == 'sampling':
            self._view = ('no_gap_observed', None)
        self._schedule()

    def snapshot(self) -> dict:
        state, last = self._view
        return {'state': state, 'lastGap': None if last is None else {
            'seconds': last.seconds, 'observedAt': last.observed_at, 'clock': last.clock,
        }}
