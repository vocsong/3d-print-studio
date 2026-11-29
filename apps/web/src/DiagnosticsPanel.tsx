import { LifeBuoy } from 'lucide-react';
import { date, size, useGet } from './api';
import type { Schemas } from './api';
import { Chip, ErrorNotice, Loading } from './components';

type Report = Schemas['DiagnosticsReport'];
type Variant = { variant: string; version?: string; reason?: string; available: boolean };
type Capabilities = { slicers?: { engines: { variants: Variant[] }[] } };

const providerLabels = {
  assisted_only: 'Assisted import only', disabled: 'Off', configured_not_checked: 'Configured · not checked',
  key_required: 'Key required', restore_hold: 'Held after restore',
} satisfies Record<Schemas['ProviderDiagnostic']['state'], string>;
const readable = (value: string) => value.toLowerCase().replaceAll('_', ' ');

function PrinterStatus({ report }: { report: Report }) {
  return <div className="stack"><h3 className="mini-title">Printer observations</h3>
    <p className="muted small">This reads the last local report and unresolved commands. It doesn’t contact the printer or open a camera session.</p>
    {report.printers.length ? report.printers.map(printer => <article className="panel inset stack" key={printer.id} aria-label={printer.label}>
      <div className="spread"><h4>{printer.label}</h4><Chip tone={printer.fresh ? 'accent' : 'warning'}>{printer.fresh ? 'Fresh observation' : readable(printer.connection)}</Chip></div>
      <p className="small">{printer.adapter === 'simulator' ? 'Simulator only' : 'P2S LAN'} · {printer.adapterVersion} · Firmware {printer.firmware ?? 'unknown'} · {printer.identityVerified ? 'Identity verified' : 'Identity not verified'}</p>
      <div className="timeline-row"><strong>Last telemetry</strong>{printer.observedAt ? <time dateTime={printer.observedAt} title={printer.observedAt}>{date(printer.observedAt)}</time> : <span>Not observed</span>}</div>
      <div className="timeline-row"><strong>Camera health</strong><span>{readable(printer.cameraHealth)}</span></div>
      {printer.unresolvedStart || printer.unresolvedControl || printer.restoreHeld || printer.maintenanceState ? <div className="notice warning">
        <div>{printer.unresolvedStart && <p>Unresolved start: {readable(printer.unresolvedStart)}</p>}{printer.unresolvedControl && <p>Unresolved control: {readable(printer.unresolvedControl)}</p>}
        {printer.maintenanceState && <p>Maintenance: {readable(printer.maintenanceState)}</p>}{printer.restoreHeld && <p>Restore hold active.</p>}
        <a href="#/printer">Review in Printer</a></div>
      </div> : <p className="muted small">No unresolved start or control command.</p>}
      <details className="details"><summary>Observed capability status</summary>{Object.entries(printer.features).map(([feature, state]) => <div className="timeline-row" key={feature}><span>{feature.replace(/[A-Z]/g, letter => ` ${letter.toLowerCase()}`)}</span><span>{state}</span></div>)}</details>
    </article>) : <p className="muted small">No printers configured.</p>}
  </div>;
}

function ServiceTiming({ timing, failed }: { timing?: Report['serviceTiming']; failed: boolean }) {
  const gap = timing?.lastGap;
  const validGap = timing?.state === 'gap_observed' && gap && Number.isSafeInteger(gap.seconds) && gap.seconds >= 30
    && (gap.clock === 'monotonic' || gap.clock === 'wall');
  const stamp = validGap && gap.observedAt && Number.isFinite(Date.parse(gap.observedAt)) ? gap.observedAt : null;
  return <div className="stack"><h3 className="mini-title">Service timer</h3>
    {failed ? <p className="small">Service timing could not be refreshed.</p> : validGap ? <div className="small">
      <p>{gap.clock === 'wall' ? `Wall clock advanced by ${gap.seconds} seconds between checks.` : `${gap.seconds} seconds between service timer checks.`}</p>
      {stamp && <p>Observed at <time dateTime={stamp} title={stamp}>{date(stamp)}</time>.</p>}
    </div> : <p className="small">{timing?.state === 'sampling' ? 'Waiting for the first timer check.' :
      timing?.state === 'no_gap_observed' ? 'No gap of 30 seconds or longer observed since Studio started.' : 'Service timing is not available.'}</p>}
    <p className="muted small">This does not confirm sleep or wake. Delays and clock changes can affect the reading. Only the latest gap is kept, until Studio restarts.</p>
  </div>;
}

export default function DiagnosticsPanel({ busy, onBundle }: { busy: boolean; onBundle: () => void }) {
  const diagnostics = useGet<Report>('/diagnostics', 10000);
  const capabilities = useGet<Capabilities>('/capabilities');
  const profiles = useGet<Schemas['PreparationProfile'][]>('/profiles');
  const report = diagnostics.data;
  return <section className="panel inset stack" aria-labelledby="diagnostics-title">
    <h2 className="panel-title" id="diagnostics-title"><LifeBuoy size={18}/> Diagnostics</h2>
    <ErrorNotice error={diagnostics.error || capabilities.error || profiles.error}/>
    {diagnostics.isPending && <Loading/>}
    {report && <>
      <div className="metrics"><div><small>HOST</small><strong>{report.operatingSystem} {report.release} · {report.architecture}</strong></div><div><small>FREE STORAGE</small><strong>{size(report.diskFreeBytes)}</strong></div><div><small>LOCAL WORKER</small><strong>{report.worker.running ? 'Running' : 'Not running'}</strong></div></div>
      <p className="muted small">Studio {report.version} · {report.mode} · Python {report.python} · SQLite {report.sqlite} · {report.logicalCPUs ?? 'Unknown'} logical CPUs · {size(report.memoryBytes)} RAM</p>
      <p className="muted small">{report.secretStore} ({readable(report.secretStoreHealth.state)}) · last worker heartbeat {date(report.worker.observedAt)}. {report.serviceLifecycle}</p>
      <p className="muted small">{report.jobs.queued ?? 0} queued · {report.jobs.running ?? 0} running · up to {report.worker.maxConcurrent} local job at a time</p>
      <ServiceTiming timing={report.serviceTiming} failed={diagnostics.isError}/>
      <details className="details"><summary>Schema and stored files</summary><p>{report.assets.count} registered assets · {size(report.assets.logicalBytes)} logical size</p>
        <ul>{report.migrations.map(migration => <li key={migration}><code>{migration}</code></li>)}</ul>
      </details>
      {report.restoredInstallation && <div className="notice warning">This installation was restored. Check the current holds below before resuming printer or provider work.</div>}
    </>}
    <div className="stack"><h3 className="mini-title">Slicer compatibility</h3>
      {capabilities.data?.slicers?.engines.flatMap(engine => engine.variants.map(item => <div className="timeline-row" key={item.variant}><div><strong>{item.variant}</strong><small>{[item.version, item.reason].filter(Boolean).join(' · ')}</small></div><Chip tone={item.available ? 'accent' : ''}>{item.available ? 'Available' : 'Unverified'}</Chip></div>))}
      {profiles.data && (profiles.data.length ? <details className="details"><summary>Verified profile snapshots ({profiles.data.length})</summary>
        {profiles.data.map(profile => <div className="timeline-row" key={profile.id}><div><strong>{profile.label}</strong><small>{profile.variant} · {profile.presets.process} · {profile.presets.filament}</small></div><code title={profile.profileHash}>SHA-256 {profile.profileHash.slice(0, 12)}…</code></div>)}
      </details> : <p className="muted small">No verified profile available on this host.</p>)}
    </div>
    {report && <><PrinterStatus report={report}/><details className="details"><summary>Source and provider status</summary>
      <p className="muted small">Local configuration only. An enabled route doesn’t prove network access, credentials, or account permissions.</p>
      {report.providers.map(provider => <div className="timeline-row" key={provider.id}><strong>{provider.label}</strong><span>{providerLabels[provider.state]}</span></div>)}
    </details></>}
    <div className="button-row"><button className="quiet" disabled={diagnostics.isFetching || capabilities.isFetching || profiles.isFetching} onClick={() => { void diagnostics.refetch(); void capabilities.refetch(); void profiles.refetch(); }}>Refresh diagnostics</button>
      <button className="secondary" disabled={busy} onClick={onBundle}>Create redacted support bundle</button></div>
  </section>;
}
