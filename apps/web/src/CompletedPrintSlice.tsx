import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api } from './api';
import type { Schemas } from './api';
import { ErrorNotice, Header, Loading } from './components';
import { CompletedPrintRemap, SimulatorQueueReceipt, completedRemapFilaments, useCompletedEnqueue } from './CompletedPrintRemap';
import type { CompletedEnqueue } from './CompletedPrintRemap';
import { SlicePreview } from './Prepare';
import type { SliceResult } from './Prepare';

type Target = { printerId: string; jobId: string };
const label = (value: unknown): value is string => typeof value === 'string' && /^[A-Za-z0-9_.:-]{1,96}$/.test(value);
const id = (value: unknown): value is string => label(value) && value !== '.' && value !== '..';
const sha256 = (value: unknown): value is string => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const positive = (value: unknown, max = Number.MAX_SAFE_INTEGER): value is number => typeof value === 'number'
  && Number.isSafeInteger(value) && value >= 1 && value <= max;
const segment = encodeURIComponent;

export function printedSliceTarget(printer: string, job: string): Target | null {
  try {
    const printerId = decodeURIComponent(printer), jobId = decodeURIComponent(job);
    return id(printerId) && id(jobId) ? { printerId, jobId } : null;
  } catch { return null; }
}

export function printedSliceHref(printerId: string, jobId: string): string | undefined {
  return id(printerId) && id(jobId) ? `#/printer/${segment(printerId)}/history/${segment(jobId)}` : undefined;
}

function boundPrintedSlice(reply: Schemas['CompletedSliceReview'] | undefined, target: Target): SliceResult | null {
  if (!reply || reply.printerId !== target.printerId || reply.jobId !== target.jobId || reply.observedExecution !== 'COMPLETED_REPORTED'
      || !id(reply.attemptId) || !id(reply.intentId) || !sha256(reply.intentFingerprint)) return null;
  const slice = reply.slice as (Partial<SliceResult> & { scope?: unknown }) | null | undefined;
  const summary = slice?.summary;
  if (!slice || slice.scope !== 'local-slice-review' || !id(slice.id) || !id(slice.projectId) || !label(slice.projectPlate)
      || !id(slice.assetId) || !id(slice.previewAssetId) || slice.assetId === slice.previewAssetId
      || !sha256(slice.artifactSha256) || !sha256(slice.provenance?.previewSha256)
      || !positive(slice.revision) || !positive(slice.plate, 100) || !positive(summary?.layerCount, 3_000)
      || !Array.isArray(summary?.envelopeMm) || summary.envelopeMm.length !== 3
      || !summary.envelopeMm.every(mm => typeof mm === 'number' && Number.isFinite(mm) && mm > 0 && mm <= 1_000)
      || (summary.filaments !== undefined && (!Array.isArray(summary.filaments)
        || !summary.filaments.every(item => item && positive(item.filamentId) && typeof item.material === 'string')))
      || typeof slice.profile?.label !== 'string' || typeof slice.engine?.id !== 'string'
      || typeof slice.engine?.version !== 'string' || !Array.isArray(slice.filaments)) return null;
  return slice as SliceResult;
}

export function CompletedPrintSlice({ target, onOpenQueue }: { target: Target | null; onOpenQueue: (printerId: string) => void }) {
  return <div className="page"><Header eyebrow="LOCAL PRINT HISTORY" title="Printed slice"
    description="Review the saved slice behind a matched observation of completion. Opening this review does not contact the printer or prepare another print."/>
    <div className="button-row"><a className="button quiet" href="#/printer">Back to Printer</a></div>
    {target ? <PrintedSliceRead key={JSON.stringify(target)} target={target} onOpenQueue={onOpenQueue}/>
      : <div className="panel inset"><p role="status">This printed slice link is invalid.</p></div>}
  </div>;
}

function PrintedSliceRead({ target, onOpenQueue }: { target: Target; onOpenQueue: (printerId: string) => void }) {
  const enqueue = useCompletedEnqueue();
  const detail = useQuery({ queryKey: ['printed-slice', target.printerId, target.jobId],
    refetchOnMount: 'always', refetchOnWindowFocus: false,
    queryFn: ({ signal }) => api<Schemas['CompletedSliceReview']>(`/printers/${segment(target.printerId)}/history/${segment(target.jobId)}/slice`, { signal }) });
  const reading = detail.fetchStatus !== 'idle' || (!detail.isFetchedAfterMount && !detail.isError);
  const receipt = !reading && detail.isSuccess ? detail.data : undefined;
  const slice = boundPrintedSlice(receipt, target);
  return <>
    {reading ? <Loading text="Checking the saved printed slice…"/> : receipt && slice ?
      <PrintedSliceContent receipt={receipt} slice={slice} enqueue={enqueue}/> : <div className="panel inset stack">
        <ErrorNotice error={detail.error || new Error('Saved slice details did not match this completed print.')}/>
        <div><button className="quiet" onClick={() => void detail.refetch()}>Retry slice read</button></div>
      </div>}
    {(enqueue.state === 'queued' || enqueue.state === 'unknown') &&
      <SimulatorQueueReceipt state={enqueue.state} openQueue={() => onOpenQueue(target.printerId)}/>}
  </>;
}

function PrintedSliceContent({ receipt, slice, enqueue }: { receipt: Schemas['CompletedSliceReview']; slice: SliceResult; enqueue: CompletedEnqueue }) {
  const [remap, setRemap] = useState(false);
  const used = receipt.simulatorRemapEnabled === true ? completedRemapFilaments(slice) : [];
  return <>
    <section className="stack" aria-label="Toolpath preview">
      <h2 className="panel-title">Toolpath preview</h2>
      <SlicePreview slice={slice} printLabel="Review simulator tray mapping"
        onPrint={used.length && !remap && enqueue.state === 'idle' ? () => setRemap(true) : undefined}/>
    </section>
    {remap && !!used.length && (enqueue.state === 'idle' || enqueue.state === 'pending') &&
      <CompletedPrintRemap receipt={receipt} slice={slice} used={used} enqueue={enqueue}/>}
  </>;
}
