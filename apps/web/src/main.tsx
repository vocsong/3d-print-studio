import React, { lazy, Suspense, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { QueryClient, QueryClientProvider, useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowRight, Box, Clock3, Compass, DatabaseBackup, DraftingCompass, History, Layers3, LockKeyhole, LogOut, Menu, Printer, Settings2, X } from 'lucide-react';
import { api, historyJobs, post, size, useAction, useEvents, useGet, useJob } from './api';
import type { Job, Session } from './api';
import { Brand, Empty, ErrorNotice, Header, JobState, Loading } from './components';
import Workspace, { ProjectLibrary, SavedEditWorkspace, savedEditProject } from './Workspace';
import { SlicePreview } from './Prepare';
import type { SliceResult } from './Prepare';
import { ProviderSettings } from './Cloud';
import { PrintArchive } from './PrintArchive';
import { canRetryLocalSlice, LocalSliceRetry } from './LocalSliceRetry';
import { CompletedPrintSlice, printedSliceTarget } from './CompletedPrintSlice';
import './styles.css';

const Prepare = lazy(() => import('./Prepare'));
const Discover = lazy(() => import('./Discover'));
const PrinterPage = lazy(() => import('./PrinterPage'));
const DiagnosticsPanel = lazy(() => import('./DiagnosticsPanel'));
const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: true } } });
const nav = [
  { id: 'discover', text: 'Discover', icon: Compass }, { id: 'library', text: 'Library', icon: Box },
  { id: 'workspace', text: 'Workspace', icon: DraftingCompass }, { id: 'prepare', text: 'Prepare', icon: Layers3 },
  { id: 'printer', text: 'Printer', icon: Printer }, { id: 'history', text: 'History', icon: History },
  { id: 'settings', text: 'Settings', icon: Settings2 },
] as const;
type Page = (typeof nav)[number]['id'];
function atLocation() {
  const parts = location.hash.slice(1).replace(/^\//, '').split('/');
  const [page, id, kind, preview] = parts;
  const savedRoute = page === 'workspace' && parts.length > 2;
  const localId = /^[0-9a-f]{32}$/;
  const previewId = savedRoute && parts.length === 4 && kind === 'preview' && localId.test(id) && localId.test(preview) ? preview : undefined;
  const printedSliceRoute = page === 'printer' && parts.length > 1;
  return { page: nav.find(n => n.id === page)?.id ?? 'library',
    id: (!savedRoute || previewId) && /^[A-Za-z0-9_-]+$/.test(id || '') ? id : undefined,
    previewId, invalidPreview: savedRoute && !previewId, printedSliceRoute,
    printedSlice: printedSliceRoute && parts.length === 4 && kind === 'history' ? printedSliceTarget(id, preview) : null };
}
function navigate(page: Page, id?: string) { window.location.hash = `/${page}${id ? `/${id}` : ''}`; }
function goWorkspace(id: string) { navigate('workspace', id); }

function SignIn({ session, onSigned }: { session: Session; onSigned: (next: Session) => void }) {
  const action = useAction();
  const setup = session.setupRequired && session.canSetup;
  return <main className="signin">
    <div className="sign-art" aria-hidden="true"><div className="signin-cube"><Box size={186} strokeWidth={0.43}/></div><div className="sign-caption"><span>STUDIO // 01</span><span>Z-UP · MM</span></div></div>
    <div className="sign-panel"><Brand/><div className="eyebrow">HOUSEHOLD WORKSPACE</div><h1>{setup ? 'Set up your studio' : 'Back to the workshop'}</h1>
      <p>{setup ? 'Create the owner account for this local development workspace.' : 'Sign in to your private model and print workspace.'}</p>
      {session.setupRequired && !setup ? <div className="notice"><LockKeyhole size={18}/> Create the owner account on the Mac with the setup command in the runbook, then reload.</div> : <form className="stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); void action.run(async () => { const next = await post<Session>(setup ? '/auth/setup' : '/auth/login', { username: f.get('username'), password: f.get('password') }); onSigned(next); }); }}>
        <label>Username<input name="username" autoComplete="username" minLength={2} maxLength={40} required defaultValue={setup ? 'owner' : undefined}/></label><label>Password<input name="password" type="password" autoComplete={setup ? 'new-password' : 'current-password'} minLength={setup ? 14 : 1} maxLength={256} required/></label>
        {setup && <small>Use at least 14 characters. There is no default password.</small>}
        <ErrorNotice error={action.error}/><button disabled={action.busy} type="submit">{setup ? 'Create owner account' : 'Sign in'} <ArrowRight size={18}/></button>
      </form>}
    </div>
  </main>;
}

function Settings() {
  const cleanup = useGet<{ bytes: number; scratch: { name: string; bytes: number }[] }>('/storage/cleanup');
  const [pending, setPending] = useState<Job | null>(null);
  const job = useJob(pending);
  const action = useAction();
  return <div className="page settings"><Header eyebrow="LOCAL SERVICE" title="Studio settings" description="Connections, storage, and evidence for this installation."/>
    <ErrorNotice error={action.error || cleanup.error}/>
    <DiagnosticsPanel busy={action.busy} onBundle={() => void action.run(async () => setPending(await post<Job>('/diagnostics/bundle')))}/>
    <section className="panel inset stack"><div className="panel-title"><DatabaseBackup size={18}/> Backup and storage</div><p>Backups contain private projects and history, but not password sessions or Keychain contents. Store backups in a private location.</p><div className="button-row"><button disabled={action.busy} onClick={() => void action.run(async () => setPending(await post<Job>('/backups')))}>Create backup archive</button><button className="quiet" onClick={() => void cleanup.refetch()}>Refresh cleanup preview</button></div>
      {cleanup.data && <details className="details"><summary>Stale scratch: {cleanup.data.scratch.length} directories · {size(cleanup.data.bytes)}</summary><p className="muted small">No originals or saved revisions are deleted. Apply cleanup and restore from the local command line with the service stopped. See the backup runbook.</p>{cleanup.data.scratch.map(item => <div className="timeline-row" key={item.name}><code>{item.name}</code><span>{size(item.bytes)}</span></div>)}</details>}{job && <JobState job={job}/>}</section>
    <ProviderSettings/>
  </div>;
}

type HistorySliceTarget = { id: string; assetId: string; previewAssetId: string };
const historyId = (value: unknown): value is string => typeof value === 'string' && /^[A-Za-z0-9_-]{1,96}$/.test(value);

function historySliceTarget(job: Job): HistorySliceTarget | null {
  const { id, kind, state, result } = job;
  return kind === 'slice' && state === 'completed' && historyId(id) && historyId(result?.assetId) && historyId(result?.previewAssetId)
    ? { id, assetId: result.assetId, previewAssetId: result.previewAssetId } : null;
}

function HistorySlice({ target, onPrint }: { target: HistorySliceTarget; onPrint: (result: SliceResult) => void }) {
  const detail = useQuery({ queryKey: ['history-slice', target.id, target.assetId, target.previewAssetId],
    refetchOnMount: 'always', refetchOnWindowFocus: false,
    queryFn: ({ signal }) => api<Job>(`/jobs/${target.id}`, { signal }) });
  if (!detail.isFetchedAfterMount && !detail.isError) return <Loading text="Opening the saved slice…"/>;
  const job = detail.data;
  const slice = job?.result as Partial<SliceResult> | null | undefined;
  const count = slice?.summary?.layerCount;
  if (detail.isError || job?.kind !== 'slice' || job.state !== 'completed' || job.id !== target.id || slice?.id !== target.id
      || slice.assetId !== target.assetId || slice.previewAssetId !== target.previewAssetId
      || !historyId(slice.projectId) || !Number.isSafeInteger(slice.revision) || typeof slice.projectPlate !== 'string'
      || !Number.isSafeInteger(slice.plate) || typeof slice.profile?.label !== 'string' || typeof slice.engine?.id !== 'string'
      || typeof slice.engine?.version !== 'string' || typeof count !== 'number' || !Number.isSafeInteger(count) || count < 1
      || !Array.isArray(slice.summary?.envelopeMm) || !Array.isArray(slice.filaments)) {
    return <div className="panel inset stack">
      <ErrorNotice error={detail.error || new Error('Saved slice details did not match this history entry.')}/>
      <div><button className="quiet" onClick={() => void detail.refetch()}>Retry slice read</button></div>
    </div>;
  }
  return <SlicePreview slice={slice as SliceResult} onPrint={onPrint}/>;
}

function HistoryPage({ onPrint }: { onPrint: (result: SliceResult) => void }) {
  const jobs = useGet<Job[]>(historyJobs, 2500);
  const [selected, setSelected] = useState<HistorySliceTarget | null>(null);
  return <div className="page"><Header eyebrow="WORKSHOP RECORD" title="History" description="Review durable jobs and completed toolpaths. Reprinting always requires a new intent and preflight."/>
    <PrintArchive/>
    <ErrorNotice error={jobs.error}/>{jobs.isPending ? <Loading/> : !(jobs.data?.length) ? <div className="panel"><Empty title="No work recorded yet">Imports, previews, and slices appear here once queued.</Empty></div> : <div className="panel inset stack"><div className="panel-title"><Clock3 size={17}/> Background jobs</div>{jobs.data.map(job => {
      const editProject = savedEditProject(job);
      const target = historySliceTarget(job);
      return <div key={job.id} className="history-job"><JobState job={job}/>
        {canRetryLocalSlice(job) && <LocalSliceRetry job={job}/>}
        {target && <button className="quiet" onClick={() => setSelected(target)}>Review toolpaths</button>}
        {job.kind === 'import' && job.state === 'completed' && typeof job.result?.projectId === 'string' && <button className="quiet" onClick={() => goWorkspace(String(job.result!.projectId))}>Open project</button>}
        {editProject && typeof job.result?.measurement === 'boolean' && <a className="button quiet" href={`#/workspace/${editProject}/preview/${job.id}`}>{job.result.measurement ? 'Review measurement' : 'Review edit'}</a>}
      </div>;
    })}</div>}
    {selected && <HistorySlice key={JSON.stringify(selected)} target={selected} onPrint={onPrint}/>}
  </div>;
}

function App() {
  const cache = useQueryClient();
  const session = useGet<Session>('/auth/session');
  const [route, setRoute] = useState(atLocation);
  const [project, setProject] = useState<string | undefined>(route.page === 'workspace' || route.page === 'prepare' ? route.id : undefined);
  const [printerSlice, setPrinterSlice] = useState<SliceResult | null>(null);
  const [queuePrinter, setQueuePrinter] = useState<string>();
  const [open, setOpen] = useState(false);
  const signed = session.data?.authenticated === true;
  const action = useAction();
  useEvents(signed);
  useEffect(() => {
    function sync() { const next = atLocation(); setRoute(next); if (next.id && ['workspace','prepare'].includes(next.page)) setProject(next.id); setOpen(false); }
    function expired() { void session.refetch(); }
    window.addEventListener('hashchange', sync); window.addEventListener('studio-session-expired', expired);
    return () => { window.removeEventListener('hashchange', sync); window.removeEventListener('studio-session-expired', expired); };
  }, []);
  if (!session.data) return <main className="center">{session.error ? <><ErrorNotice error={session.error}/><button onClick={() => void session.refetch()}>Retry local connection</button></> : <Loading/>}</main>;
  function resetWorkspace(next: Session) {
    cache.removeQueries({ predicate: ({ queryKey }) => queryKey[0] !== '/auth/session' });
    cache.setQueryData(['/auth/session'], next);
    setQueuePrinter(undefined);
  }
  if (!signed) return <SignIn session={session.data} onSigned={resetWorkspace}/>;
  const pid = (route.page === 'workspace' || route.page === 'prepare') ? route.id || project : project;
  const workspace = pid ? { projectId: pid, onLibrary: () => navigate('library'), onPrepare: () => navigate('prepare', pid) } : null;
  function closeSavedPreview() {
    if (!route.id || !route.previewId) return;
    window.history.replaceState(null, '', `#/workspace/${route.id}`);
    setRoute(atLocation());
  }
  function onPrint(slice: SliceResult) { setQueuePrinter(undefined); setPrinterSlice(slice); navigate('printer'); }
  function openQueue(printerId: string) { setQueuePrinter(printerId); setPrinterSlice(null); navigate('printer'); }
  return <div className="app-shell">
    <a href="#content" className="skip" onClick={e => { e.preventDefault(); document.getElementById('content')?.focus(); }}>Skip to content</a>
    <header className="mobile-header"><Brand/><button className="icon" onClick={() => setOpen(o => !o)} aria-expanded={open} aria-label={open ? 'Close navigation' : 'Open navigation'}>{open ? <X size={23}/> : <Menu size={23}/>}</button></header>
    <aside className={`sidebar ${open ? 'open' : ''}`}><div className="desktop-brand"><Brand/></div><div className="workspace-label"><div className="workspace-badge">V</div><div>Household studio<small>PRIVATE WORKSPACE</small></div></div>
      <nav aria-label="Studio navigation">{nav.map(item => <a key={item.id} href={`#/${item.id}${project && ['workspace','prepare'].includes(item.id) ? `/${project}` : ''}`} aria-current={route.page === item.id ? 'page' : undefined}><item.icon size={18} strokeWidth={1.8}/>{item.text}</a>)}</nav>
      <div className="sidebar-bottom"><div className="local-status"><span className="live-dot"/> LOCAL SERVICE <small>SGT · mm</small></div><button className="quiet" onClick={() => void action.run(async () => { await post('/auth/logout'); resetWorkspace({ authenticated: false, setupRequired: false, canSetup: session.data?.canSetup || false }); setProject(undefined); setPrinterSlice(null); })}><LogOut size={15}/> Sign out <small>{session.data.owner}</small></button><ErrorNotice error={action.error}/></div>
    </aside>
    <main className="main" id="content" tabIndex={-1}>
      <Suspense fallback={<Loading/>}>
        {route.page === 'library' && <ProjectLibrary onOpen={goWorkspace}/>}
        {route.page === 'discover' && <Discover onOpen={goWorkspace}/>}
        {route.page === 'workspace' && (route.invalidPreview ? <div className="page"><div className="panel inset stack">
          <p role="status">This saved preview link is invalid.</p><div><button className="quiet" onClick={() => navigate('history')}>Return to History</button></div>
        </div></div> : workspace ? route.previewId
          ? <SavedEditWorkspace {...workspace} key={`${pid}:${route.previewId}`} jobId={route.previewId} onClose={closeSavedPreview}/>
          : <Workspace {...workspace} key={pid}/>
          : <div className="page"><Header eyebrow="PROJECT WORKSPACE" title="Workspace"/><div className="panel"><Empty title="Choose a project"><button onClick={() => navigate('library')}>Open library</button></Empty></div></div>)}
        {route.page === 'prepare' && <Prepare key={pid || 'empty'} projectId={pid} onEdit={() => pid ? goWorkspace(pid) : navigate('library')} onPrint={onPrint}/>}
        {route.page === 'printer' && (route.printedSliceRoute ? <CompletedPrintSlice target={route.printedSlice} onOpenQueue={openQueue}/>
          : <PrinterPage slice={printerSlice} initialPrinterId={queuePrinter} onBack={() => navigate('history')}/>)}
        {route.page === 'history' && <HistoryPage onPrint={onPrint}/>}
        {route.page === 'settings' && <Settings/>}
      </Suspense>
    </main>
  </div>;
}

createRoot(document.getElementById('root')!).render(<React.StrictMode><QueryClientProvider client={client}><App/></QueryClientProvider></React.StrictMode>);
