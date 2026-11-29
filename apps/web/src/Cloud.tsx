import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { ArrowRight, Cloud, ExternalLink, Image, Info, KeyRound, Sparkles } from 'lucide-react';
import { api, assetUrl, date, id, post, StudioError, useAction, useGet, useJob } from './api';
import type { EditCommand, Job, Project, SceneObject, Schemas } from './api';
import { Chip, ElapsedTime, Empty, ErrorNextStep, ErrorNotice, JobState, Loading } from './components';

type CloudConfig = { enabled: boolean; keyConfigured: boolean };
type ChatConfig = Schemas['ConversationSettings'];
const transferHistory = '/ai/conversation/transfers';
type Kind = 'text' | 'image' | 'refine';
type GenConfig = CloudConfig & { restoreHold: boolean; pricingVersion: string; models: Record<Kind, string[]>; perRequestCredits: number | null; dailyCredits: number | null; monthlyCredits: number | null };
type Estimate = { estimateId: string; estimate: { credits: number; model: string; kind: Kind; pricingVersion: string; [k: string]: unknown }; expiresAt: string; transfer: { provider: string; data: string } };
type GenJob = { id: string; state: string; estimate: Estimate['estimate']; actualCredits: number | null; reservedCredits: number; progress: number | null; errorCode: string | null; nextAction?: string | null; approvedAt: string; updatedAt: string; artifacts: Array<{ role: string; assetId: string }> };
type SearchSettings = { sources: Array<{ id: string; name: string; nativeSearch: string; keyConfigured: boolean; approved: boolean }>; brave: { keyConfigured: boolean; approved: boolean } };

export function Assistant({ project, selected, onPropose }: { project: Project; selected?: SceneObject; onPropose: (value: EditCommand) => Promise<void> }) {
  const state = useGet<ChatConfig>('/ai/conversation');
  const action = useAction();
  const [proposed, setProposed] = useState<EditCommand | null>(null);
  const [prompt, setPrompt] = useState('');
  const [approvedKey, setApprovedKey] = useState<string | null>(null);
  const connection = state.data;
  const version = connection?.enabled && connection.keyConfigured && connection.model ? connection.connectionVersion : null;
  const reviewKey = version ? JSON.stringify([version, project.id, project.currentRevision, selected?.objectId, selected?.geometryRevision]) : null;
  useEffect(() => setApprovedKey(null), [reviewKey]);
  const approved = reviewKey !== null && approvedKey === reviewKey;
  const stale = proposed && proposed.expectedRevision !== project.currentRevision;
  return <div className="stack"><div className="panel-title"><Sparkles size={17}/> Assistant</div>
    <p className="muted small">The assistant can propose registered edits for this exact revision. It cannot start a print or run code.</p>
    {version && connection ? <form className="stack" onSubmit={e => {
      e.preventDefault();
      if (!approved || !prompt.trim() || action.busy) return;
      setApprovedKey(null); setProposed(null);
      void action.run(async () => {
        try {
          const request: Schemas['ProposalRequest'] = {
            prompt, expectedRevision: project.currentRevision, connectionVersion: version, dataSharingApproved: true,
            selections: selected ? [{ objectId: selected.objectId, geometryRevision: selected.geometryRevision, kind: 'object', elementIds: [] }] : [],
          };
          const result = await post<Schemas['ProposalResponse']>(`/projects/${project.id}/ai/proposals`, request);
          setProposed(result.command);
        } catch (err) {
          if (err instanceof StudioError && err.info.code === 'AI_CONNECTION_CHANGED') await state.refetch();
          throw err;
        }
      });
    }}>
      <label>Requested edit<textarea name="prompt" rows={4} required maxLength={4000} value={prompt} onChange={e => { setPrompt(e.target.value); setApprovedKey(null); }} placeholder={selected ? `What should change on ${selected.name}?` : 'Describe a part or a registered operation…'}/></label>
      <div className="stack small" role="group" aria-label="Provider transfer review">
        <p style={{ overflowWrap: 'anywhere' }}>Recipient: <strong>{connection.baseUrl}</strong><br/>Model: <strong>{connection.model}</strong></p>
        <p className="muted">Sends your text, project revision number, selected object type and dimensions, and allowed edit schemas. No model files or images are sent.</p>
        <p className="muted" style={{ overflowWrap: 'anywhere' }}>{selected ? <>Object context: {selected.name} (the name stays local).</> : 'No object context selected.'}</p>
        <p className="muted">Studio keeps a local transfer record, not prompts or replies. Check your provider and account terms for retention and training.</p>
      </div>
      <label className="check"><input type="checkbox" checked={approved} disabled={!prompt.trim() || action.busy} onChange={e => setApprovedKey(e.target.checked ? reviewKey : null)}/> Send this request and context to the provider shown above.</label>
      <button disabled={!approved || !prompt.trim() || action.busy} type="submit">Request proposal <ArrowRight size={16}/></button>
    </form> : state.isPending ? <Loading/> : <div className="notice">Connect a conversational provider in Settings. You can still use all supported local editing tools.</div>}
    <ErrorNotice error={action.error || state.error}/>
    {proposed && <><div className="notice">Proposed: <strong>{proposed.operation}</strong> for revision {proposed.expectedRevision}. {stale ? 'This proposal is stale.' : 'Nothing has been applied.'}</div><pre>{JSON.stringify(proposed.parameters, null, 2)}</pre><button className="secondary" disabled={action.busy || !!stale} onClick={() => void action.run(() => onPropose(proposed))}>Validate and preview proposal</button></>}
  </div>;
}

function TransferHistory() {
  const history = useGet<Schemas['ConversationTransfer'][]>(transferHistory);
  const action = useAction();
  const [confirm, setConfirm] = useState(false);
  return <details className="details"><summary>Local conversation transfer history</summary>
    <div className="stack" role="region" aria-label="Local conversation transfer history">
      <p className="small muted">Up to 100 recent proposal requests. Each record notes the provider, revision and data categories, not the prompt, reply or key.</p>
      <ErrorNotice error={action.error || history.error}/>
      {history.isPending ? <Loading/> : history.data && (history.data.length ? <>
        <ul className="stack" aria-label="Recent transfer records">
          {history.data.map(record => <li key={record.id} className="small" style={{ overflowWrap: 'anywhere' }}>
            <strong>{record.providerHost} · {record.model}</strong> · {date(record.attemptedAt)}<br/>
            Edit proposal for revision {record.revision} · {record.selectedObjectCount} selected objects · {record.outcome === 'provider_replied' ? 'Provider replied' : 'Delivery unconfirmed'}
          </li>)}
        </ul>
        {confirm ? <div className="notice"><div className="stack">
          <p>Clear only these local transfer records? Project edits, existing backups, and provider copies are not changed.</p>
          <div className="button-row"><button disabled={action.busy} onClick={() => void action.run(async () => {
            await api(transferHistory, { method: 'DELETE' });
            await history.refetch(); setConfirm(false);
          })}>Confirm clearing records</button><button className="quiet" disabled={action.busy} onClick={() => setConfirm(false)}>Keep records</button></div>
        </div></div> : <div><button className="secondary" onClick={() => setConfirm(true)}>Clear local transfer history</button></div>}
      </> : <p className="muted small">No local conversation transfer records.</p>)}
    </div>
  </details>;
}

export function ProviderSettings() {
  const chat = useGet<ChatConfig>('/ai/conversation');
  const generation = useGet<GenConfig>('/ai/generation');
  const search = useGet<SearchSettings>('/sources');
  const action = useAction();
  const [notice, setNotice] = useState('');
  function change(path: string, body: Record<string, unknown>, success: () => Promise<unknown>) { setNotice(''); void action.run(async () => { await api(path, { method: 'PUT', body }); await success(); setNotice('Connection settings saved. This does not prove access to the provider.'); }); }
  const key = (fields: FormData) => ({ apiKey: fields.get('apiKey') || undefined, clearKey: fields.get('clearKey') === 'on' });
  return <section className="panel inset stack"><div className="panel-title"><KeyRound size={18}/> Optional cloud connections</div><p>Keys are accepted only by the local backend. On non-Mac development they are kept in memory and must be re-entered after restart.</p>
    <ErrorNotice error={action.error || chat.error || generation.error || search.error}/>{notice && <div className="notice" role="status">{notice}</div>}
    {chat.data && <details className="details"><summary>Conversational AI {chat.data.enabled ? '· enabled' : '· off'}</summary><form className="stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); const form = e.currentTarget; change('/ai/conversation', { enabled: f.get('enabled') === 'on', ...key(f), baseUrl: f.get('baseUrl') || null, model: f.get('model') || null }, async () => { (form.elements.namedItem('apiKey') as HTMLInputElement).value = ''; await chat.refetch(); }); }}>
      <div className="form-row"><label>HTTPS API base URL<input name="baseUrl" type="url" defaultValue={chat.data.baseUrl} maxLength={512}/></label><label>Model identifier<input name="model" defaultValue={chat.data.model || ''} placeholder="Provider model name" maxLength={120}/></label></div><label>API key<input name="apiKey" type="password" autoComplete="new-password" placeholder={chat.data.keyConfigured ? 'Key stored; leave blank to retain' : 'Not configured'}/></label>
      <label className="check"><input type="checkbox" name="enabled" defaultChecked={chat.data.enabled}/> Enable conversational provider</label><label className="check"><input type="checkbox" name="clearKey"/> Remove stored key</label>
      <div className="button-row"><button type="submit" disabled={action.busy}>Save conversation</button><button type="button" className="secondary" disabled={action.busy || !chat.data.enabled} onClick={() => void action.run(async () => { await post('/ai/conversation/test'); setNotice('Provider connection responded successfully.'); })}>Test connection</button></div>
    </form></details>}
    <TransferHistory/>
    {generation.data && <details className="details"><summary>Meshy generation {generation.data.enabled ? '· enabled' : '· off'}</summary><form className="stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); const form = e.currentTarget; const limit = (name: string) => f.get(name) === '' ? null : Number(f.get(name)); change('/ai/generation', { enabled: f.get('enabled') === 'on', ...key(f), perRequestCredits: limit('perRequestCredits'), dailyCredits: limit('dailyCredits'), monthlyCredits: limit('monthlyCredits') }, async () => { (form.elements.namedItem('apiKey') as HTMLInputElement).value = ''; await generation.refetch(); }); }}>
      <label>Meshy API key<input name="apiKey" type="password" autoComplete="new-password" placeholder={generation.data.keyConfigured ? 'Key stored; leave blank to retain' : 'Not configured'}/></label>
      <div className="form-row">{(['perRequestCredits','dailyCredits','monthlyCredits'] as const).map((k,i) => <label key={k}>{['Per request','Daily','Monthly'][i]} credit cap<input type="number" name={k} min="0" max="1000000" defaultValue={generation.data[k] ?? ''} placeholder="No cap set"/></label>)}</div>
      <label className="check"><input type="checkbox" name="enabled" defaultChecked={generation.data.enabled}/> Enable Meshy</label><label className="check"><input type="checkbox" name="clearKey"/> Remove stored key</label>
      <p className="small muted">Every paid task requires explicit approval, with or without a cap. Pricing snapshot: {generation.data.pricingVersion}.</p><div><button type="submit" disabled={action.busy}>Save generation settings</button></div>
    </form></details>}
    {search.data && [{ id: 'brave', name: 'Brave indexed web search', ...search.data.brave }, ...search.data.sources.filter(x => x.nativeSearch !== 'not_supported')].map(config => <details className="details" key={config.id}><summary>{config.name} {config.approved ? '· configured' : '· off'}</summary><form className="stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); const form = e.currentTarget; change(config.id === 'brave' ? '/discovery/brave/connection' : `/sources/${config.id}/connection`, { approved: f.get('enabled') === 'on', ...key(f) }, async () => { (form.elements.namedItem('apiKey') as HTMLInputElement).value = ''; await search.refetch(); }); }}>
      <p className="small muted">Search is not file access. Use only an account and terms that permit these queries.</p><label>API key<input name="apiKey" type="password" autoComplete="new-password" placeholder={config.keyConfigured ? 'Key stored; leave blank to retain' : 'Not configured'}/></label><label className="check"><input name="enabled" type="checkbox" defaultChecked={config.approved}/> Enable this search route and confirm permission</label><label className="check"><input type="checkbox" name="clearKey"/> Remove stored key</label><div><button type="submit" disabled={action.busy}>Save search connection</button></div></form></details>)}
  </section>;
}

const generationModes: Record<Kind, string> = {
  text: 'Text → geometry preview', image: 'Image → 3D', refine: 'Refine retained text result',
};
const meshyTransfer: Record<string, string> = {
  text_prompt: 'your text prompt',
  selected_image_bytes: 'the selected image bytes',
  provider_preview_task_id: 'the retained Meshy preview task ID (not the local model file)',
};

const generationPhases: Record<string, { label: string; active: boolean; tone?: string }> = {
  queued: { label: 'Queued for submission', active: true },
  submitting: { label: 'Awaiting Meshy’s submission receipt', active: true },
  running: { label: 'Waiting for Meshy', active: true },
  collecting: { label: 'Saving files locally', active: true },
  retained: { label: 'Files retained', active: false, tone: 'accent' },
  failed: { label: 'Failed', active: false, tone: 'warning' },
  submission_unknown: { label: 'Submission unconfirmed', active: false, tone: 'warning' },
};

function generationDate(time: string) {
  return typeof time === 'string' && Number.isFinite(Date.parse(time)) ? date(time) : 'Unavailable';
}

function GenerationJobReadback({ job, busy, onImport }: { job: GenJob; busy: boolean; onImport: () => void }) {
  const phase = Object.hasOwn(generationPhases, job.state) ? generationPhases[job.state] : undefined;
  const { progress } = job;
  const progressText = typeof progress === 'number' && Number.isFinite(progress) && progress >= 0 && progress <= 100
    ? `Saved progress: ${progress}%` : 'Progress unknown';
  return <article className="panel inset stack">
    <div className="spread"><strong>{job.estimate.model} · {job.estimate.kind}</strong>
      <div role="status" aria-atomic="true"><Chip tone={phase?.tone}>{phase?.label ?? 'Status unavailable'}</Chip></div></div>
    <p className="small muted">Last saved update: {generationDate(job.updatedAt)} · {progressText}</p>
    <p className="small muted">Elapsed since approval: {phase ? <ElapsedTime startedAt={job.approvedAt} updatedAt={job.updatedAt} active={phase.active}/> : 'Unavailable'}</p>
    <p className="small muted">Estimated: {job.estimate.credits} credits · Reserved locally: {job.reservedCredits} credits · Reported actual: {job.actualCredits === null ? 'unknown' : `${job.actualCredits} credits`}</p>
    {job.errorCode && <div className="notice warning"><div><small>{job.errorCode}
      {job.state === 'submission_unknown' ? '. Not retried: check your provider account to reconcile.' : ''}</small>
      <ErrorNextStep action={job.nextAction}/></div></div>}
    {!!job.artifacts.length && <div className="button-row">
      {job.artifacts.map(a => <a className="button secondary" key={a.assetId} href={assetUrl(a.assetId)} download>{a.role} <ExternalLink size={14}/></a>)}
      {job.state === 'retained' && job.artifacts.some(a => a.role === 'model') &&
        <button type="button" disabled={busy} onClick={onImport}>Validate and import geometry</button>}
    </div>}
  </article>;
}

function reviewableGeneration(config: GenConfig | undefined) {
  return config?.enabled && config.keyConfigured && !config.restoreHold ? config : undefined;
}

export function Generation({ onOpen }: { onOpen: (id: string) => void }) {
  const access = useGet<GenConfig>('/ai/generation', 2600);
  const generations = useGet<{ generations: GenJob[] }>('/generations', 2600);
  const action = useAction();
  const [kind, setKind] = useState<Kind>('text');
  const revision = useRef(0);
  const [review, setReview] = useState<{ quote: Estimate; revision: number } | null>(null);
  const [approvedId, setApprovedId] = useState<string | null>(null);
  const [pending, setPending] = useState<Job | null>(null);
  const imported = useJob(pending);
  const config = access.isError ? undefined : reviewableGeneration(access.data);
  const quote = config ? review?.quote : undefined;
  const checked = !!quote && approvedId === quote.estimateId;
  const invalidateReview = useCallback(() => {
    setReview(null);
    setApprovedId(null);
    return ++revision.current;
  }, []);

  // Unchanged query snapshots keep their identity. An observed settings change or
  // unmount invalidates even work that has not reached the estimate endpoint yet.
  useLayoutEffect(() => {
    invalidateReview();
    return () => { ++revision.current; };
  }, [config, invalidateReview]);

  function requestEstimate(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || action.busy) return;
    const form = new FormData(event.currentTarget);
    const requested = invalidateReview();
    void action.run(async () => {
      try {
        let imageAssetId: string | undefined;
        if (kind === 'image') {
          const data = new FormData();
          data.set('file', form.get('image') as File);
          imageAssetId = (await post<{ assetId: string }>('/ai/generation/image', data)).assetId;
          if (revision.current !== requested) return;
        }
        const result = await post<Estimate>('/generations/estimate', {
          kind, model: form.get('model'), prompt: kind === 'text' ? form.get('prompt') : undefined,
          imageAssetId, previewGenerationId: kind === 'refine' ? form.get('preview') : undefined,
          texture: kind === 'image' && form.get('texture') === 'on',
        });
        if (revision.current !== requested) return;
        if (result.transfer.provider !== 'meshy' || !Object.hasOwn(meshyTransfer, result.transfer.data)) {
          throw new Error('Studio could not identify what would be sent to Meshy.');
        }
        setReview({ quote: result, revision: requested });
      } catch (error) {
        if (revision.current === requested) throw error;
      }
    });
  }

  function submitReview() {
    if (!config || !quote || !checked || action.busy || review?.revision !== revision.current) return;
    // Consume now, not when the receipt arrives. A second click cannot reuse this review.
    const submission = invalidateReview();
    void action.run(async () => {
      const fresh = await access.refetch({ throwOnError: true });
      if (revision.current !== submission) return;
      if (reviewableGeneration(fresh.data) !== config) {
        throw new Error('Meshy settings changed. Review a new credit estimate before submitting.');
      }
      try {
        const receipt = await post<{ id: string; estimateId: string }>('/generations', {
          estimateId: quote.estimateId, approved: true, approvedCredits: quote.estimate.credits,
        }, { 'Idempotency-Key': id() });
        if (!receipt?.id || receipt.estimateId !== quote.estimateId) throw new Error('Unconfirmed generation receipt');
      } catch (error) {
        if (!(error instanceof StudioError) || error.status >= 500 || error.status === 408 || error.info.code === 'NETWORK_ERROR') {
          throw new Error('Studio couldn’t confirm the submission receipt and won’t retry this approval. Check Generation jobs and your Meshy task history before submitting again.');
        }
        throw error;
      } finally {
        await generations.refetch();
      }
    });
  }

  return <><ErrorNotice error={action.error || access.error || generations.error}/>
    <section className="panel inset stack"><div className="panel-title"><Sparkles size={17}/> Meshy generation</div>
      <p className="muted small">Closing this page does not cancel a generation job. Studio does not offer a cancel action here.</p>
      {access.isPending ? <Loading/> : !config ? <div className="notice" role="status"><Cloud size={16}/> {access.data?.restoreHold ? 'Provider submissions stay held after restore. See the recovery runbook.' : access.isError ? 'Could not confirm Meshy settings.' : 'Connect Meshy in Settings. Local import, editing and slicing don’t need this service.'}</div> : <form className="stack" onChange={invalidateReview} onSubmit={requestEstimate}>
        <div className="form-row"><label>Mode<select value={kind} onChange={e => setKind(e.target.value as Kind)}>{Object.entries(generationModes).map(([value, label]) => <option key={value} value={value}>{label}</option>)}</select></label><label>Model<select key={kind} name="model">{config.models[kind].map(model => <option key={model}>{model}</option>)}</select></label></div>
        {kind === 'text' && <label>Prompt<textarea maxLength={800} required name="prompt" placeholder="Describe a decorative object…"/></label>}
        {kind === 'image' && <><label><div className="button-row"><Image size={16}/> PNG or JPEG (up to 10 MiB)</div><input name="image" type="file" accept="image/png,image/jpeg" required/></label><label className="check"><input type="checkbox" name="texture"/> Request a textured result</label></>}
        {kind === 'refine' && <label>Retained text task<select name="preview" required><option value="">Choose a retained preview</option>{generations.data?.generations.filter(g => g.state === 'retained' && g.estimate.kind === 'text').map(g => <option key={g.id} value={g.id}>{g.estimate.model} · {generationDate(g.updatedAt)}</option>)}</select></label>}
        <div><button type="submit" className="secondary" disabled={action.busy}>Review credit estimate</button></div>
      </form>}
      {quote && <div className="stack panel inset" role="group" aria-label="Credit approval">
        <div className="metrics"><div><small>ESTIMATED CREDITS</small><strong>{quote.estimate.credits}</strong></div><div><small>MODEL</small><strong>{quote.estimate.model}</strong></div></div>
        <p className="small">{generationModes[quote.estimate.kind]} · {quote.estimate.texture === true ? 'Textured result' : 'Geometry only'}</p>
        <p className="small">Recipient: <strong>Meshy (api.meshy.ai)</strong><br/>Submission sends {meshyTransfer[quote.transfer.data]} and generation options.</p>
        <p className="small">Local estimate based on {quote.estimate.pricingVersion}; expires {date(quote.expiresAt)}. Reviewing it doesn’t contact Meshy or reserve credits.</p>
        <label className="check"><input checked={checked} type="checkbox" disabled={action.busy} onChange={e => setApprovedId(e.target.checked ? quote.estimateId : null)}/> Approve this transfer and the estimated credit use.</label>
        <div><button type="button" disabled={!checked || action.busy} onClick={submitReview}>Approve and submit paid task</button></div>
      </div>}
    </section>
    <section className="panel inset stack" aria-labelledby="generation-jobs-title"><h2 className="panel-title" id="generation-jobs-title"><Info size={18}/> Generation jobs and retained files</h2>
      {generations.isError && <p className="muted small" role="status">{generations.data
        ? 'Couldn’t refresh generation jobs. Showing the last saved status Studio loaded.' : 'Generation jobs are unavailable.'}</p>}
      {generations.isPending ? <Loading/> : generations.data?.generations.map(g => <GenerationJobReadback key={g.id} job={g} busy={action.busy}
        onImport={() => void action.run(async () => setPending(await post<Job>(`/generations/${g.id}/import`, {})))}/>)}
      {generations.data?.generations.length === 0 && !generations.isError && <Empty title="No generation jobs">Completed jobs are collected on the backend even if this tab closes.</Empty>}
      {imported && <JobState job={imported}/>} {imported?.state === 'completed' && typeof imported.result?.projectId === 'string' && <button type="button" className="secondary" onClick={() => onOpen(String(imported.result!.projectId))}>Open project and confirm dimensions</button>}
    </section></>;
}
