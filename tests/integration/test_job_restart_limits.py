"""§17.1: local jobs share a three-attempt cap across graceful and hard restarts."""

import json
import os
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from queue import Empty, Queue
from unittest.mock import Mock

import pytest

from services.api.core import REPO, Db, utcnow
from services.api.domain.jobs import Jobs

WORKSPACE = 'restart-fixture'
CORRELATION = 'local-restart-test'
LIMIT = 3
WAIT = 15
CRASH_EXIT = 47
PARTIAL = b'incomplete local computation'


@pytest.fixture
def jobs(tmp_path):
    db = Db(tmp_path / 'state')
    with db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (WORKSPACE, 'Local restart fixture', utcnow()))
    return Jobs(db, None, Mock(return_value={'published': True}))  # Synchronous setup and probes; never started.


def _enqueue(jobs, conn):
    return jobs.enqueue(conn, WORKSPACE, 'edit', {}, CORRELATION)['id']


@pytest.fixture
def job_id(jobs):
    with jobs.db.tx() as conn:
        return _enqueue(jobs, conn)


def _write_partial(work):
    path = work / 'partial.bin'
    path.write_bytes(PARTIAL)
    return path


@contextmanager
def _paused_worker(jobs):
    reached = Queue()

    def compute(row, work, checkpoint):
        reached.put((row['id'], _write_partial(work)))
        # close() releases this gate before joining the real worker thread.
        if not worker.shutdown.wait(2 * WAIT):
            raise TimeoutError('fixture worker did not receive shutdown')
        checkpoint(True)
        return {'artifact': 'partial.bin'}

    worker = Jobs(jobs.db, compute, jobs.finalize)
    worker.start()
    try:
        try:
            claimed, partial = reached.get(timeout=WAIT)
        except Empty:
            pytest.fail('worker did not reach the partial-output barrier', pytrace=False)
        yield worker, claimed, partial
    finally:
        worker.close()
        assert not worker.thread.is_alive(), 'fixture Jobs thread did not exit'


def _running_owner(jobs, job_id, attempt):
    row = jobs.get(WORKSPACE, job_id)
    assert (row['state'], row['attempts']) == ('running', attempt)
    assert row['result'] is None and row['error'] is None
    assert row['lease_owner'] and row['lease_until'] is not None
    return row['lease_owner']


def _assert_stopped(jobs, job_id, state, attempts):
    row = jobs.get(WORKSPACE, job_id)
    jobs.finalize.assert_not_called()
    assert row['result'] is None
    assert (row['state'], row['attempts']) == (state, attempts)
    assert row['lease_owner'] is None and row['lease_until'] is None
    assert bool(row['cancel_requested']) is (state == 'cancelled')
    if state == 'failed':
        assert row['error'] is not None
        error = json.loads(row['error'])
        assert (error['code'], error['correlationId']) == ('WORKER_INTERRUPTED', CORRELATION)
    else:
        assert row['error'] is None


@pytest.mark.parametrize(('last_attempt', 'last_state'), [
    pytest.param(LIMIT - 1, 'queued', id='below-cap'),
    pytest.param(LIMIT, 'failed', id='third-shutdown'),
    pytest.param(LIMIT, 'cancelled', id='third-explicit-cancel'),
])
def test_graceful_local_job_restart_limit(jobs, job_id, last_attempt, last_state):
    for attempt in range(1, last_attempt + 1):
        expected = 'queued' if attempt < last_attempt else last_state
        with _paused_worker(jobs) as (worker, claimed, partial):
            assert claimed == job_id
            assert _running_owner(jobs, job_id, attempt) == worker.owner
            assert partial.read_bytes() == PARTIAL
            if expected == 'cancelled':
                reply = worker.cancel(WORKSPACE, job_id)
                assert (reply['state'], reply['cancelRequested']) == ('running', True)
        assert not partial.parent.exists()
        _assert_stopped(jobs, job_id, expected, attempt)


def _assert_failed_on_restart(jobs, job_id, attempts):
    with jobs.db.tx() as conn:
        next_id = _enqueue(jobs, conn)
    # A healthy queued job is a barrier for recovery, with no timeout-based negative assertion.
    with _paused_worker(jobs) as (_, claimed, _):
        _assert_stopped(jobs, job_id, 'failed', attempts)
        assert claimed == next_id


@pytest.mark.parametrize('attempts', [LIMIT, LIMIT + 1], ids=['at-cap', 'over-cap'])
def test_recovery_rejects_legacy_queued_job(jobs, job_id, attempts):
    with jobs.db.tx() as conn:
        conn.execute("UPDATE jobs SET attempts=?,created_at='2000-01-01T00:00:00.000Z' WHERE id=?", (attempts, job_id))
    _assert_failed_on_restart(jobs, job_id, attempts)


@pytest.mark.parametrize('missing', ['lease_owner', 'lease_until'],
                         ids=['null-owner-future-deadline', 'same-owner-null-deadline'])
@pytest.mark.parametrize('attempts', [LIMIT - 1, LIMIT], ids=['below-cap', 'at-cap'])
def test_recovery_treats_an_incomplete_lease_as_abandoned(jobs, job_id, missing, attempts):
    # The non-NULL half must look live; otherwise the old OR predicate already recovers it.
    owner = None if missing == 'lease_owner' else jobs.owner
    deadline = time.time() + 3600 if missing == 'lease_owner' else None
    assert jobs.lock.acquire()
    try:
        with jobs.db.tx() as conn:
            conn.execute("UPDATE jobs SET state='running',attempts=?,lease_owner=?,lease_until=? WHERE id=?",
                         (attempts, owner, deadline, job_id))
        claimed = jobs._claim()
        if attempts == LIMIT:
            assert claimed is None
            _assert_stopped(jobs, job_id, 'failed', attempts)
        else:
            assert _running_owner(jobs, job_id, attempts + 1) == jobs.owner
            assert claimed is not None and claimed['id'] == job_id
            jobs.finalize.assert_not_called()
    finally:
        jobs.lock.close()


def test_hard_exit_recovers_same_job_until_cap(jobs, job_id):
    owners = set()
    for attempt in range(1, LIMIT + 1):
        child = subprocess.run(
            [sys.executable, '-B', str(Path(__file__).resolve()), '--fixture-hard-exit'],
            cwd=jobs.db.root, env={**os.environ, 'PYTHONPATH': str(REPO)},
            capture_output=True, text=True, timeout=2 * WAIT + 5,
        )
        assert child.returncode == CRASH_EXIT, (child.returncode, child.stdout, child.stderr)
        owner = _running_owner(jobs, job_id, attempt)
        assert owner not in owners
        owners.add(owner)
        partials = list((jobs.db.root / 'jobs').glob(f'{job_id}-*/partial.bin'))
        assert len(partials) == attempt and all(path.read_bytes() == PARTIAL for path in partials)
    _assert_failed_on_restart(jobs, job_id, LIMIT)


def _hard_exit_worker():
    def compute(_row, work, _checkpoint):
        _write_partial(work)
        os._exit(CRASH_EXIT)  # Bypass scratch cleanup and release the worker lock only via OS exit.

    worker = Jobs(Db(Path.cwd()), compute, Mock(side_effect=AssertionError('unexpected finalize')))
    worker.start()
    worker.thread.join(WAIT)
    worker.close()
    raise SystemExit('fixture worker did not reach the hard-exit point')


if __name__ == '__main__' and sys.argv[1:] == ['--fixture-hard-exit']:
    _hard_exit_worker()
