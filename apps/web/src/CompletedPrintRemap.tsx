import { useEffect, useId, useRef, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api, post, StudioError } from './api';
import type { Schemas } from './api';
import { ErrorNotice, Loading } from './components';
import type { SliceResult } from './Prepare';

type Tray = { amsUnitId: string; trayId: string; material: string | null };
type Filament = SliceResult['filaments'][number];
type Mapping = Schemas['Mapping'];
const logicalId = (v: unknown): v is string => typeof v === 'string' && /^[A-Za-z0-9_.:-]{1,96}$/.test(v);
const materialName = (v: unknown): v is string => typeof v === 'string' && /^[A-Za-z0-9 _+-]{1,24}$/.test(v) && !!v.trim();
const material = (v: string) => v.trim().toUpperCase();
const trayKey = (t: Pick<Tray, 'amsUnitId' | 'trayId'>) => JSON.stringify([t.amsUnitId, t.trayId]);
const trayLabel = (t: Tray) => `AMS ${t.amsUnitId} · Tray ${t.trayId} · ${t.material}`;
const positive = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v > 0;
const freshnessMs = 12_000;

export function completedRemapFilaments(slice: SliceResult): Filament[] {
  const rows = slice.filaments;
  if (rows.length > 64 || !rows.every((f, i) => f && f.index === i && logicalId(f.projectFilamentId)
    && materialName(f.material) && typeof f.used === 'boolean') || new Set(rows.map(f => f.projectFilamentId)).size !== rows.length) return [];
  return rows.filter(f => f.used);
}

type SimulatorView = {
  id: unknown; adapter: unknown; transportOwned: unknown; identity?: { verified?: unknown };
  status?: { connection?: unknown; fresh?: unknown; observedAt?: unknown };
  inventory?: { complete?: unknown; revision?: unknown; trays?: Tray[] };
};

function readInventory(device: SimulatorView | undefined, printerId: string) {
  const { inventory, status } = device || {};
  if (device?.id !== printerId || device.adapter !== 'simulator' || device.transportOwned !== true || device.identity?.verified !== true
    || status?.connection !== 'READY' || status.fresh !== true || typeof status.observedAt !== 'string'
    || inventory?.complete !== true || !positive(inventory.revision) || !Array.isArray(inventory.trays) || inventory.trays.length > 64) return null;
  const at = Date.parse(status.observedAt);
  const seen = new Set<string>();
  if (!Number.isFinite(at) || at > Date.now() || !inventory.trays.every(t => {
    if (!t || !logicalId(t.amsUnitId) || !logicalId(t.trayId) || (t.material !== null && !materialName(t.material))) return false;
    const key = trayKey(t);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  })) return null;
  return { revision: inventory.revision, expiresAt: at + freshnessMs,
    trays: inventory.trays.map(t => ({ ...t, material: t.material === null ? null : material(t.material) })) };
}

type RemapReply = { id?: string; queuePosition?: number; fingerprint?: string; prepared?: {
  printerId?: string; sliceArtifactId?: string; projectId?: string; projectRevision?: number; projectPlate?: string;
  plate?: number; assetId?: string; artifactSha256?: string; mapping?: (Mapping | null)[];
} };

function matchesQueue(reply: RemapReply, receipt: Schemas['CompletedSliceReview'], slice: SliceResult, mapping: Mapping[]) {
  const p = reply?.prepared;
  return logicalId(reply?.id) && reply.id !== receipt.intentId && positive(reply.queuePosition)
    && typeof reply.fingerprint === 'string' && /^[a-f0-9]{64}$/.test(reply.fingerprint)
    && p?.printerId === receipt.printerId && p.sliceArtifactId === slice.id && p.projectId === slice.projectId
    && p.projectRevision === slice.revision && p.projectPlate === slice.projectPlate && p.plate === slice.plate
    && p.assetId === slice.assetId && p.artifactSha256 === slice.artifactSha256 && Array.isArray(p.mapping)
    && p.mapping.length === slice.filaments.length && p.mapping.every((entry, i) => {
      const wanted = mapping.find(m => m.projectFilamentId === slice.filaments[i].projectFilamentId);
      return wanted ? entry?.projectFilamentId === wanted.projectFilamentId && entry.material === wanted.material
        && entry.inventoryRevision === wanted.inventoryRevision && trayKey(entry) === trayKey(wanted) : entry === null;
    });
}

const knownRefusals = new Set(['INVENTORY_CHANGED', 'INVENTORY_UNAVAILABLE', 'MATERIAL_MISMATCH', 'MATERIAL_INCOMPATIBLE',
  'MATERIAL_MAPPING_INCOMPLETE', 'PRINTER_STATUS_STALE', 'PRINTER_IDENTITY_UNVERIFIED', 'PRINTER_IDENTITY_MISMATCH',
  'PRINTER_EXECUTION_UNKNOWN', 'PRINTER_CAPABILITY_UNVERIFIED', 'COMPLETED_SLICE_UNAVAILABLE', 'ARTIFACT_INTEGRITY']);
function refused(error: unknown) {
  return error instanceof StudioError && ((error.status === 409 && knownRefusals.has(error.info?.code))
    || (error.status === 503 && error.info?.code === 'PRINTER_TRANSPORT_NOT_OWNED')
    || (error.status === 404 && error.info?.code === 'NOT_FOUND') || (error.status === 422 && error.info?.code === 'INVALID_PRINTER_REQUEST'));
}

export function useCompletedEnqueue() {
  // Owned by the exact history route, not by the form a read refresh can unmount.
  const posted = useRef(false);
  const [state, setState] = useState<'idle' | 'pending' | 'queued' | 'unknown'>('idle');
  const [failure, setFailure] = useState<unknown>(null);
  async function send(receipt: Schemas['CompletedSliceReview'], slice: SliceResult, mapping: Mapping[]) {
    const previewSha256 = slice.provenance?.previewSha256;
    if (posted.current || failure || !previewSha256) return;
    posted.current = true;
    setState('pending');
    const { printerId, jobId, attemptId, intentId, intentFingerprint } = receipt;
    const body: Schemas['IntentInput'] = { printerId, sliceArtifactId: slice.id, mapping, options: { useAms: true },
      fromCompletedReview: { jobId, attemptId, intentId, intentFingerprint, previewAssetId: slice.previewAssetId, previewSha256 } };
    try {
      const next = await post<RemapReply>('/print-intents', body);
      setState(matchesQueue(next, receipt, slice, mapping) ? 'queued' : 'unknown');
    } catch (error) {
      if (refused(error)) {
        setFailure(error);
        setState('idle');
      } else setState('unknown');
    }
  }
  function clearRefusal() {
    if (state !== 'idle' || !failure) return;
    posted.current = false;
    setFailure(null);
  }
  return { state, failure, send, clearRefusal };
}

export type CompletedEnqueue = ReturnType<typeof useCompletedEnqueue>;

export function SimulatorQueueReceipt({ state, openQueue }: {
  state: 'queued' | 'unknown'; openQueue: () => void;
}) {
  return <section className="panel inset stack" aria-label="Simulator reprint">
    <h2 className="panel-title">Simulator reprint</h2>
    <p role={state === 'queued' ? 'status' : 'alert'}>{state === 'queued' ? 'Saved slice added to the simulator queue.'
      : 'Queue receipt not confirmed. Check the print queue before taking another action. Do not add it again if the outcome is unclear.'}</p>
    <p className="muted small">A new queue entry still needs a fresh preflight and explicit Start.</p>
    <div><a className="button secondary" href="#/printer" onClick={e => {
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
      e.preventDefault(); openQueue();
    }}>Open print queue</a></div>
  </section>;
}

export function CompletedPrintRemap({ receipt, slice, used, enqueue }: { receipt: Schemas['CompletedSliceReview']; slice: SliceResult;
  used: Filament[]; enqueue: CompletedEnqueue }) {
  const heading = useId();
  const panel = useRef<HTMLElement>(null);
  const { failure } = enqueue;
  const busy = enqueue.state === 'pending';
  const [choices, setChoices] = useState<{ sampled: number; trays: Map<string, string> } | null>(null);
  const [now, setNow] = useState(Date.now);
  const device = useQuery({ queryKey: ['completed-remap-inventory', receipt.printerId], refetchOnMount: 'always',
    refetchOnWindowFocus: false, refetchOnReconnect: false,
    queryFn: ({ signal }) => api<SimulatorView>(`/printers/${encodeURIComponent(receipt.printerId)}`, { signal }) });
  const inventory = device.isFetchedAfterMount && device.isSuccess && device.fetchStatus === 'idle' ? readInventory(device.data, receipt.printerId) : null;
  const expiresAt = inventory?.expiresAt;
  useEffect(() => { panel.current?.focus({ preventScroll: true }); panel.current?.scrollIntoView({ block: 'start' }); }, []);
  useEffect(() => {
    if (expiresAt === undefined) return;
    const timeout = window.setTimeout(() => setNow(Date.now()), Math.max(0, expiresAt - Date.now()));
    return () => window.clearTimeout(timeout);
  }, [expiresAt]);
  const ready = !!inventory && now < inventory.expiresAt && !failure;
  const selection = ready && choices?.sampled === device.dataUpdatedAt ? choices.trays : undefined;
  const mapping = used.flatMap<Mapping>(f => {
    const tray = inventory?.trays.find(t => t.material === material(f.material) && trayKey(t) === selection?.get(f.projectFilamentId));
    return tray && inventory ? [{ projectFilamentId: f.projectFilamentId, material: material(f.material), amsUnitId: tray.amsUnitId,
      trayId: tray.trayId, inventoryRevision: inventory.revision }] : [];
  });
  function append() {
    if (busy || !ready || !inventory || Date.now() >= inventory.expiresAt || !used.length || mapping.length !== used.length) return;
    setChoices(null);
    void enqueue.send(receipt, slice, mapping);
  }
  function refresh() {
    if (busy) return;
    setChoices(null);
    enqueue.clearRefusal();
    void device.refetch();
  }
  return <section className="panel inset stack" aria-labelledby={heading} tabIndex={-1} ref={panel}>
    <h2 className="panel-title" id={heading}>Simulator reprint</h2>
    <p>This reuses the saved revision {slice.revision} and its toolpaths. If the material or process settings need to change, slice again in Prepare.</p>
    <p className="muted small">A new queue entry still needs a fresh preflight and explicit Start. Nothing is uploaded or started here.</p>
      <div><button type="button" className="quiet" disabled={busy || device.fetchStatus === 'fetching'} onClick={refresh}>Refresh observed trays</button></div>
      {device.fetchStatus === 'fetching' ? <Loading text="Reading simulator inventory…"/> : !ready && !failure &&
        <p role="status">A fresh, complete inventory from this simulator is required. Refresh to review the trays.</p>}
      <ErrorNotice error={failure || (device.isError && new Error('Could not read the simulator inventory.'))}/>
      <fieldset className="stack" disabled={!ready || busy}>
        <legend>Choose current trays for the used filaments</legend>
        {used.map(f => {
          const compatible = inventory?.trays.filter(t => t.material === material(f.material)) || [];
          return <label key={f.projectFilamentId}>Filament {f.index + 1} · {f.material} <small>({f.projectFilamentId})</small>
            <select value={selection?.get(f.projectFilamentId) || ''} onChange={e => setChoices({ sampled: device.dataUpdatedAt,
              trays: new Map(selection).set(f.projectFilamentId, e.target.value) })}>
              <option value="">{compatible.length ? 'Choose AMS tray' : 'No compatible tray observed'}</option>
              {compatible.map(t => <option key={trayKey(t)} value={trayKey(t)}>{trayLabel(t)}</option>)}
            </select></label>;
        })}
        <div><button type="button" className="secondary" disabled={!ready || !used.length || mapping.length !== used.length} onClick={() => void append()}>
          {busy ? 'Adding saved slice…' : 'Add saved slice to queue'}
        </button></div>
      </fieldset>
  </section>;
}
