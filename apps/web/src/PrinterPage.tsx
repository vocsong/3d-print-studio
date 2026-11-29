import { useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import type { FormEvent, ReactNode } from 'react';
import { Activity, ArrowDown, ArrowLeft, ArrowUp, Camera, Download, History, ListChecks, ListOrdered, Plus, Printer, RefreshCw, ShieldCheck, Wrench } from 'lucide-react';
import { api, assetUrl, date, id, mm, post, prefix, size, StudioError, useAction, useGet } from './api';
import type { Schemas } from './api';
import { Chip, Empty, ErrorNextStep, ErrorNotice, Header, Loading } from './components';
import { duration, SlicePreview } from './Prepare';
import type { SliceResult } from './Prepare';
import { printedSliceHref } from './CompletedPrintSlice';
import './printer.css';

type Adapter = 'simulator' | 'p2s_lan';
type ControlRequest = Schemas['ActionInput'];
type Control = ControlRequest['action'];
type Result = 'successful' | 'failed' | 'needs_improvement';
type TrayId = { amsUnitId: string; trayId: string };
type Tray = TrayId & { material: string | null; color: string | null };
type Spool = TrayId & { material: string; remainingGramsEstimate?: number | null };
type Mapping = TrayId & { projectFilamentId: string; material: string; inventoryRevision: number };
type Readiness = { revision: number; nozzleMm: number | null; nozzleSource: 'manual' | 'observed' | null; plateType: string | null; plateSource: 'manual' | 'observed' | null; spools: Spool[] };
type Feature = { state: 'supported' | 'unsupported' | 'unverified'; evidence: string; lastTest: string | null };
type Capabilities = { adapterVersion: string; features: Partial<Record<string, Feature>> };
type Evidence = { firmware: string | null; observedAt: string | null; execution: string; inventoryRevision: number; inventoryComplete: boolean };
type RestoreHold = { id: string; active: boolean; createdAt: string; releasedAt: string | null; releaseEvidence: Evidence | null };
type MaintenanceState = 'AWAITING_CLOUD_SWITCH' | 'CLOUD_MAINTENANCE' | 'AWAITING_LAN_RETURN' | 'VERIFYING_RETURN' | 'ACTION_REQUIRED' | 'NORMAL';
type MaintenanceStep = 'cloudSwitchConfirmed' | 'officialMaintenanceComplete' | 'lanReturnConfirmed' | 'verify' | 'release';
type Maintenance = {
  id: string; state: MaintenanceState; version: number; hold: boolean; baseline: Evidence;
  modeEvidence: 'unknown' | 'cloud_user_confirmed' | 'lan_user_confirmed'; guide: string; officialManualUrl: string;
  verification: (Evidence & { passed: true; firmwareChanged: boolean; physicalCommandsVerified: boolean }) | { passed: false; code: string; message: string } | null;
};
type Device = {
  id: string; name: string; adapter: Adapter; transportOwned: boolean; configurationRevision: number;
  identity: { model: string; firmware: string | null; serial: string; verified: boolean; modelEvidence: 'configured' | 'simulator' };
  status: {
    connection: string; observedAt: string | null; fresh: boolean; execution: string; progress: number | null; remainingMinutes: number | null;
    job: { id: string; execution: string; confidence: 'candidate' | 'verified' } | null;
    temperatures: { bedC: number | null; nozzleC: number | null }; freeBytes: number | null;
    health: { control: string; transfer: string; camera: string }; issue: string | null;
  };
  capabilities: Capabilities; inventory: { revision: number; complete: boolean; trays: Tray[] };
  readiness: Readiness; maintenance: Maintenance | null; restoreHold: RestoreHold | null;
};
type Intent = {
  id: string; fingerprint: string; queuePosition: number | null; retryOf: string | null; createdAt: string;
  prepared: {
    printerId: string; sliceArtifactId: string; projectId: string; projectRevision: number; assetId: string; artifactSha256: string;
    plate: number; projectPlate: string | null; engine: SliceResult['engine'] | string;
    profile: { label?: string; id?: string; profileHash?: string }; nozzleMm: number; plateType: string;
    filaments: SliceResult['filaments']; mapping: (Mapping | null)[];
  };
};
type Queue = { version: number; autoStart: false; holdReasons: string[]; items: Intent[] };
type Finding = { code: string; message: string; nextAction?: string | null };
type Preflight = { ready: boolean; findings: Finding[]; preflightToken: string | null; expiresAt: string | null; intentFingerprint: string };
type Attempt = {
  id: string; intentId: string; state: string; dispatchDeadline: string; startMayHaveBeenSentAt: string | null;
  commandOutcome: string; observedExecution: string | null; observedJobId: string | null;
  uploadReceipt: { size: number } | null; issue: string | null; resolution: { kind: string; observedAt: string } | null; updatedAt: string;
};
type JobAction = { id: string; jobId: string; action: Control; expectedExecution: string; phase: string; commandOutcome: string; observedEffect: string | null; dispatchDeadline: string; issue: string | null; updatedAt: string };
type ObservedJob = { jobId: string; attemptId: string | null; external: boolean; matchedCompletion?: boolean;
  observedExecution: string; userResult: Result | null; updatedAt: string };
type PrintHistory = { items: ObservedJob[]; attempts: Attempt[]; actions: JobAction[] };
type Snapshot = { id: string; kind: string; expiresAt: string; snapshotUrl: string };
type Refresh = () => Promise<void>;

const manualUrl = 'https://csm.bblcdn.com/hub/9425242c00344b0e801b6179f9a243aa.pdf';
const active = new Set<string>(['PREPARING', 'PRINTING', 'PAUSED'] satisfies ControlRequest['expectedExecution'][]);
const activeExecution = (value: string): value is ControlRequest['expectedExecution'] => active.has(value);
const terminal = new Set(['COMPLETED_REPORTED', 'FAILED', 'CANCELLED']);
const startPending = (a: Attempt) => ['UPLOADING', 'UPLOADED', 'START_PENDING', 'START_UNKNOWN'].includes(a.state) || (a.state === 'START_ACCEPTED' && !a.observedExecution);
const controlPending = (a: JobAction) => !a.observedEffect && ['REQUESTED', 'MAY_HAVE_BEEN_SENT', 'ACKNOWLEDGED', 'UNKNOWN'].includes(a.commandOutcome);
const idle = (p: Device) => p.status.execution === 'IDLE' || terminal.has(p.status.execution);
const sampleFresh = (p: Device, now: number) => p.transportOwned && p.status.fresh && p.status.connection === 'READY' && !!p.status.observedAt && now < Date.parse(p.status.observedAt) + 12_000;
const supported = (p: Device, name: string) => p.capabilities.features[name]?.state === 'supported';
const route = (value: string) => encodeURIComponent(value);
const devicePath = (p: string) => `/printers/${route(p)}`;
const intentPath = (intent: string) => `/print-intents/${route(intent)}`;
const trayKey = ({ amsUnitId, trayId }: TrayId) => JSON.stringify([amsUnitId, trayId]);
const trayLabel = ({ amsUnitId, trayId }: TrayId) => `AMS ${amsUnitId} · Tray ${trayId}`;
const normalized = (material?: string | null) => material?.trim().toUpperCase() || '';
const display = (value?: string | null) => value ? value.toLowerCase().replaceAll('_', ' ').replace(/^./, s => s.toUpperCase()) : 'Not observed';
const plateName = (value?: string | null) => value === 'textured_plate' ? 'Textured PEI' : value || 'Unknown';
const typeName = (adapter: Adapter) => adapter === 'simulator' ? 'Simulator · development fixture' : 'P2S LAN · read-only';

class OperatorError extends Error {}

function PrinterError({ error }: { error: unknown }) {
  // Printer envelopes expose fixed messages; never echo request bodies, error details, or a thrown transport error.
  return <ErrorNotice error={!error ? null : error instanceof StudioError || error instanceof OperatorError ? error : new Error('The local printer service did not return a usable response. Refresh before taking another action.')}/>;
}

function useWrite() {
  const action = useAction();
  const locked = useRef(false);
  async function run<T>(fn: () => Promise<T>) {
    if (locked.current) return;
    locked.current = true;
    try { return await action.run(fn); } finally { locked.current = false; }
  }
  return { ...action, run };
}

function Check({ checked, set, disabled, children }: { checked: boolean; set: (checked: boolean) => void; disabled?: boolean; children: ReactNode }) {
  return <label className="check"><input type="checkbox" checked={checked} disabled={disabled} onChange={e => set(e.target.checked)}/>{children}</label>;
}

function Metric({ name, children }: { name: string; children: ReactNode }) {
  return <div><small>{name}</small><strong>{children}</strong></div>;
}

function ConnectionFields() {
  return <><label>Private LAN address or hostname<input name="host" required maxLength={253} autoComplete="off" spellCheck={false}/></label>
    <div className="form-row"><label>TLS certificate SHA-256 fingerprint (pin)<input name="certificateSha256" type="password" required minLength={64} maxLength={64} pattern="[A-Fa-f0-9]{64}" autoComplete="off"/></label>
      <label>LAN access code<input name="accessCode" type="password" required maxLength={128} autoComplete="off"/></label></div>
    <small>Use the independently verified leaf certificate fingerprint (64 hex characters, no separators). Studio never accepts an unknown pin automatically. The access code is saved by the backend, not this page.</small>
    <label className="check"><input type="checkbox" required/> I verified the certificate fingerprint for this printer and authorize read-only LAN observation.</label></>;
}

function takeConnection(form: HTMLFormElement, data: FormData) {
  for (const name of ['certificateSha256', 'accessCode']) {
    const input = form.elements.namedItem(name);
    if (input instanceof HTMLInputElement) input.value = '';
  }
  return { host: String(data.get('host') || '').trim(), certificateSha256: String(data.get('certificateSha256') || ''), accessCode: String(data.get('accessCode') || '') };
}

function PrinterSetup({ simulator, onSaved }: { simulator: boolean; onSaved: (device: Device) => void }) {
  const [adapter, setAdapter] = useState<Adapter | ''>('');
  const op = useWrite();
  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    if (!adapter || (adapter === 'simulator' && !simulator)) return;
    const form = e.currentTarget, data = new FormData(form);
    const name = String(data.get('name') || '').trim();
    const connection = adapter === 'p2s_lan' ? { serial: String(data.get('serial') || '').trim(), ...takeConnection(form, data) } : {};
    await op.run(async () => {
      if (!name) throw new OperatorError('Enter a printer label.');
      const device = await post<Device>('/printers', { name, adapter, ...connection });
      form.reset(); setAdapter(''); onSaved(device);
    });
  }
  return <form className="stack" autoComplete="off" onSubmit={e => void submit(e)}>
    <fieldset className="printer-fields stack" disabled={op.busy}>
      <div className="form-row"><label>Connection<select required value={adapter} onChange={e => { setAdapter(e.target.value as Adapter | ''); op.clear(); }}>
        <option value="">Choose a connection</option>{simulator && <option value="simulator">{typeName('simulator')}</option>}<option value="p2s_lan">{typeName('p2s_lan')}</option>
      </select></label><label>Printer label<input name="name" required maxLength={120} placeholder={adapter === 'simulator' ? 'Studio fixture' : 'Workshop P2S'}/></label></div>
      {adapter === 'simulator' && <p className="muted small">Runs locally with synthetic observations, controls and a still image. No hardware connection.</p>}
      {adapter === 'p2s_lan' && <><div className="notice">Passive observation only. Upload, start, job controls and live camera are not verified for physical P2S.</div>
        <label>Printer serial (confirmed on device)<input name="serial" required maxLength={64} pattern="[A-Za-z0-9_\-]{1,64}" spellCheck={false}/></label><ConnectionFields/></>}
      <div><button type="submit" disabled={!adapter || (adapter === 'simulator' && !simulator)}><Plus size={16}/> {op.busy ? 'Saving…' : 'Add printer'}</button></div>
    </fieldset>
    <PrinterError error={op.error}/>
  </form>;
}

function ConnectionEditor({ printer, refresh }: { printer: Device; refresh: Refresh }) {
  const op = useWrite();
  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const form = e.currentTarget, fields = takeConnection(form, new FormData(form));
    await op.run(async () => {
      await api(devicePath(printer.id) + '/connection', { method: 'PUT', body: { expectedRevision: printer.configurationRevision, ...fields } });
      form.reset(); await refresh();
    });
  }
  return <details className="details"><summary>Replace LAN address, verified pin and access code</summary>
    <form className="stack" autoComplete="off" onSubmit={e => void submit(e)}><fieldset className="stack printer-fields" disabled={op.busy || !printer.transportOwned}><ConnectionFields/>
      <div><button type="submit" className="secondary">Save new connection</button></div></fieldset><PrinterError error={op.error}/></form>
  </details>;
}

function ObservationPanel({ printer, fresh, refresh }: { printer: Device; fresh: boolean; refresh: Refresh }) {
  const { status, identity } = printer;
  const job = fresh ? status.job : null;
  const progress = job && active.has(status.execution) && typeof status.progress === 'number' ? Math.min(100, Math.max(0, status.progress)) : null;
  const temperature = (value: number | null) => fresh && value !== null ? `${mm(value)} °C` : '—';
  const connection = !fresh && status.connection === 'READY' ? 'Stale' : display(status.connection);
  return <section className="panel inset stack" aria-label="Printer observation">
    <div className="spread"><h2 className="panel-title"><Activity size={18}/> Observation</h2><button type="button" className="quiet" onClick={() => void refresh()}><RefreshCw size={15}/> Refresh status</button></div>
    <div className="button-row" aria-live="polite"><Chip tone={fresh ? 'accent' : 'warning'}>{connection}</Chip><Chip>{fresh ? display(status.execution) : 'Execution unknown'}</Chip><Chip>{fresh && identity.verified ? 'Identity verified' : 'Identity unverified'}</Chip></div>
    <p className="muted small">{identity.model}{identity.modelEvidence === 'configured' ? ' (configured model)' : ' fixture'} · firmware {identity.firmware || 'unknown'} · last sample {date(status.observedAt)}.</p>
    {!printer.transportOwned && <div className="notice warning">This Studio process does not own printer transport.</div>}
    {!fresh && <p className="muted small">No current observation. A missing or stale sample does not mean the printer is idle, stopped, or in cloud mode.</p>}
    {status.issue && <div className="notice warning"><code>{status.issue}</code></div>}
    {job && <div className="printer-line"><div className="mini-title">{job.confidence === 'verified' ? 'OBSERVED JOB' : 'JOB HINT · NOT A VERIFIED TARGET'}</div><code>{job.id}</code></div>}
    {progress !== null && <label>{mm(progress)}% reported{status.remainingMinutes !== null && ` · ${status.remainingMinutes} min remaining`}<progress max={100} value={progress}/></label>}
    <div className="metrics"><Metric name="BED">{temperature(status.temperatures.bedC)}</Metric><Metric name="NOZZLE">{temperature(status.temperatures.nozzleC)}</Metric><Metric name="FREE PRINTER SPACE">{fresh && status.freeBytes !== null ? size(status.freeBytes) : '—'}</Metric></div>
    <div className="button-row">{(['control', 'transfer', 'camera'] as const).map(channel => <Chip key={channel}>{channel} · {fresh ? status.health[channel] : 'unknown'}</Chip>)}</div>
    {printer.adapter === 'p2s_lan' && <ConnectionEditor printer={printer} refresh={refresh}/>}
  </section>;
}

const featureNames = { status: 'Status', inventory: 'AMS inventory', upload: 'Upload', start: 'Start', pause: 'Pause', resume: 'Resume', stop: 'Stop', camera: 'Camera', officialHandoff: 'Official tool handoff', offlineFirmware: 'Offline firmware' };
function CapabilityPanel({ printer }: { printer: Device }) {
  return <section className="panel inset stack" aria-label="Capabilities"><h2 className="panel-title"><ShieldCheck size={18}/> Capability evidence</h2>
    <p className="muted small">{printer.capabilities.adapterVersion} · {printer.adapter === 'p2s_lan' ? 'Passive LAN reports can be partial. Device commands remain gated.' : 'Support here is fixture evidence, not hardware compatibility.'}</p>
    <dl className="printer-features">{Object.entries(featureNames).map(([key, name]) => {
      const f = printer.capabilities.features[key];
      return <div key={key}><dt>{name}</dt><dd><Chip tone={f?.state === 'supported' ? 'accent' : ''}>{f?.state || 'unverified'}</Chip></dd></div>;
    })}</dl>
    <details className="details"><summary>Evidence notes</summary><ul className="printer-list">
      {[...new Set(Object.values(printer.capabilities.features).flatMap(f => f ? [f.evidence] : []))].map(note => <li key={note}>{note}</li>)}
    </ul></details>
  </section>;
}

function ColorSample({ color }: { color: string | null }) {
  const hex = color?.replace(/^#/, '');
  return hex && /^[a-f\d]{6}(?:[a-f\d]{2})?$/i.test(hex) ? <i className="printer-swatch" aria-hidden="true" style={{ backgroundColor: `#${hex.slice(0, 6)}` }}/> : null;
}

function InventoryPanel({ printer, fresh, canRecord, refresh }: { printer: Device; fresh: boolean; canRecord: boolean; refresh: Refresh }) {
  const { readiness: facts, inventory } = printer;
  return <section className="panel inset stack" aria-label="AMS inventory"><div className="spread"><h2 className="panel-title">AMS &amp; readiness</h2>
    <Chip tone={fresh && inventory.complete ? 'accent' : 'warning'}>{!fresh ? 'No fresh inventory' : inventory.complete ? `Complete · rev ${inventory.revision}` : 'Partial · not for mapping'}</Chip></div>
    <div className="metrics"><Metric name="INSTALLED NOZZLE">{fresh && facts.nozzleMm !== null ? `${mm(facts.nozzleMm)} mm` : 'Unknown'}</Metric><Metric name="BUILD PLATE">{fresh ? plateName(facts.plateType) : 'Unknown'}</Metric></div>
    {fresh && <p className="muted small">Nozzle: {facts.nozzleSource || 'unknown'} · Plate: {facts.plateSource || 'unknown'}. Idle does not mean the plate is clear.</p>}
    {fresh && inventory.trays.length > 0 ? <ul className="printer-trays">{inventory.trays.map(tray => {
      const spool = facts.spools.find(s => trayKey(s) === trayKey(tray));
      return <li key={trayKey(tray)}><span className="palette-line"><ColorSample color={tray.color}/><strong>{spool?.material || tray.material || 'Material unknown'}</strong></span><small>{trayLabel(tray)}</small>
        {spool && <small>Manually checked{spool.remainingGramsEstimate != null && ` · ~${mm(spool.remainingGramsEstimate)} g remaining`}</small>}</li>;
    })}</ul> : <p className="muted small">No current tray IDs to display.</p>}
    <details className="details"><summary>Record in-person readiness checks</summary>
      <ReadinessForm key={`${printer.configurationRevision}:${facts.revision}:${inventory.revision}`} printer={printer} enabled={canRecord} refresh={refresh}/>
    </details>
  </section>;
}

function ReadinessForm({ printer, enabled, refresh }: { printer: Device; enabled: boolean; refresh: Refresh }) {
  const op = useWrite();
  const { readiness: facts, inventory } = printer;
  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    if (!enabled) return;
    const form = e.currentTarget, data = new FormData(form);
    await op.run(async () => {
      const nozzle = String(data.get('nozzleMm') || ''), plateType = String(data.get('plateType') || '').trim();
      const spools = inventory.complete ? inventory.trays.flatMap((tray, i) => {
        const manualMaterial = normalized(String(data.get(`material-${i}`) || ''));
        const grams = String(data.get(`grams-${i}`) || '');
        if (!manualMaterial && !grams) return [];
        const material = normalized(tray.material) || manualMaterial;
        if (!material) throw new OperatorError('Enter the checked material before recording its weight estimate.');
        return [{ amsUnitId: tray.amsUnitId, trayId: tray.trayId, material, ...(grams ? { remainingGramsEstimate: Number(grams) } : {}) }];
      }) : [];
      await api(devicePath(printer.id) + '/readiness', { method: 'PUT', body: { expectedRevision: facts.revision, inventoryRevision: inventory.revision,
        physicallyChecked: true, ...(nozzle ? { nozzleMm: Number(nozzle) } : {}), ...(plateType ? { plateType } : {}), spools } });
      form.reset(); await refresh();
    });
  }
  return <form className="stack" onSubmit={e => void submit(e)}><p className="muted small">Record missing facts only after checking them. This cannot override telemetry or enable physical P2S commands.{!enabled && ' Wait for a fresh idle observation with no unresolved commands or holds.'}</p>
    <fieldset className="stack printer-fields" disabled={!enabled || op.busy}>
      <div className="form-row"><label>Checked nozzle (mm)<input name="nozzleMm" type="number" step="0.01" min="0.01" max="2" disabled={facts.nozzleSource === 'observed'} defaultValue={facts.nozzleMm ?? ''}/></label>
        <label>Checked plate type (profile ID)<input name="plateType" maxLength={96} pattern="[A-Za-z0-9_.:\-]{1,96}" disabled={facts.plateSource === 'observed'} defaultValue={facts.plateType ?? ''}/></label></div>
      {inventory.complete && inventory.trays.map((tray, i) => {
        const spool = facts.spools.find(s => trayKey(s) === trayKey(tray));
        return <fieldset className="form-row" key={trayKey(tray)}><legend>{trayLabel(tray)}</legend><label>Material<input maxLength={24} name={`material-${i}`} pattern="[A-Za-z0-9 _+\-]{1,24}" disabled={!!tray.material} defaultValue={tray.material || spool?.material || ''}/></label><label>Remaining grams (estimate)<input name={`grams-${i}`} type="number" min="0" max="10000" step="any" defaultValue={spool?.remainingGramsEstimate ?? ''}/></label></fieldset>;
      })}
      <label className="check"><input type="checkbox" required/> I checked these facts on the selected printer or simulator fixture.</label>
      <div><button type="submit" className="secondary">Save checked facts</button></div>
    </fieldset><PrinterError error={op.error}/>
  </form>;
}

function CameraPanel({ printer, simulator, fresh, now }: { printer: Device; simulator: boolean; fresh: boolean; now: number }) {
  const op = useWrite();
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [imageFailed, setImageFailed] = useState(false);
  const allowed = simulator && fresh && supported(printer, 'camera') && printer.status.health.camera === 'ready';
  const expired = snapshot && now >= Date.parse(snapshot.expiresAt);
  return <section className="panel inset stack" aria-label="Camera"><h2 className="panel-title"><Camera size={18}/> Camera</h2>
    {printer.adapter === 'p2s_lan' ? <p className="muted small">Live P2S camera is unverified. Studio does not expose a camera stream or device URL.</p> : <>
      <p className="muted small">Authorized simulator still image, not video. Camera availability does not affect job controls.</p>
      {allowed && snapshot && !expired && !imageFailed && <figure className="printer-camera"><img src={snapshot.snapshotUrl} alt="Synthetic simulator bed snapshot" onError={() => setImageFailed(true)}/><figcaption className="muted small">Session expires {date(snapshot.expiresAt)}.</figcaption></figure>}
      {expired ? <p className="muted small">The snapshot session expired.</p> : imageFailed && <div className="notice warning">The snapshot could not be loaded.</div>}
      <div><button type="button" className="secondary" disabled={!allowed || op.busy} onClick={() => void op.run(async () => {
        setSnapshot(null); setImageFailed(false);
        const path = `${devicePath(printer.id)}/camera-session`;
        const next = await post<Snapshot>(path);
        if (next.kind !== 'simulator-snapshot' || !/^[A-Za-z\d_-]+$/.test(next.id) || next.snapshotUrl !== `${prefix}${path}/${route(next.id)}` || !Number.isFinite(Date.parse(next.expiresAt))) throw new OperatorError('The service did not return a valid simulator snapshot.');
        setSnapshot(next);
      })}>Request fixture snapshot</button></div>
      {!allowed && <small>Waiting for an enabled simulator and a fresh camera channel.</small>}
    </>}
    <PrinterError error={op.error}/>
  </section>;
}

type QueueSliceBinding = Schemas['QueuedSliceBinding'];

function SliceCard({ slice, printer, enabled, onPrepared, refresh, fromQueueReview }: { slice: SliceResult; printer: Device; enabled: boolean;
  onPrepared: (id: string) => void; refresh: Refresh; fromQueueReview?: QueueSliceBinding }) {
  const card = useRef<HTMLElement>(null);
  const op = useWrite();
  const [choices, setChoices] = useState<Record<string, string>>({});
  const { inventory, readiness } = printer;
  const available = inventory.trays.map(tray => ({ ...tray, effectiveMaterial: normalized(readiness.spools.find(spool => trayKey(spool) === trayKey(tray))?.material || tray.material) }));
  const used = slice.filaments.filter(f => f.used);
  const mapping = used.flatMap(f => {
    const tray = available.find(t => trayKey(t) === choices[f.projectFilamentId] && t.effectiveMaterial === normalized(f.material));
    return tray ? [{ projectFilamentId: f.projectFilamentId, material: normalized(f.material), amsUnitId: tray.amsUnitId, trayId: tray.trayId, inventoryRevision: inventory.revision }] : [];
  });
  return <section className="panel inset stack" aria-label="Sliced file review" ref={card}>
    <div className="spread"><h2 className="panel-title"><ListChecks size={18}/> Sliced file</h2><Chip>Project revision {slice.revision}</Chip></div>
    <div className="printer-line"><strong>{slice.filename}</strong><p className="muted small">Project plate {slice.projectPlate} · archive plate {slice.plate} · {slice.profile.label} · {slice.engine.id} {slice.engine.version}</p>
      <p className="muted small">Profile assumes {mm(slice.profile.nozzleMm)} mm nozzle · {plateName(slice.profile.plateType)}.</p><span className="muted small">File SHA-256</span> <code>{slice.artifactSha256}</code></div>
    <div className="metrics"><Metric name="ESTIMATED TIME">{duration(slice.summary.estimatedSeconds)}</Metric><Metric name="ESTIMATED MATERIAL">{typeof slice.summary.estimatedGrams === 'number' ? `${mm(slice.summary.estimatedGrams)} g` : 'Unknown'}</Metric><Metric name="LAYERS">{slice.summary.layerCount}</Metric></div>
    <div className="button-row"><a className="button secondary" href={assetUrl(slice.assetId)} download><Download size={16}/> Download sliced archive</a></div>
    {printer.adapter === 'p2s_lan' ? <div className="notice">Open the downloaded archive manually in a compatible official tool. Studio cannot send it to a physical P2S.</div> : <>
      <div className="mini-title">MAP USED LOGICAL FILAMENTS</div>
      <p className="muted small">Select a compatible observed AMS tray for every used filament. Unused entries stay unmapped. External spools are not supported.</p>
      {!enabled && <div className="notice warning">Mapping requires an enabled simulator, fresh verified observation, and complete AMS inventory.</div>}
      <fieldset className="printer-fields stack" disabled={!enabled || op.busy}>
        {slice.filaments.map((filament, i) => {
          const compatible = available.filter(t => t.effectiveMaterial === normalized(filament.material));
          return filament.used ? <label key={filament.projectFilamentId}><span className="palette-line"><ColorSample color={filament.color || null}/> Filament {i + 1} · {filament.material} <small>({filament.projectFilamentId})</small></span>
            <select value={choices[filament.projectFilamentId] || ''} onChange={e => setChoices(prev => ({ ...prev, [filament.projectFilamentId]: e.target.value }))}>
              <option value="">{compatible.length ? 'Choose AMS tray' : 'No compatible tray observed'}</option>{compatible.map(tray => <option key={trayKey(tray)} value={trayKey(tray)}>{trayLabel(tray)} · {tray.effectiveMaterial}</option>)}
            </select></label> : <p className="muted small" key={filament.projectFilamentId}>Filament {i + 1} · {filament.material} · unused</p>;
        })}
        <div><button type="button" className="secondary" disabled={!used.length || mapping.length !== used.length} onClick={() => void op.run(async () => {
          if (!enabled || !sampleFresh(printer, Date.now())) throw new OperatorError('Refresh the AMS inventory before preparing this file.');
          const intent = await post<Intent>('/print-intents', { printerId: printer.id, sliceArtifactId: slice.id, mapping,
            options: { useAms: true }, ...(fromQueueReview && { fromQueueReview }) });
          setChoices({}); await refresh();
          if (card.current) onPrepared(intent.id);
        })}>Prepare &amp; add to queue</button></div>
      </fieldset>
    </>}
    <PrinterError error={op.error}/>
  </section>;
}

const queuedSliceKey = (intent: Intent) => `${intent.id}:${intent.fingerprint}`;
const mappingKey = (slice: SliceResult, printer: Device, verified: boolean) => JSON.stringify([slice.id, slice.artifactSha256,
  printer.configurationRevision, printer.inventory.revision, printer.readiness.revision, verified]);

function boundQueueSlice(reply: Schemas['QueuedSliceReview'] | undefined, intent: Intent, printerId: string): SliceResult | null {
  const p = intent.prepared;
  const slice = reply?.slice as (Partial<SliceResult> & { scope?: unknown }) | null | undefined;
  if (!slice || slice.scope !== 'local-slice-review' || reply?.intentId !== intent.id
    || reply.intentFingerprint !== intent.fingerprint || reply.printerId !== printerId
    || p.printerId !== printerId || !Number.isSafeInteger(slice.revision) || slice.revision !== p.projectRevision
    || slice.projectId !== p.projectId || slice.id !== p.sliceArtifactId || slice.assetId !== p.assetId
    || !/^[a-f0-9]{64}$/.test(slice.artifactSha256 || '') || slice.artifactSha256 !== p.artifactSha256
    || slice.projectPlate !== p.projectPlate || typeof slice.projectPlate !== 'string' || slice.plate !== p.plate
    || !Number.isSafeInteger(slice.plate) || !/^[a-f0-9]{32}$/.test(slice.previewAssetId || '')
    || !/^[a-f0-9]{64}$/.test(slice.provenance?.previewSha256 || '') || typeof slice.filename !== 'string'
    || typeof slice.profile?.label !== 'string' || slice.profile.label !== p.profile.label
    || slice.profile.id !== p.profile.id || slice.profile.profileHash !== p.profile.profileHash
    || slice.profile.nozzleMm !== p.nozzleMm || slice.profile.plateType !== p.plateType
    || typeof p.engine !== 'object' || !p.engine || typeof slice.engine?.id !== 'string' || slice.engine.id !== p.engine.id
    || typeof slice.engine.version !== 'string' || slice.engine.version !== p.engine.version || slice.engine.variant !== p.engine.variant
    || slice.engine.recipe !== p.engine.recipe || slice.engine.runner !== p.engine.runner
    || !Number.isSafeInteger(slice.summary?.layerCount) || !slice.summary || slice.summary.layerCount < 1
    || !Array.isArray(slice.summary.envelopeMm) || slice.summary.envelopeMm.length !== 3
    || !slice.summary.envelopeMm.every(n => Number.isFinite(n) && n > 0)
    || !Array.isArray(slice.filaments) || slice.filaments.length !== p.filaments.length || !slice.filaments.every((f, index) =>
      f && f.index === index && f.projectFilamentId === p.filaments[index].projectFilamentId
      && typeof f.material === 'string' && normalized(f.material) === p.filaments[index].material && f.used === p.filaments[index].used)) return null;
  return slice as SliceResult;
}

function QueuedSlice({ intent, printer, enabled, onPrepared, refresh }: { intent: Intent; printer: Device; enabled: boolean; onPrepared: (id: string) => void; refresh: Refresh }) {
  const detail = useQuery({ queryKey: ['queued-slice', printer.id, intent.id, intent.fingerprint],
    refetchOnMount: 'always', refetchOnWindowFocus: false, refetchOnReconnect: false,
    queryFn: ({ signal }) => api<Schemas['QueuedSliceReview']>(`${intentPath(intent.id)}/slice`, { signal }) });
  if (detail.isFetching || (!detail.isFetchedAfterMount && !detail.isError)) return <Loading text="Opening the exact saved slice…"/>;
  const slice = boundQueueSlice(detail.data, intent, printer.id);
  if (detail.isError || !slice) return <><PrinterError error={detail.error || new OperatorError('The saved slice did not match this queued intent.')}/>
    <div><button type="button" className="quiet" onClick={() => void detail.refetch()}>Retry saved slice read</button></div></>;
  const binding = { intentId: intent.id, intentFingerprint: intent.fingerprint, previewAssetId: slice.previewAssetId,
    previewSha256: slice.provenance!.previewSha256 };
  return <QueuedSliceContent key={`${slice.id}:${binding.previewAssetId}:${binding.previewSha256}`} slice={slice} printer={printer}
    binding={binding} enabled={enabled} onPrepared={onPrepared} refresh={refresh}/>;
}

function QueuedSliceContent({ slice, printer, enabled, onPrepared, refresh, binding }: { slice: SliceResult; printer: Device; enabled: boolean;
  onPrepared: (id: string) => void; refresh: Refresh; binding: QueueSliceBinding }) {
  const [mapping, setMapping] = useState(false);
  const mappingPanel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (mapping) { mappingPanel.current?.focus({ preventScroll: true }); mappingPanel.current?.scrollIntoView({ block: 'start' }); }
  }, [mapping]);
  return mapping ? <div ref={mappingPanel} tabIndex={-1} className="stack">
    <SliceCard key={mappingKey(slice, printer, enabled)} slice={slice} printer={printer} enabled={enabled}
      onPrepared={onPrepared} refresh={refresh} fromQueueReview={binding}/>
  </div> : <SlicePreview slice={slice} printLabel={printer.adapter === 'simulator' ? 'Review current AMS mapping' : 'Review archive for manual handoff'}
    onPrint={() => setMapping(true)}/>;
}

type PendingControl = { kind: 'control'; jobId: string; action: Control; execution: string; priorActions: string[] };
type PendingRequest = { key: string; receiptId?: string } & ({ kind: 'start'; intentId: string; waitUntil: number } | PendingControl);

function relatedControl(pending: PendingControl, history?: PrintHistory) {
  return history?.actions.find(action => action.jobId === pending.jobId && action.action === pending.action
    && action.expectedExecution === pending.execution && !pending.priorActions.includes(action.id));
}

function pendingRequest(storageKey: string): PendingRequest | null {
  const stored = window.localStorage.getItem(storageKey);
  if (!stored) return null;
  const value = JSON.parse(stored) as PendingRequest;
  if (typeof value?.key !== 'string' || (value.kind === 'start' ? !value.intentId || !Number.isFinite(value.waitUntil)
    : value.kind !== 'control' || !value.jobId || !value.execution || !Array.isArray(value.priorActions) || !['pause', 'resume', 'stop'].includes(value.action))) throw new Error('Invalid receipt guard');
  return value;
}

function readGuard(storageKey: string) {
  try { return { pending: pendingRequest(storageKey), blocked: false }; } catch { return { pending: null, blocked: true }; }
}

function useDispatchGuard(printerId: string) {
  const storageKey = `studio.printer-receipt.v1.${printerId}`;
  const [guard, setGuard] = useState(() => readGuard(storageKey));
  useEffect(() => {
    const sync = (event: StorageEvent) => { if (event.key === storageKey || event.key === null) setGuard(readGuard(storageKey)); };
    window.addEventListener('storage', sync);
    return () => window.removeEventListener('storage', sync);
  }, [storageKey]);
  function persist(value: PendingRequest) {
    window.localStorage.setItem(storageKey, JSON.stringify(value));
    setGuard({ pending: value, blocked: false });
  }
  function clear(key: string) {
    try {
      if (pendingRequest(storageKey)?.key === key) window.localStorage.removeItem(storageKey);
      setGuard(readGuard(storageKey));
    } catch { setGuard({ pending: null, blocked: true }); }
  }
  async function send(request: PendingRequest, write: (key: string) => Promise<{ id: string }>) {
    // Journal the idempotency key and target before the one explicit HTTP send. Never store the preflight token.
    try {
      if (pendingRequest(storageKey)) throw new OperatorError('Review the previous request before sending another command.');
      persist(request);
    } catch (error) {
      setGuard(error instanceof OperatorError ? readGuard(storageKey) : { pending: null, blocked: true });
      if (error instanceof OperatorError) throw error;
      throw new OperatorError('Could not save a local receipt guard. No command was requested.');
    }
    try {
      const receipt = await write(request.key);
      if (!receipt?.id) throw new OperatorError('No receipt ID was returned. Check the local ledger; do not repeat the command.');
      if (pendingRequest(storageKey)?.key === request.key) persist({ ...request, receiptId: receipt.id });
    } catch (error) {
      // Only discard on a definite rejection, not a network failure, 5xx, or an existing attempt.
      if (error instanceof StudioError && [400, 401, 403, 404, 409, 422].includes(error.status) && !['NETWORK_ERROR', 'INTENT_ALREADY_SUBMITTED', 'IDEMPOTENCY_KEY_CONFLICT'].includes(error.info.code)) clear(request.key);
      throw error;
    }
  }
  return { ...guard, send, clear };
}

function ReceiptReview({ pending, printer, history, fresh, now, refresh, clear }: { pending: PendingRequest; printer: Device; history?: PrintHistory; fresh: boolean; now: number; refresh: Refresh; clear: (key: string) => void }) {
  const op = useWrite();
  const [checked, setChecked] = useState(false);
  const related = pending.kind === 'control' ? relatedControl(pending, history) : undefined;
  const canCheck = fresh && !pending.receiptId && (pending.kind === 'start' ? now >= pending.waitUntil : (related && !controlPending(related))
    || printer.status.job?.id !== pending.jobId || printer.status.execution !== pending.execution);
  return <section className="panel inset stack" aria-label="Request receipt">
    <h2 className="panel-title">{pending.receiptId ? 'Request recorded; waiting for the local ledger' : 'Request receipt not confirmed'}</h2>
    <p className="muted small">{pending.kind === 'start' ? `Start for intent ${pending.intentId}` : `${display(pending.action)} for job ${pending.jobId}`}. Studio will not resend it. Check the ledger and the current job before taking another action.</p>
    <div><button className="secondary" type="button" onClick={() => void refresh()}><RefreshCw size={15}/> Refresh ledger</button></div>
    {!pending.receiptId && <small>{pending.kind === 'start' ? 'If no attempt appears, wait for the original approval to expire. Studio can then check that the intent is still queued.'
      : related ? 'A related action is in the local ledger. Inspect and resolve it there; it does not prove this browser received a reply.'
        : 'If no action record appears, wait for a verified change of job or execution. This still does not prove the original control took effect.'}</small>}
    {canCheck && <><Check checked={checked} set={setChecked} disabled={op.busy}>I checked the selected printer, target and plate. Clear only this browser’s receipt guard if the service checks pass.</Check>
      <div><button className="secondary" type="button" disabled={!checked || op.busy} onClick={() => void op.run(async () => {
        const latest = await api<Device>(devicePath(printer.id));
        if (!sampleFresh(latest, Date.now()) || !latest.identity.verified || latest.status.execution === 'UNKNOWN') throw new OperatorError('Wait for a fresh, verified observation before reviewing the missing receipt.');
        if (pending.kind === 'start') {
          const intent = await api<Intent>(intentPath(pending.intentId));
          if (Date.now() < pending.waitUntil || !idle(latest) || intent.prepared.printerId !== printer.id || intent.queuePosition === null) throw new OperatorError('Could not verify that the original approval expired and the intent is still queued. Check the ledger.');
        } else {
          const action = relatedControl(pending, await api<PrintHistory>(`${devicePath(printer.id)}/history?limit=50`));
          const job = latest.status.job;
          const changed = (!job || job.confidence === 'verified') && (job?.id !== pending.jobId || latest.status.execution !== pending.execution);
          if (!(action && !controlPending(action)) && !changed) throw new OperatorError('No related action has been settled and no verified job change was found. Do not repeat the control.');
        }
        await refresh(); clear(pending.key);
      })}>Check and clear local guard</button></div>
    </>}
    <PrinterError error={op.error}/>
  </section>;
}

const reasonLabels: Record<string, string> = {
  PRINTER_RESTORE_HOLD: 'Restore hold', PRINTER_MAINTENANCE_HOLD: 'Maintenance hold', PRINTER_START_UNRESOLVED: 'A start needs an observation or reconciliation',
  PRINTER_SUBMISSION_BUSY: 'An accepted submission is in flight', PRINTER_CONTROL_UNRESOLVED: 'A job action is unresolved', PRINTER_BUSY: 'An active or paused job is present',
  PRINTER_STATUS_STALE: 'No fresh observation', PRINTER_IDENTITY_UNVERIFIED: 'Identity unverified', PRINTER_EXECUTION_UNKNOWN: 'Execution unknown',
  PRINTER_CAPABILITY_UNVERIFIED: 'Start capability unverified', PRINTER_TRANSPORT_NOT_OWNED: 'Transport not owned',
};

function QueuePanel({ printer, queue, error, selected, choose, refresh }: { printer: Device; queue?: Queue; error: unknown; selected: string; choose: (id: string) => void; refresh: Refresh }) {
  const op = useWrite();
  function change(index: number, move: -1 | 0 | 1) {
    if (!queue || error) return;
    const ids = queue.items.map(intent => intent.id);
    if (move === 0) ids.splice(index, 1);
    else [ids[index], ids[index + move]] = [ids[index + move], ids[index]];
    void op.run(async () => {
      try { await api(`${devicePath(printer.id)}/queue`, { method: 'PUT', body: { expectedVersion: queue.version, intentIds: ids } }); }
      finally { await refresh(); }
    });
  }
  return <section className="panel inset stack" aria-label="Print queue">
    <div className="spread"><h2 className="panel-title"><ListOrdered size={18}/> Print queue</h2><Chip>Manual start only</Chip></div>
    <p className="muted small">Order is local. Nothing starts just because it’s next in line. Removing an item does not delete the reviewed file.</p>
    {queue?.holdReasons.map(reason => <div key={reason} className="notice warning">{reasonLabels[reason] || display(reason)}</div>)}
    {queue ? queue.items.length ? <ol className="printer-list">{queue.items.map((intent, i) => <li key={intent.id} className="timeline-row printer-line">
      <div><strong>{i + 1}. Plate {intent.prepared.projectPlate || intent.prepared.plate} · revision {intent.prepared.projectRevision}</strong><small>{intent.prepared.profile.label || intent.prepared.profile.id || 'Stored slice profile'} · {intent.retryOf ? 'Linked retry · ' : ''}{date(intent.createdAt)}</small></div>
      <div className="button-row">
        <button type="button" className="secondary" aria-pressed={selected === intent.id} onClick={() => choose(intent.id)}>Review</button>
        <button type="button" className="icon" aria-label={`Move queue item ${i + 1} up`} disabled={!!error || !printer.transportOwned || op.busy || i === 0} onClick={() => change(i, -1)}><ArrowUp size={16}/></button>
        <button type="button" className="icon" aria-label={`Move queue item ${i + 1} down`} disabled={!!error || !printer.transportOwned || op.busy || i === queue.items.length - 1} onClick={() => change(i, 1)}><ArrowDown size={16}/></button>
        <button type="button" className="quiet" disabled={!!error || !printer.transportOwned || op.busy} onClick={() => change(i, 0)}>Remove</button>
      </div>
    </li>)}</ol> : <p className="muted small">No prepared prints in the queue.</p> : !error && <Loading text="Reading queue…"/>}
    <PrinterError error={op.error || error}/>
  </section>;
}

function IntentReview({ intent, printer, enabled, now, busy, dispatch, refresh }: { intent: Intent; printer: Device; enabled: boolean; now: number; busy: boolean; dispatch: (intent: Intent, token: string, expires: number) => void; refresh: Refresh }) {
  const { prepared } = intent;
  const outdated = prepared.mapping.some(entry => entry && entry.inventoryRevision !== printer.inventory.revision);
  const plateMismatch = printer.readiness.plateType && printer.readiness.plateType !== prepared.plateType;
  const nozzleMismatch = printer.readiness.nozzleMm !== null && printer.readiness.nozzleMm !== prepared.nozzleMm;
  // Receipt and progress polling must not reset an approval; meaningful safety evidence changes must.
  const key = JSON.stringify([intent.id, intent.fingerprint, enabled, printer.configurationRevision, printer.identity.firmware, printer.readiness.revision, printer.inventory.revision,
    printer.readiness.nozzleMm, printer.readiness.plateType, printer.inventory.complete, printer.status.connection, printer.status.execution, printer.status.job?.id,
    printer.capabilities.adapterVersion, printer.status.health.control, printer.status.health.transfer]);
  return <>
    <div className="printer-line"><strong>Project plate {prepared.projectPlate || prepared.plate} · revision {prepared.projectRevision}</strong>
      <p className="small muted">Archive plate {prepared.plate} · {prepared.profile.label || prepared.profile.id || 'Stored profile'} · {typeof prepared.engine === 'string' ? prepared.engine : `${prepared.engine.id} ${prepared.engine.version}`}</p>
      <p className="small muted">Assumes {mm(prepared.nozzleMm)} mm nozzle · {plateName(prepared.plateType)}.</p><span className="muted small">File SHA-256</span> <code>{prepared.artifactSha256}</code></div>
    <ul className="printer-list small">{prepared.filaments.map((filament, i) => {
      const mapped = prepared.mapping[i];
      return <li key={filament.projectFilamentId}>Filament {i + 1} · {filament.material} → {mapped ? trayLabel(mapped) : 'unused'}</li>;
    })}</ul>
    <div><a className="button secondary" href={assetUrl(prepared.assetId)} download><Download size={16}/> Download reviewed file</a></div>
    {outdated && <div className="notice warning">The AMS revision changed. Prepare a new intent with the current tray mapping.</div>}
    {(plateMismatch || nozzleMismatch) && <div className="notice warning">Installed configuration differs from the slice.{plateMismatch && ` Plate profile: ${prepared.plateType}; printer: ${printer.readiness.plateType}.`}{nozzleMismatch && ` Nozzle: ${mm(prepared.nozzleMm)} mm in the slice; ${mm(printer.readiness.nozzleMm ?? undefined)} mm on the printer.`}</div>}
    <Approval key={key} intent={intent} enabled={enabled && !outdated} now={now} busy={busy} dispatch={dispatch} refresh={refresh}/>
  </>;
}

function Approval({ intent, enabled, now, busy, dispatch, refresh }: { intent: Intent; enabled: boolean; now: number; busy: boolean; dispatch: (intent: Intent, token: string, expires: number) => void; refresh: Refresh }) {
  const op = useWrite();
  const [plate, setPlate] = useState(false);
  const [materials, setMaterials] = useState(false);
  const [review, setReview] = useState<{ result: Preflight; expires: number } | null>(null);
  const expires = review?.expires ?? 0;
  const remaining = Math.max(0, Math.ceil((expires - now) / 1000));
  const token = review?.result.ready ? review.result.preflightToken : null;
  return <>
    <fieldset disabled={!enabled || busy || op.busy}><legend>Readiness acknowledgement</legend>
      <Check checked={plate} set={value => { setPlate(value); setReview(null); }}>I checked that the build plate is clear.</Check>
      <Check checked={materials} set={value => { setMaterials(value); setReview(null); }}>I checked the mapped trays and materials on this simulator fixture.</Check>
    </fieldset>
    {!enabled && <p className="muted small">Start review needs current simulator capability, fresh idle status, current mapping, and no holds or unresolved commands.</p>}
    <div className="button-row"><button className="secondary" type="button" disabled={!enabled || !plate || !materials || op.busy || busy} onClick={() => void op.run(async () => {
      setReview(null);
      const started = Date.now();
      const result = await post<Preflight>(`${intentPath(intent.id)}/preflight`, { plateClear: true, materialsChecked: true });
      const expiry = Date.parse(result.expiresAt || '');
      if (result.intentFingerprint !== intent.fingerprint || (result.ready && (!/^[\w-]{43}$/.test(result.preflightToken || '') || !Number.isFinite(expiry)))) throw new OperatorError('The approval did not match this reviewed intent.');
      setReview({ result, expires: result.ready ? Math.min(expiry, started + 60_000) : 0 });
      await refresh();
    })}>{op.busy ? 'Checking…' : 'Run preflight'}</button>
      <button type="button" disabled={!enabled || !plate || !materials || !token || !remaining || op.busy || busy} onClick={() => {
        if (!enabled || !token || Date.now() >= expires || !plate || !materials || op.busy || busy) return;
        setReview(null); setPlate(false); setMaterials(false);
        dispatch(intent, token, expires);
      }}><Printer size={16}/> Start simulated print</button>
    </div>
    {token && <p className="small"><span role="status">{remaining ? 'Ready for explicit start' : 'Preflight expired. Run it again before starting.'}</span>{!!remaining && <> · <time dateTime={review?.result.expiresAt || undefined}>{remaining} s left</time></>}</p>}
    {review?.result.findings.map(f => <div className="notice warning" role="status" key={f.code}><div>{f.message}
      <small>{f.code}</small><ErrorNextStep action={f.nextAction}/></div></div>)}
    <PrinterError error={op.error}/>
  </>;
}

function Controls({ printer, enabled, busy, dispatch }: { printer: Device; enabled: boolean; busy: boolean; dispatch: (request: ControlRequest) => void }) {
  const [choice, setChoice] = useState<ControlRequest | null>(null);
  const { job, execution } = printer.status;
  const target = job?.confidence === 'verified' && job.execution === execution && activeExecution(execution)
    ? { jobId: job.id, expectedExecution: execution } : null;
  const allowed = (action: Control) => enabled && !!target && supported(printer, action) && (action === 'stop' || (action === 'pause' ? execution === 'PRINTING' : execution === 'PAUSED'));
  return <section className="panel inset stack" aria-label="Job controls"><h2 className="panel-title">Targeted job controls</h2>
    <p className="muted small">{printer.adapter === 'p2s_lan' ? 'Pause, resume and stop are not verified for physical P2S LAN.' : enabled && target ? <>Target <code>{target.jobId}</code> · {display(execution)}. A request is not an observed result.</> : 'Requires a fresh, verified simulator job, a ready control channel, and no holds or unresolved command.'}</p>
    <div className="button-row">{(['pause', 'resume', 'stop'] as const).map(action => <button type="button" key={action} disabled={!allowed(action) || busy} className="secondary" onClick={() => { if (target && allowed(action) && !busy) setChoice({ action, ...target }); }}>{display(action)}</button>)}</div>
    {choice && target?.jobId === choice.jobId && target.expectedExecution === choice.expectedExecution && allowed(choice.action) &&
      <div className="notice warning printer-confirm"><div><strong>{display(choice.action)} this job?</strong><br/><code>{choice.jobId}</code> · {display(choice.expectedExecution)}. The service will recheck this job and state before dispatch.</div>
        <div className="button-row"><button type="button" className={choice.action === 'stop' ? 'danger' : 'secondary'} disabled={busy} onClick={() => { setChoice(null); dispatch(choice); }}>Request {choice.action}</button><button type="button" className="quiet" onClick={() => setChoice(null)}>Cancel</button></div></div>}
  </section>;
}

function AttemptReview({ attempt, latest, resolvable, refresh, choose }: { attempt: Attempt; latest: boolean; resolvable: boolean; refresh: Refresh; choose: (id: string) => void }) {
  const op = useWrite();
  const [checked, setChecked] = useState(false);
  const pending = startPending(attempt);
  const unknown = !attempt.observedExecution && ['START_UNKNOWN', 'START_ACCEPTED'].includes(attempt.state);
  const mayPrepare = unknown || ['ABORTED', 'RESOLVED_NO_MATCH'].includes(attempt.state);
  function resolve(decision: 'observe' | 'confirmNotStarted' | 'prepareRetry') {
    if (decision !== 'observe' && (!checked || !resolvable)) return;
    void op.run(async () => {
      const result = await post<{ attempt: Attempt; retryIntent?: Intent | null }>(`/attempts/${route(attempt.id)}/reconcile`, { decision, ...(decision !== 'observe' ? { confirmedPrinterAndPlateChecked: true } : {}) });
      setChecked(false); await refresh();
      if (result.retryIntent?.queuePosition != null) choose(result.retryIntent.id);
    });
  }
  return <details className="details printer-record" open={latest || pending}>
    <summary><Chip tone={pending ? 'warning' : ''}>{display(attempt.state)}</Chip> Start attempt <code>{attempt.id}</code></summary>
    <div className="stack"><div className="button-row"><Chip>Command · {display(attempt.commandOutcome)}</Chip><Chip>Execution · {display(attempt.observedExecution)}</Chip></div>
      <p className="muted small">{attempt.observedJobId ? `Matched job ${attempt.observedJobId}. ` : 'No verified job match. '}{attempt.uploadReceipt && `Verified upload ${size(attempt.uploadReceipt.size)}. `}Dispatch deadline {date(attempt.dispatchDeadline)}.</p>
      {attempt.startMayHaveBeenSentAt && <small>Start may have been sent at {date(attempt.startMayHaveBeenSentAt)}.</small>}
      {attempt.resolution && <small>{attempt.resolution.kind === 'matchingObservation' ? 'Matched observation' : 'Owner reported no matching job'} · {date(attempt.resolution.observedAt)}.</small>}
      {attempt.issue && <code>{attempt.issue}</code>}
      {pending && <p className="muted small">An acknowledgment, upload or replacement job does not prove this print started. No automatic replay.</p>}
      {mayPrepare && <Check checked={checked} set={setChecked} disabled={!resolvable || op.busy}>I inspected the printer and plate and found no running or completed print matching this attempt.</Check>}
      {(pending || mayPrepare) && <div className="button-row">{pending && <button type="button" className="secondary" disabled={op.busy} onClick={() => resolve('observe')}>Read current evidence</button>}
        {unknown && <button type="button" className="secondary" disabled={!resolvable || !checked || op.busy} onClick={() => resolve('confirmNotStarted')}>Record no matching print</button>}
        {mayPrepare && <button type="button" className="secondary" disabled={!resolvable || !checked || op.busy} onClick={() => resolve('prepareRetry')}>Prepare linked retry</button>}
      </div>}
      {mayPrepare && <small>A retry is only a queued intent. It needs a current mapping, new preflight and explicit start.</small>}
      <PrinterError error={op.error}/>
    </div>
  </details>;
}

function ActionReview({ action, latest, resolvable, now, refresh }: { action: JobAction; latest: boolean; resolvable: boolean; now: number; refresh: Refresh }) {
  const op = useWrite();
  const [checked, setChecked] = useState(false);
  const pending = controlPending(action);
  const canReconcile = pending && (action.commandOutcome === 'UNKNOWN' || (action.commandOutcome === 'ACKNOWLEDGED' && (now >= Date.parse(action.dispatchDeadline) || !!action.issue)));
  const effect = action.observedEffect === 'OWNER_RESOLVED' ? 'Owner reviewed; effect not observed' : display(action.observedEffect);
  return <details className="details printer-record" open={latest || pending}>
    <summary><Chip tone={pending ? 'warning' : ''}>{display(action.phase)}</Chip> {display(action.action)} · Job <code>{action.jobId}</code></summary>
    <div className="stack"><div className="button-row"><Chip>Command · {display(action.commandOutcome)}</Chip><Chip>Effect · {effect}</Chip></div>
      <small>Expected state: {display(action.expectedExecution)} · dispatch deadline {date(action.dispatchDeadline)}.</small>
      {action.issue && <code>{action.issue}</code>}
      {pending && <p className="muted small">A reply or lost connection does not prove this job changed state. An old request is never replayed against another job.</p>}
      {canReconcile && <><Check checked={checked} set={setChecked} disabled={!resolvable || op.busy}>I checked the originally targeted job and current printer state.</Check>
        <div><button type="button" className="secondary" disabled={!checked || !resolvable || op.busy} onClick={() => void op.run(async () => {
          await post(`/job-actions/${route(action.id)}/reconcile`, { confirmedTargetAndPrinterChecked: true }); setChecked(false); await refresh();
        })}>Record target inspection</button></div></>}
      <PrinterError error={op.error}/>
    </div>
  </details>;
}

function ResultForm({ job, printer, refresh }: { job: ObservedJob; printer: Device; refresh: Refresh }) {
  const op = useWrite();
  const [result, setResult] = useState<Result | ''>(job.userResult || '');
  return <form className="stack" onSubmit={e => {
    e.preventDefault(); if (!result || !terminal.has(job.observedExecution)) return;
    void op.run(async () => { await post(`${devicePath(printer.id)}/history/${route(job.jobId)}/result`, { result }); await refresh(); });
  }}><div className="printer-result"><label>My print result<select value={result} onChange={e => setResult(e.target.value as Result | '')}>
    <option value="">Not recorded</option><option value="successful">Successful</option><option value="failed">Failed</option><option value="needs_improvement">Needs improvement</option>
  </select></label><button type="submit" className="secondary" disabled={!result || result === job.userResult || op.busy || !printer.transportOwned}>Save result</button></div>
    <PrinterError error={op.error}/>
  </form>;
}

function HistoryPanel({ printer, history, error, current, now, refresh, choose }: { printer: Device; history?: PrintHistory; error: unknown; current: boolean; now: number; refresh: Refresh; choose: (id: string) => void }) {
  return <section className="panel inset stack" aria-label="Local print history">
    <h2 className="panel-title"><History size={18}/> Local print history</h2><p className="muted small">Printer observations, command outcomes and your assessment are separate records.</p>
    <PrinterError error={error}/>
    {!history ? !error && <Loading text="Reading local ledger…"/> : <div className="printer-grid">
      <div className="stack"><h3>Start attempts</h3>{history.attempts.length ? history.attempts.map((attempt, i) => <AttemptReview key={`${attempt.id}:${attempt.state}`} attempt={attempt} latest={i === 0} resolvable={current && !error && idle(printer)} refresh={refresh} choose={choose}/>) : <small>No start attempts.</small>}
        <h3>Job actions</h3>{history.actions.length ? history.actions.map((action, i) => <ActionReview key={`${action.id}:${action.phase}`} action={action} latest={i === 0} resolvable={current && !error && printer.status.execution !== 'UNKNOWN'} now={now} refresh={refresh}/>) : <small>No job actions.</small>}</div>
      <div className="stack"><h3>Observed jobs</h3>{history.items.length ? history.items.map(job => {
        const saved = job.matchedCompletion === true && job.external === false && job.attemptId && job.observedExecution === 'COMPLETED_REPORTED'
          ? printedSliceHref(printer.id, job.jobId) : undefined;
        return <article className="printer-record stack" key={job.jobId}>
          <div className="button-row"><Chip>{display(job.observedExecution)}</Chip><Chip>{job.external ? 'External job' : 'Matched local attempt'}</Chip></div><div className="printer-line"><code>{job.jobId}</code> <small>{date(job.updatedAt)}</small></div>
          {saved && <div><a className="button quiet" href={saved}>Review printed slice</a></div>}
          {job.userResult && <small>Your result: {display(job.userResult)}</small>}
          {terminal.has(job.observedExecution) && <ResultForm key={job.userResult || 'new'} job={job} printer={printer} refresh={refresh}/>}
        </article>;
      }) : <small>No verified jobs observed.</small>}</div>
    </div>}
  </section>;
}

function RestorePanel({ hold, printer, enabled, refresh }: { hold: RestoreHold; printer: Device; enabled: boolean; refresh: Refresh }) {
  const op = useWrite();
  const [checked, setChecked] = useState(false);
  return <section className="panel inset stack" aria-label="Restore hold">
    <div className="spread"><h2 className="panel-title"><ShieldCheck size={18}/> Restore hold</h2><Chip tone={hold.active ? 'warning' : 'accent'}>{hold.active ? 'Held' : 'Released'}</Chip></div>
    {hold.active ? <><p>Before releasing this printer’s hold, inspect the selected printer and plate. A fresh idle or terminal observation, firmware identity, and no unresolved commands are required.</p>
      <Check checked={checked} set={setChecked}>I confirmed the selected printer and checked the build plate.</Check>
      <div><button type="button" className="secondary" disabled={!enabled || !checked || op.busy} onClick={() => void op.run(async () => {
        await post(`${devicePath(printer.id)}/restore-hold/release`, { holdId: hold.id, confirmedPrinterAndPlateChecked: true }); setChecked(false); await refresh();
      })}>Release this restore hold</button></div>
    </> : <small>Released {date(hold.releasedAt)} · verified firmware {hold.releaseEvidence?.firmware || 'unknown'}.</small>}
    <p className="muted small">Release does not clear maintenance, approve a print, or affect other printers.</p><PrinterError error={op.error}/>
  </section>;
}

const steps: { name: string; state: MaintenanceState; step: MaintenanceStep; physical: string; fixture: string }[] = [
  { name: 'Cloud switch', state: 'AWAITING_CLOUD_SWITCH', step: 'cloudSwitchConfirmed', physical: 'Confirm touchscreen mode change', fixture: 'Record simulated cloud switch' },
  { name: 'Official maintenance', state: 'CLOUD_MAINTENANCE', step: 'officialMaintenanceComplete', physical: 'Confirm official maintenance complete', fixture: 'Record simulated maintenance complete' },
  { name: 'LAN return', state: 'AWAITING_LAN_RETURN', step: 'lanReturnConfirmed', physical: 'Confirm touchscreen LAN return', fixture: 'Record simulated LAN return' },
  { name: 'Verify return', state: 'VERIFYING_RETURN', step: 'verify', physical: 'Verify observed return', fixture: 'Verify fixture return' },
  { name: 'Release hold', state: 'NORMAL', step: 'release', physical: 'Release maintenance hold', fixture: 'Release maintenance hold' },
];

function MaintenancePanel({ printer, enabled, beginAllowed, refresh }: { printer: Device; enabled: boolean; beginAllowed: boolean; refresh: Refresh }) {
  const op = useWrite();
  const cache = useQueryClient();
  const [lastId, setLastId] = useState('');
  const currentId = printer.maintenance?.id || lastId;
  const path = currentId ? `/maintenance/${route(currentId)}` : undefined;
  const query = useGet<Maintenance>(path, 2500);
  const known = printer.maintenance;
  const session = path && query.data && query.data.id === currentId && (!known || query.data.version >= known.version) ? query.data : known;
  const sim = printer.adapter === 'simulator';
  const index = session?.state === 'ACTION_REQUIRED' ? 3 : session?.state === 'VERIFYING_RETURN' && session.verification?.passed ? 4 : steps.findIndex(step => step.state === session?.state);
  const move = session?.hold ? steps[index] : undefined;
  function saved(next: Maintenance) {
    cache.setQueryData([`/maintenance/${route(next.id)}`], next); setLastId(next.id);
  }
  return <section className="panel inset stack" aria-label="Maintenance">
    <div className="spread"><h2 className="panel-title"><Wrench size={18}/> Firmware &amp; connection maintenance</h2><Chip tone={session?.hold ? 'warning' : ''}>{session?.hold ? 'Queue held' : 'Online guide'}</Chip></div>
    <p className="muted small">Studio saves your progress and holds new commands. It does not change printer mode or install firmware. Offline USB updates are not verified.</p>
    {!session?.hold && <>
      {session?.state === 'NORMAL' && <div className="notice" role="status">Maintenance hold released. Queued prints still need fresh review and an explicit start.</div>}
      <div><button type="button" className="secondary" disabled={!enabled || !beginAllowed || op.busy} onClick={() => void op.run(async () => {
        try { saved(await post<Maintenance>(`${devicePath(printer.id)}/maintenance`, { route: 'online' })); } finally { await refresh(); }
      })}>Begin online maintenance</button></div>
      {!beginAllowed && <small>Wait for fresh idle/terminal status, known firmware, and no unresolved commands or restore hold.</small>}
    </>}
    {session?.hold && <>
      <ol className="printer-steps">{steps.map(({ name }, i) => <li key={name} aria-current={i === index ? 'step' : undefined} className={i < index ? 'done' : ''}><span>{i + 1}</span>{name}</li>)}</ol>
      <p className="muted small">Baseline firmware {session.baseline.firmware || 'unknown'} · AMS revision {session.baseline.inventoryRevision} · sampled {date(session.baseline.observedAt)}.</p>
      <p className="muted small">Mode evidence: {sim ? 'fixture only' : session.modeEvidence === 'unknown' ? 'unknown; connection loss proves nothing' : session.modeEvidence === 'lan_user_confirmed' ? 'LAN return confirmed by you' : 'cloud switch confirmed by you'}.</p>
      <div className="notice">{sim ? 'Simulator rehearsal only. Do not switch a real printer or install an update for this fixture.' : session.guide}</div>
      {!sim && session.officialManualUrl === manualUrl && <div><a href={manualUrl} target="_blank" rel="noreferrer">Open the official Bambu Lab P2S manual</a></div>}
      {session.verification && (session.verification.passed ? <div className="notice" role="status">Return verified · firmware {session.verification.firmware} {session.verification.firmwareChanged ? '(changed)' : '(unchanged)'} · AMS {session.verification.inventoryComplete ? 'complete' : 'partial'} · commands {session.verification.physicalCommandsVerified ? 'verified on this adapter' : 'unverified'}.</div>
        : <div className="notice warning" role="status"><div>Hold remains active. {session.verification.message}<small>{session.verification.code}</small></div></div>)}
      {move && <div><button type="button" className="secondary" disabled={!enabled || op.busy || !!query.error || !printer.transportOwned} onClick={() => void op.run(async () => {
        try { saved(await post<Maintenance>(`/maintenance/${route(session.id)}/steps`, { expectedVersion: session.version, step: move.step })); }
        finally { await Promise.all([refresh(), query.refetch()]); }
      })}>{session.state === 'ACTION_REQUIRED' ? 'Verify return again' : sim ? move.fixture : move.physical}</button></div>}
      <small>You can leave this page and return to this held step later.</small>
    </>}
    <PrinterError error={op.error || query.error}/>
  </section>;
}

function PrinterConsole({ printerId, simulatorAllowed, slice }: { printerId: string; simulatorAllowed: boolean; slice: SliceResult | null }) {
  const path = devicePath(printerId);
  const observation = useGet<Device>(path, 2000);
  const queue = useGet<Queue>(`${path}/queue`, 2500);
  const history = useGet<PrintHistory>(`${path}/history?limit=50`, 2500);
  const [now, setNow] = useState(Date.now);
  const [selected, setSelected] = useState('');
  const [savedSlice, setSavedSlice] = useState<string | null>(null);
  const review = useRef<HTMLElement>(null);
  const sliceReview = useRef<HTMLElement>(null);
  const commands = useWrite();
  const guard = useDispatchGuard(printerId);
  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, []);
  // Start receipts are unique by intent. For controls, link only an actual response ID, never guess from a similar-looking job action.
  const pending = guard.pending;
  const seen = pending && !history.error && (pending.kind === 'start'
    ? history.data?.attempts.some(a => a.intentId === pending.intentId)
    : pending.receiptId && history.data?.actions.some(a => a.id === pending.receiptId));
  useEffect(() => {
    if (pending && seen) guard.clear(pending.key);
  }, [pending, seen]);
  useEffect(() => {
    if (savedSlice) { sliceReview.current?.focus({ preventScroll: true }); sliceReview.current?.scrollIntoView({ block: 'start' }); }
  }, [savedSlice]);
  async function refresh() { await Promise.all([observation.refetch(), queue.refetch(), history.refetch()]); }
  function choose(intentId: string) {
    setSavedSlice(null);
    setSelected(intentId);
    review.current?.focus({ preventScroll: true });
    review.current?.scrollIntoView({ block: 'start' });
  }
  const printer = observation.data;
  if (!printer) return <section className="panel inset"><PrinterError error={observation.error}/>{!observation.error && <Loading text="Waiting for printer observations…"/>}</section>;
  const fresh = !observation.error && sampleFresh(printer, now);
  const verified = fresh && printer.identity.verified;
  const simulator = printer.adapter === 'simulator' && simulatorAllowed;
  const workflowEnabled = simulator || printer.adapter === 'p2s_lan';
  const holds = queue.data?.holdReasons || [];
  const unresolved = history.data?.attempts.some(startPending) || history.data?.actions.some(controlPending)
    || holds.some(reason => ['PRINTER_START_UNRESOLVED', 'PRINTER_SUBMISSION_BUSY', 'PRINTER_CONTROL_UNRESOLVED'].includes(reason));
  const clearLedger = !!history.data && !history.error && !unresolved && !pending && !guard.blocked;
  const held = !!printer.maintenance?.hold || !!printer.restoreHold?.active || holds.some(reason => ['PRINTER_MAINTENANCE_HOLD', 'PRINTER_RESTORE_HOLD'].includes(reason));
  const canCommand = simulator && verified && clearLedger && !held && !!queue.data && !queue.error && printer.status.health.control === 'ready';
  const canStart = canCommand && idle(printer) && !holds.length && supported(printer, 'upload') && supported(printer, 'start')
    && printer.inventory.complete && printer.status.health.transfer === 'ready';
  const controlBinding = JSON.stringify([canCommand, printer.status.job?.id, printer.status.job?.confidence, printer.status.job?.execution,
    printer.status.execution, printer.configurationRevision, printer.identity.firmware, printer.readiness.revision, printer.inventory.revision,
    ...['pause', 'resume', 'stop'].map(action => supported(printer, action))]);
  const selectedIntent = queue.data?.items.find(item => item.id === selected);
  const canMap = simulator && verified && printer.inventory.complete && printer.inventory.revision > 0;
  const savedTarget = savedSlice && !queue.error && selectedIntent && queuedSliceKey(selectedIntent) === savedSlice ? selectedIntent : null;
  function start(intent: Intent, token: string, expires: number) {
    void commands.run(async () => {
      if (savedSlice || !canStart || !printer || !sampleFresh(printer, Date.now()) || Date.now() >= expires || intent.id !== selectedIntent?.id) throw new OperatorError('Refresh and run preflight again before starting.');
      try {
        await guard.send({ kind: 'start', key: id(), intentId: intent.id, waitUntil: Math.max(expires, Date.now() + 60_000) }, key =>
          post<Attempt>(`${intentPath(intent.id)}/submit`, { preflightToken: token, explicitStart: true }, { 'Idempotency-Key': key }));
      } finally { await refresh(); }
    });
  }
  function control(request: ControlRequest) {
    const { action, jobId, expectedExecution } = request;
    void commands.run(async () => {
      if (!canCommand || !printer || !sampleFresh(printer, Date.now()) || printer.status.job?.id !== jobId
        || printer.status.job.confidence !== 'verified' || printer.status.job.execution !== expectedExecution
        || printer.status.execution !== expectedExecution || !supported(printer, action)) {
        throw new OperatorError('The observed job or state changed. Review the current target.');
      }
      try {
        const priorActions = history.data?.actions.filter(row => row.jobId === jobId && row.action === action).map(row => row.id) || [];
        await guard.send({ kind: 'control', key: id(), jobId, action, execution: expectedExecution, priorActions }, key =>
          post<JobAction>(`${path}/job-actions`, request, { 'Idempotency-Key': key }));
      } finally { await refresh(); }
    });
  }
  return <>
    <div className="spread printer-device"><h2>{printer.name}</h2><Chip tone={simulator ? 'accent' : ''}>{typeName(printer.adapter)}</Chip></div>
    <PrinterError error={observation.error}/>
    {printer.adapter === 'simulator' && !simulator && <div className="notice warning">The simulator is disabled by current server capabilities. No simulated command can be requested.</div>}
    {guard.blocked && <div className="notice warning">Local receipt storage is unavailable. Start and job actions are disabled.</div>}
    {unresolved && <div className="notice warning">There is an unresolved start or job action. Review its evidence in Local print history before sending another command.</div>}
    {commands.error != null && <PrinterError error={commands.error}/>}
    {pending && <ReceiptReview key={pending.key} pending={pending} printer={printer} history={history.error ? undefined : history.data} fresh={verified} now={now} refresh={refresh} clear={guard.clear}/>}
    {printer.restoreHold && <RestorePanel key={printer.restoreHold.id} hold={printer.restoreHold} printer={printer} enabled={workflowEnabled && verified && idle(printer) && !!printer.identity.firmware && clearLedger} refresh={refresh}/>}
    <div className="printer-grid"><div className="stack">
      <ObservationPanel printer={printer} fresh={fresh} refresh={refresh}/>
      <Controls key={controlBinding} printer={printer} enabled={canCommand} busy={commands.busy} dispatch={control}/>
      <InventoryPanel printer={printer} fresh={fresh} canRecord={workflowEnabled && verified && idle(printer) && !held && clearLedger} refresh={refresh}/>
    </div><div className="stack"><CapabilityPanel printer={printer}/><CameraPanel printer={printer} simulator={simulator} fresh={verified} now={now}/></div></div>
    <div className="printer-grid">
      {savedSlice ? <section className="panel inset"><p className="muted small">Reviewing the exact saved file below. The old mapping and approval won't be reused.</p></section>
        : slice ? <SliceCard key={mappingKey(slice, printer, verified)} slice={slice} printer={printer} enabled={canMap} onPrepared={choose} refresh={refresh}/>
          : <section className="panel inset"><Empty title="No sliced file selected">In Prepare or History, review a validated slice to bring it here. You can also review a queued intent.</Empty></section>}
      <section className="panel inset stack printer-review" ref={review} tabIndex={-1} aria-label="Queued print preflight">
        <div className="spread"><h2 className="panel-title"><ListChecks size={18}/> Preflight &amp; start</h2><Chip>Explicit approval</Chip></div>
        {selectedIntent ? <><IntentReview intent={selectedIntent} printer={printer} enabled={canStart && !savedSlice} busy={commands.busy} now={now} dispatch={start} refresh={refresh}/>
          {!savedSlice && !queue.error && <div><button type="button" className="secondary" onClick={() => setSavedSlice(queuedSliceKey(selectedIntent))}>Review saved slice</button></div>}</>
          : <p className="muted small">{selected ? 'That intent is no longer in the current queue. Check the local ledger for any attempt.' : 'Prepare the reviewed file with a tray mapping, or select Review on a queue item.'}</p>}
      </section>
    </div>
    {savedSlice && <section className="stack printer-review" ref={sliceReview} tabIndex={-1} aria-label="Saved queued slice">
      <div className="panel inset stack"><div className="spread"><h2 className="panel-title">Saved queued slice</h2>
        <button type="button" className="quiet" onClick={() => choose(selected)}>Close saved slice</button></div>
        <p className="muted small">Opening does not reslice, change the queue, or approve a start. A new tray mapping leaves the old item in the queue. Slice again if the material or process settings need to change.</p></div>
      {savedTarget ? <QueuedSlice key={savedSlice} intent={savedTarget} printer={printer} enabled={canMap} onPrepared={choose} refresh={refresh}/>
        : <div className="notice warning" role="status">This saved slice is no longer bound to the selected queue item. Refresh the queue and review it again.</div>}
    </section>}
    <QueuePanel printer={printer} queue={queue.data} error={queue.error} selected={selected} choose={choose} refresh={refresh}/>
    <MaintenancePanel printer={printer} enabled={workflowEnabled} beginAllowed={verified && idle(printer) && !!printer.identity.firmware && clearLedger && !held} refresh={refresh}/>
    <HistoryPanel printer={printer} history={history.data} error={history.error} current={verified} now={now} refresh={refresh} choose={choose}/>
  </>;
}

export default function PrinterPage({ slice, onBack, initialPrinterId }: { slice: SliceResult | null; onBack: () => void; initialPrinterId?: string }) {
  const caps = useGet<{ mode: string; simulator: boolean }>('/capabilities');
  const printers = useGet<{ items: Device[] }>('/printers');
  const cache = useQueryClient();
  const [selected, setSelected] = useState(initialPrinterId || '');
  const [adding, setAdding] = useState(false);
  const items = printers.data?.items || [];
  const device = selected ? items.find(item => item.id === selected) : items.length === 1 ? items[0] : undefined;
  const simulatorAllowed = !caps.error && caps.data?.mode === 'development' && caps.data.simulator === true;
  return <div className="page printer-page">
    <Header eyebrow="FABRICATION · PRINTER DESK" title="Printer" description="Observe a printer, review a sliced file and map AMS trays. The physical P2S integration is read-only." actions={<button type="button" className="secondary" onClick={onBack}><ArrowLeft size={16}/> Back to print files</button>}/>
    <section className="panel inset stack" aria-label="Printer setup">
      <div className="spread"><h2 className="panel-title"><Printer size={18}/> Printer setup</h2>{!!items.length && <button type="button" className="secondary" aria-expanded={adding} onClick={() => setAdding(value => !value)}>{adding ? 'Close setup' : 'Add a printer'}</button>}</div>
      <PrinterError error={printers.error || caps.error}/>
      {printers.isPending ? <Loading text="Loading configured printers…"/> : <>
        {!!items.length && <label className="printer-picker">Selected printer<select value={device?.id || ''} onChange={e => setSelected(e.target.value)}>
          <option value="" disabled>Choose a printer</option>{items.map(p => <option key={p.id} value={p.id}>{p.name} · {typeName(p.adapter)}</option>)}
        </select></label>}
        {(!items.length || adding) && <PrinterSetup simulator={simulatorAllowed} onSaved={p => {
          cache.setQueryData([devicePath(p.id)], p);
          cache.setQueryData<{ items: Device[] }>(['/printers'], current => ({ items: [...(current?.items || []).filter(item => item.id !== p.id), p] }));
          setSelected(p.id); setAdding(false); void printers.refetch();
        }}/>}
        {!simulatorAllowed && <small>Simulator setup requires an enabled loopback development service.</small>}
      </>}
    </section>
    {device ? <PrinterConsole key={device.id} printerId={device.id} simulatorAllowed={simulatorAllowed} slice={slice}/> : slice && <section className="panel inset stack"><h2 className="panel-title">Reviewed file</h2><p>{slice.filename}</p><div><a className="button secondary" href={assetUrl(slice.assetId)} download><Download size={16}/> Download sliced archive</a></div><small>Choose a printer to review its status and options. Downloading does not start a print.</small></section>}
  </div>;
}
