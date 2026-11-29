"""Bounded retention of detailed replay events, not durable user history."""

import logging
import threading
from datetime import datetime, timedelta, timezone

INTERVAL_SECONDS = 3600
BATCH_SIZE = 500
MAX_BATCHES = 4
log = logging.getLogger('studio.events')


def prune_events(db, days):
    cutoff = (datetime.now(timezone.utc) - timedelta(days=days)).isoformat(timespec='milliseconds').replace('+00:00', 'Z')
    for _ in range(MAX_BATCHES):
        # Keep the potentially longer scan out of the SQLite write lock.
        with db.read() as conn:
            ids = [row[0] for row in conn.execute('SELECT id FROM events WHERE occurred_at<? ORDER BY id LIMIT ?',
                                                 (cutoff, BATCH_SIZE))]
        if not ids:
            return
        with db.tx() as conn:
            marks = {}
            # Recheck the age and derive the watermark from exactly the rows deleted.
            slots = ','.join('?' for _ in ids)
            for row in conn.execute(f'DELETE FROM events WHERE id IN ({slots}) AND occurred_at<? RETURNING workspace_id,id',
                                    (*ids, cutoff)):
                workspace, deleted = row
                marks[workspace] = max(marks.get(workspace, 0), deleted)
            conn.executemany('''INSERT INTO event_watermarks VALUES (?,?) ON CONFLICT(workspace_id)
                                DO UPDATE SET deleted_through=MAX(deleted_through,excluded.deleted_through)''', marks.items())
        if len(ids) < BATCH_SIZE:
            return


class EventRetention:
    """A light, best-effort sweep after startup; never on a request thread."""

    def __init__(self, sweep):
        self.sweep = sweep
        self.shutdown = threading.Event()
        self.thread = None

    def start(self):
        self.thread = threading.Thread(target=self._loop, name='studio-event-retention', daemon=True)
        self.thread.start()

    def _loop(self):
        while not self.shutdown.wait(INTERVAL_SECONDS):
            try:
                self.sweep()
            except Exception as exc:
                # SQLite/path details aren't safe for persistent logs.
                log.warning('event_retention_failed category=%s', type(exc).__name__)

    def close(self):
        self.shutdown.set()
        if self.thread is not None and self.thread.ident is not None:
            # The parent checks liveness before releasing the state gate.
            self.thread.join(timeout=3)
