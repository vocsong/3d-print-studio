import { AlertCircle, Box, ChevronRight, LoaderCircle, UploadCloud } from 'lucide-react';
import { useEffect, useId, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { assetUrl, date, post, StudioError, useAction, useGet, useJob } from './api';
import type { Job } from './api';

export function Brand({ expanded = true }: { expanded?: boolean }) {
  return <div className="brand"><div className="brand-mark"><Box size={23} strokeWidth={2.2} /></div>{expanded && <div className="brand-name">Vocs 3D Studio<small>PERSONAL FABRICATION</small></div>}</div>;
}
export function ErrorNextStep({ action }: { action?: string | null }) {
  const next = typeof action === 'string' && action.length <= 240 && action.trim() ? action
    : 'Review the current state and any saved receipt before taking another action. If the outcome is unclear, do not retry.';
  return <small>Next step: {next}</small>;
}
export function ErrorNotice({ error }: { error: unknown }) {
  if (!error) return null;
  return <div className="notice error" role="alert"><AlertCircle size={18} /><div>{error instanceof Error ? error.message : 'Studio could not complete this action.'}
    {error instanceof StudioError && <>
      <small>{error.info.code}{error.info.correlationId && ` · ${error.info.correlationId.slice(0, 8)}`}</small>
      <ErrorNextStep action={error.info.nextAction}/>
    </>}</div></div>;
}
export function Loading({ text = 'Loading Studio…' }: { text?: string }) {
  return <div className="loading" role="status"><LoaderCircle className="spin" size={19} />{text}</div>;
}
export function Header({ eyebrow, title, description, actions }: { eyebrow: string; title: string; description?: string; actions?: ReactNode }) {
  return <header className="page-header"><div><div className="eyebrow">{eyebrow}</div><h1>{title}</h1>{description && <p>{description}</p>}</div>{actions && <div className="page-actions">{actions}</div>}</header>;
}
export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return <div className="empty"><div className="empty-mark"><Box size={22} strokeWidth={1.6} /></div><strong>{title}</strong>{children && <div className="muted">{children}</div>}</div>;
}
export function Chip({ children, tone = '' }: { children: ReactNode; tone?: string }) { return <span className={`chip ${tone}`}>{children}</span>; }

const runnable = (job: Job) => ['queued', 'running'].includes(job.state);

function formatElapsed(milliseconds: number) {
  if (!Number.isFinite(milliseconds)) return 'Unavailable';
  const seconds = Math.floor(Math.max(0, milliseconds) / 1000);
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  return `${hours ? `${hours}h ` : ''}${minutes ? `${minutes % 60}m ` : ''}${seconds % 60}s`;
}

function ActiveElapsed({ start }: { start: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return <>{formatElapsed(now - start)}</>;
}

export function ElapsedTime({ startedAt, updatedAt, active }: { startedAt?: string; updatedAt?: string; active: boolean }) {
  const start = typeof startedAt === 'string' ? Date.parse(startedAt) : NaN;
  if (!Number.isFinite(start)) return <>Unavailable</>;
  if (active) return <ActiveElapsed key={start} start={start}/>;
  const end = typeof updatedAt === 'string' ? Date.parse(updatedAt) : NaN;
  return <>{formatElapsed(end - start)}</>;
}

export function JobState({ job, download = true }: { job: Job; download?: boolean }) {
  const action = useAction();
  const cancelDescription = useId();
  const active = runnable(job);
  const hasQueuedAt = Number.isFinite(Date.parse(job.createdAt));
  return <div className="job-state">
    <div className="spread">
      <div>
        <div role="status" aria-atomic="true"><Chip tone={job.state === 'failed' ? 'error' : job.state === 'completed' ? 'accent' : ''}>{active && job.cancelRequested ? 'Cancelling' : job.state}</Chip> <strong>{job.kind === 'edit' ? 'Edit preview' : job.kind === 'printability' ? 'Mesh detail review' : job.kind}</strong></div>
        <small>{hasQueuedAt ? date(job.createdAt) : '—'}</small>
        <small>Elapsed since queued: <ElapsedTime key={job.id} startedAt={job.createdAt} updatedAt={job.updatedAt} active={active}/></small>
      </div>
      {active && <button type="button" className="quiet" aria-describedby={cancelDescription} disabled={action.busy || job.cancelRequested} onClick={() => void action.run(() => post(`/jobs/${job.id}/cancel`))}>Cancel</button>}
    </div>
    {active && <p className="muted small" id={cancelDescription}>Cancel asks Studio to stop this local job. It won’t stop printer or remote activity. If the job has already finished, its outcome won’t change.</p>}
    {job.error && <div className="notice error"><div>{job.error.message} <small>{job.error.code}</small>
      <ErrorNextStep action={job.error.nextAction}/></div></div>}
    {job.state === 'completed' && download && typeof job.result?.assetId === 'string' && <a className="button secondary" href={assetUrl(job.result.assetId)} download>Download {String(job.result.filename || 'result')}</a>}
    <ErrorNotice error={action.error} />
  </div>;
}

type ImportBookmark = { id: string; provider: string; title: string | null; canonicalUrl: string; creator: string | null; license: string | null };
const bookmarkLabel = (bookmark: ImportBookmark) => `${bookmark.provider} · ${bookmark.title || bookmark.canonicalUrl}`;

function ImportBookmarkPicker() {
  const [filter, setFilter] = useState('');
  const [selection, setSelection] = useState<ImportBookmark | null>(null);
  const query = useGet<{ bookmarks: ImportBookmark[] }>(`/bookmarks?${new URLSearchParams({ q: filter, limit: '50' })}`);
  const matches = query.data?.bookmarks || [];
  const selected = matches.find(entry => entry.id === selection?.id) ?? selection;
  // Filtering the list must not silently add or clear attribution for the chosen file.
  const options = selected && !matches.some(entry => entry.id === selected.id) ? [selected, ...matches] : matches;
  return <div className="stack" style={{ minWidth: 0, overflowWrap: 'anywhere' }}>
    <label>Filter saved bookmarks<input type="search" value={filter} maxLength={240} onChange={e => setFilter(e.target.value)}
      onKeyDown={e => { if (e.key === 'Enter') e.preventDefault(); }} placeholder="Title, source URL, creator or licence"/></label>
    <label>Source bookmark (optional)<select name="sourceId" value={selected?.id || ''}
      onChange={e => setSelection(options.find(entry => entry.id === e.target.value) ?? null)}>
      <option value="">None — import without a bookmark</option>
      {options.map(bookmark => <option key={bookmark.id} value={bookmark.id}>{bookmarkLabel(bookmark)}</option>)}
    </select></label>
    {selected && <p className="small">{selected.creator || 'Creator unknown'} · {selected.license || 'Licence unknown'}</p>}
    {query.isError ? <p className="muted small" role="status">Bookmarks couldn’t load. You can still import without one.</p> :
      query.isPending ? <p className="muted small" role="status">Loading saved bookmarks…</p> :
      !matches.length ? <p className="muted small">No saved bookmarks match.</p> : null}
    <p className="muted small">Select a file you already obtained. Studio records the chosen bookmark at import and does not fetch the model.</p>
  </div>;
}

export function ImportForm({ sourceId, projectId, onOpen }: { sourceId?: string; projectId?: string; onOpen: (id: string) => void }) {
  const action = useAction();
  const [pending, setPending] = useState<Job | null>(null);
  const job = useJob(pending);
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    if (sourceId) data.set('sourceId', sourceId);
    else if (!data.get('sourceId')) data.delete('sourceId');
    if (projectId) data.set('projectId', projectId);
    void action.run(async () => setPending(await post<Job>('/imports', data)));
  }
  return <form className="stack upload" onSubmit={submit}>
    <label className="upload-target"><UploadCloud size={21}/><span><strong>Choose a model file</strong><small>STL, 3MF and self-contained GLB/glTF: up to 64 MiB. STEP: up to 24 MiB.</small></span><input name="file" type="file" required accept=".stl,.step,.stp,.3mf,.glb,.gltf" /></label>
    <div className="form-row"><label>Project name <input name="title" placeholder="Use filename" maxLength={120} /></label><label>STL units<select name="units"><option value="mm">Millimetres</option><option value="cm">Centimetres</option><option value="m">Metres</option><option value="in">Inches</option></select></label></div>
    {projectId && !sourceId && <ImportBookmarkPicker/>}
    <button disabled={action.busy || !!(job && runnable(job))} type="submit">Import model <ChevronRight size={17} /></button>
    <ErrorNotice error={action.error} />
    {job && <JobState job={job} download={false} />}
    {job?.state === 'completed' && typeof job.result?.projectId === 'string' && !job.result.conflict && <button type="button" className="secondary" onClick={() => onOpen(String(job.result!.projectId))}>Open imported project <ChevronRight size={17} /></button>}
    {!!job?.result?.conflict && <div className="notice">The destination changed while importing. The original was retained, but the project was not overwritten.</div>}
  </form>;
}
