import { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import type { components } from './generated';

export type Schemas = components['schemas'];
export type Job = Schemas['Job'];
export type Project = Schemas['Project'];
export type Scene = Schemas['Scene'];
export type SceneObject = Schemas['SceneObject'];
export type EditCommand = Schemas['EditCommand'];
export type Session = Schemas['Session'];
export type ErrorEnvelope = Schemas['ErrorEnvelope'];
export const prefix = '/api/v1';
export const historyJobs = '/jobs?view=history';
export const id = () => crypto.randomUUID();
export const assetUrl = (asset: string) => `${prefix}/assets/${encodeURIComponent(asset)}`;

export class StudioError extends Error {
  constructor(public readonly info: ErrorEnvelope, public readonly status: number) { super(info.message); }
}

export async function api<T>(path: string, options: { method?: string; body?: unknown; headers?: Record<string, string>; signal?: AbortSignal } = {}): Promise<T> {
  const headers = { ...options.headers };
  const body = options.body instanceof FormData ? options.body : options.body === undefined ? undefined : JSON.stringify(options.body);
  if (typeof body === 'string') headers['Content-Type'] = 'application/json';
  const res = await fetch(`${prefix}${path}`, { method: options.method || 'GET', headers, body, credentials: 'same-origin', signal: options.signal });
  if (!res.ok) {
    const info: ErrorEnvelope = await res.json().catch(() => ({ code: 'NETWORK_ERROR', message: 'Studio could not return this result. Check the local service.' }));
    if (res.status === 401 && path !== '/auth/login') window.dispatchEvent(new Event('studio-session-expired'));
    throw new StudioError(info, res.status);
  }
  return (res.status === 204 ? undefined : await res.json()) as T;
}

export const post = <T>(path: string, body?: unknown, headers?: Record<string, string>) => api<T>(path, { method: 'POST', body, headers });
export function useGet<T>(path: string | undefined, interval?: number, refetchOnMount: true | 'always' = true) {
  return useQuery({ queryKey: [path], queryFn: ({ signal }) => api<T>(path!, { signal }), enabled: !!path,
    refetchInterval: interval, refetchOnMount, staleTime: 500 });
}
export function useJob(initial: Job | null) {
  const result = useQuery({ queryKey: [`/jobs/${initial?.id}`], enabled: !!initial,
    queryFn: ({ signal }) => api<Job>(`/jobs/${initial!.id}`, { signal }),
    refetchInterval: ({ state }) => ['queued', 'running'].includes(state.data?.state || initial?.state || '') ? 500 : false });
  return result.data || initial;
}

export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  async function run<T>(fn: () => Promise<T>): Promise<T | undefined> {
    setError(null); setBusy(true);
    try { return await fn(); } catch (err) { setError(err); return undefined; } finally { setBusy(false); }
  }
  return { busy, error, run, clear: () => setError(null) };
}

export function useEvents(enabled: boolean) {
  const cache = useQueryClient();
  useEffect(() => {
    if (!enabled) return;
    let stream: EventSource | undefined;
    let seen = 0;
    const libraryPages = { predicate: ({ queryKey }: { queryKey: readonly unknown[] }) =>
      typeof queryKey[0] === 'string' && /^\/projects\/library(?:\?|$)/.test(queryKey[0]) };
    // Invalidation alone may reuse a first fetch with no cached page. Cancel
    // that read before refetching, so a pre-event response can't clear the refresh.
    async function refreshLibrary(all = false) {
      await cache.cancelQueries(libraryPages);
      if (stream) await cache.invalidateQueries(all ? {} : libraryPages);
    }
    function resync(source: EventSource) {
      if (stream !== source) return;
      source.close();
      seen = 0;
      void refreshLibrary(true);
      connect();
    }
    function connect() {
      const source = new EventSource(`${prefix}/events${seen ? `?cursor=${seen}` : ''}`);
      stream = source;
      source.onmessage = (event) => {
        if (stream !== source) return;
        const { entityType, entityId, type } = JSON.parse(event.data);
        const number = Number(event.lastEventId);
        if (number <= seen) return;
        seen = number;
        if (entityType === 'project') {
          void cache.invalidateQueries({ queryKey: [`/projects/${entityId}`] });
          void cache.invalidateQueries({ queryKey: [`/projects/${entityId}/history`] });
          void cache.invalidateQueries({ queryKey: ['saved-edit', entityId] });
          void cache.invalidateQueries({ predicate: ({ queryKey }) => typeof queryKey[0] === 'string' && /^\/projects(?:\?|$)/.test(queryKey[0]) });
          void refreshLibrary();
        } else if (entityType === 'source_bookmark') {
          void cache.invalidateQueries({ predicate: ({ queryKey }) => typeof queryKey[0] === 'string' && /^\/bookmarks(?:\?|$)/.test(queryKey[0]) });
        } else if (entityType === 'job' && type !== 'job.running') {
          void cache.invalidateQueries({ queryKey: ['/jobs'] });
          void cache.invalidateQueries({ queryKey: [historyJobs] });
          void cache.invalidateQueries({ queryKey: [`/jobs/${entityId}`] });
        }
      };
      source.addEventListener('resync_required', () => resync(source));
      source.onerror = () => {
        if (source.readyState === EventSource.CLOSED && seen) resync(source);
      };
    }
    connect();
    return () => { stream?.close(); stream = undefined; };
  }, [enabled, cache]);
}

export const date = (time?: string | null) => time ? new Intl.DateTimeFormat('en-SG', { timeZone: 'Asia/Singapore', dateStyle: 'medium', timeStyle: 'short' }).format(new Date(time)) : '—';
export const size = (bytes: number) => `${(bytes / 1024 ** 2).toLocaleString('en-SG', { maximumFractionDigits: 1 })} MiB`;
export const mm = (n?: number) => typeof n === 'number' ? n.toLocaleString('en-SG', { maximumFractionDigits: 2 }) : '—';
