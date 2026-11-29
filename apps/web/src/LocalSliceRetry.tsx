import { useEffect, useRef } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, historyJobs, post, useAction } from './api';
import type { Job } from './api';
import { ErrorNotice } from './components';

const jobId = (value: unknown): value is string => typeof value === 'string' && /^[a-f0-9]{32}$/.test(value);

type RetryPhase = 'ready' | 'working' | 'check';

export function canRetryLocalSlice(job: Job): boolean {
  return job.kind === 'slice' && job.state === 'failed' && jobId(job.id) && !job.cancelRequested
    && job.result == null && job.error?.code === 'INSUFFICIENT_DISK' && job.error.retryable === true;
}

export function LocalSliceRetry({ job }: { job: Job }) {
  const cache = useQueryClient();
  const action = useAction();
  const mounted = useRef(false);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const key = ['local-slice-retry-phase', job.id];
  // Guard only, retained through in-app navigation and cleared with the workspace cache.
  // Never let local state shadow the server's durable receipt.
  const phase = useQuery<RetryPhase>({ queryKey: key, queryFn: () => 'ready', enabled: false }).data;
  const path = `/jobs/${job.id}`;
  const linked = (id: unknown): id is string => jobId(id) && id !== job.id;

  async function readReceipt() {
    const saved = await api<Job>(path);
    if (saved.id !== job.id || !canRetryLocalSlice(saved) || (saved.sliceRetryId != null && !linked(saved.sliceRetryId))) {
      throw new Error('This saved failure no longer matches. Refresh History.');
    }
    if (!linked(saved.sliceRetryId)) return false;
    cache.setQueryData<Job[]>([historyJobs], rows => rows?.map(row => row.id === saved.id
      ? { ...row, sliceRetryId: saved.sliceRetryId, error: saved.error } : row));
    void cache.invalidateQueries({ queryKey: [historyJobs] });
    return true;
  }

  async function act() {
    const current = cache.getQueryData<RetryPhase>(key);
    if (current === 'working') return;
    cache.setQueryData<RetryPhase>(key, 'working');
    let next: RetryPhase = current === 'check' ? 'check' : 'ready';
    try {
      await action.run(async () => {
        // Even after a reload, consult the original receipt before sending anything.
        if (await readReceipt() || current === 'check' || !mounted.current) {
          next = 'ready';
          return;
        }
        next = 'check';
        let failure: unknown;
        try { await post<Job>(`${path}/retry-slice`); } catch (err) { failure = err; }
        // Every response, even a proxy 4xx, can be followed by an exact read, never a re-POST.
        if (await readReceipt()) next = 'ready';
        else throw failure || new Error('No retry receipt could be confirmed. Check it before trying again.');
      });
    } finally {
      cache.setQueryData<RetryPhase>(key, value => value === 'working' ? next : value);
    }
  }

  return <div className="stack">
    {linked(job.sliceRetryId) ? <p role="status" className="muted small">Local retry recorded. See its separate job in History.</p> : <>
      <p className="muted small">After freeing space, retry the same saved slice if its project and profile are still current. This won’t start a print.</p>
      <ErrorNotice error={action.error}/>
      <div><button className="quiet" disabled={phase === 'working'} onClick={() => void act()}>
        {phase === 'working' ? 'Checking retry receipt…' : phase === 'check' ? 'Check retry receipt' : 'Retry local slice'}
      </button></div>
    </>}
  </div>;
}
