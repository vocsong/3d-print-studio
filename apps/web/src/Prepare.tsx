import { useEffect, useMemo, useRef, useState } from 'react';
import { ArrowLeft, ArrowRight, Box, Download, Layers2, ListChecks, Printer, SlidersHorizontal } from 'lucide-react';
import { assetUrl, mm, post, StudioError, useAction, useGet, useJob } from './api';
import type { Job, Project, Schemas } from './api';
import { Chip, Empty, ErrorNotice, Header, JobState, Loading } from './components';
import { AdvancedPresetReview } from './AdvancedPresetReview';
import { ElectricityReview } from './ElectricityReview';
import { EngineFeatureLayers } from './EngineFeatureLayers';
import { GeometryFindings } from './GeometryFindings';
import { LayerGapReview } from './LayerGapReview';
import { PrintabilityReview } from './PrintabilityReview';
import { SavedSliceDiagnostics } from './SavedSliceDiagnostics';
import { PreservationReports } from './Workspace';
import { readVerifiedToolpaths, visiblePaths } from './toolpathView';
import type { Layer, Segment, ToolpathView } from './toolpathView';

type Profile = Omit<Schemas['PreparationProfile'], 'buildEnvelopeMm' | 'processReview' | 'advancedReview'> & { plateType?: string };
export type SliceResult = {
  id: string; projectId: string; revision: number; assetId: string; previewAssetId: string; artifactSha256: string;
  projectPlate: string; plate: number; profile: Profile;
  engine: { id: string; version: string; variant: string; recipe?: string; runner?: string };
  filaments: Array<{ projectFilamentId: string; material: string; used: boolean; index: number; color?: string }>;
  summary: { estimatedSeconds?: number; estimatedGrams?: number; layerCount: number; envelopeMm: number[]; segmentCount?: number;
    boundsMm?: { min: number[]; max: number[] }; filaments?: Array<{ filamentId: number; material: string }> };
  diagnostics?: unknown; provenance?: { previewSha256: string }; filename: string;
};
const features = ['#546161', '#8ee9c4', '#75aae0', '#e9b675', '#d598dd', '#efe289', '#56b8ba', '#ef9590'];
const nonNegative = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n) && n >= 0;
export function duration(seconds?: number) {
  if (!nonNegative(seconds)) return 'Unknown';
  if (seconds > 0 && seconds < 60) return '<1 min';
  const minutes = Math.round(seconds / 60);
  return minutes >= 60 ? `${Math.floor(minutes / 60)} h${minutes % 60 ? ` ${minutes % 60} min` : ''}` : `${minutes} min`;
}

function Plot({ layer, envelope, groups }: { layer: Layer; envelope: number[]; groups: Array<[number, Segment[]]> }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext('2d');
    if (!canvas || !ctx) return;
    const width = envelope[0] || 256, height = envelope[1] || 256;
    function render() {
      if (!canvas || !ctx) return;
      const bounds = canvas.getBoundingClientRect();
      const ratio = Math.min(window.devicePixelRatio, 2);
      canvas.width = bounds.width * ratio; canvas.height = bounds.height * ratio;
      if (!canvas.width || !canvas.height) return;
      ctx.scale(ratio, ratio);
      ctx.clearRect(0, 0, bounds.width, bounds.height);
      const fit = Math.min((bounds.width - 46) / width, (bounds.height - 44) / height);
      const x0 = (bounds.width - width * fit) / 2, y0 = (bounds.height + height * fit) / 2;
      const x = (v: number) => x0 + v * fit;
      const y = (v: number) => y0 - v * fit;
      ctx.fillStyle = '#1a2526'; ctx.fillRect(x(0), y(height), width * fit, height * fit);
      ctx.strokeStyle = '#283738'; ctx.lineWidth = 1; ctx.beginPath();
      for (let j = 0; j < width; j += 16) { ctx.moveTo(x(j), y(0)); ctx.lineTo(x(j), y(height)); }
      for (let j = 0; j < height; j += 16) { ctx.moveTo(x(0), y(j)); ctx.lineTo(x(width), y(j)); }
      ctx.stroke(); ctx.strokeStyle = '#526d64'; ctx.strokeRect(x(0), y(height), width * fit, height * fit);
      for (const [index, segments] of groups) {
        ctx.lineWidth = index === 0 ? 0.8 : Math.max(1.5, 0.4 * fit); ctx.strokeStyle = features[index % features.length]; ctx.beginPath();
        for (const segment of segments) {
          ctx.moveTo(x(segment[0]), y(segment[1])); ctx.lineTo(x(segment[3]), y(segment[4]));
        }
        ctx.stroke();
      }
    }
    const resize = new ResizeObserver(render);
    resize.observe(canvas);
    render();
    return () => resize.disconnect();
  }, [envelope, groups]);
  return <canvas ref={ref} className="toolpath-canvas" role="img" aria-label={`XY toolpaths, layer ${layer.index + 1}, Z ${layer.z} mm, thickness ${layer.height} mm`}/>;
}

type SlicePreviewProps = { slice: SliceResult; onPrint?: (result: SliceResult) => void; printLabel?: string };

export function SlicePreview(props: SlicePreviewProps) {
  // A changed receipt must never render the previous asset's paths, even before effects run.
  const { id, artifactSha256, previewAssetId, provenance, plate, summary } = props.slice;
  const key = JSON.stringify([id, artifactSha256, previewAssetId, provenance?.previewSha256, plate, summary.layerCount]);
  return <SlicePreviewContent key={key} {...props}/>;
}

function SlicePreviewContent({ slice, onPrint, printLabel = 'Review printer and AMS' }: SlicePreviewProps) {
  const [tool, setTool] = useState<ToolpathView | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [layer, setLayer] = useState(0);
  const [shown, setShown] = useState<Set<string>>(new Set());
  const [filament, setFilament] = useState('');
  const [object, setObject] = useState('');
  const [sgd, setSgd] = useState('');
  const { previewAssetId, plate, summary: { layerCount } } = slice;
  const previewHash = slice.provenance?.previewSha256;
  useEffect(() => {
    const controller = new AbortController();
    void fetch(assetUrl(previewAssetId), { credentials: 'same-origin', mode: 'same-origin', cache: 'no-store', signal: controller.signal })
      .then(response => readVerifiedToolpaths(response, previewHash, plate, layerCount))
      .then(data => {
        if (!controller.signal.aborted) { setTool(data); setShown(new Set(data.legend.slice(1))); }
      }).catch(err => { if (!controller.signal.aborted) setError(err); });
    return () => controller.abort();
  }, [previewAssetId, previewHash, plate, layerCount]);
  const current = tool?.layers[layer];
  const groups = useMemo(() => current && tool ? visiblePaths(current, tool.legend, shown, filament, object) : [], [current, tool, shown, filament, object]);
  const shownCount = groups.reduce((count, [, segments]) => count + segments.length, 0);
  const costPerKg = sgd !== '' ? Number(sgd) : null;
  const grams = slice.summary.estimatedGrams;
  const cost = nonNegative(costPerKg) && nonNegative(grams) ? costPerKg * (grams / 1000) : null;
  function describedFilament(id: number) {
    const material = slice.summary.filaments?.find(item => item.filamentId === id)?.material;
    return `Filament ${id}${material ? ` · ${material}` : ''}`;
  }
  return <div className="preview-grid">
    <div className="panel">
      <div className="plot-title"><span><Layers2 size={18}/> Sliced toolpaths</span><Chip>PLATE {slice.projectPlate} · R{slice.revision}</Chip></div>
      {error ? <ErrorNotice error={error}/> : current && tool ? <>
        <Plot layer={current} envelope={slice.summary.envelopeMm} groups={groups}/>
        <div className="slice-controls stack"><label>Layer {current.index + 1} of {tool.layers.length} · Z {mm(current.z)} mm · {mm(current.height)} mm thick<input type="range" aria-label="Layer" min={1} max={tool.layers.length} value={layer + 1} onChange={e => setLayer(Number(e.target.value) - 1)}/></label>
          <div className="button-row"><button className="quiet" onClick={() => setLayer(0)}>First layer</button><button className="quiet" onClick={() => setLayer(tool.layers.length - 1)}>Last layer</button></div>
          <p className="muted small" role="status">{shownCount ? `Showing ${mm(shownCount)} of ${mm(current.segments.length)} segments on this layer.` : 'No paths match these filters on this layer.'}</p>
          <LayerGapReview key={current.index} current={current} previous={tool.layers[current.index - 1]}/>
          <EngineFeatureLayers tool={tool} receipt={slice} onLayer={setLayer}/>
        </div>
      </> : <Loading text="Verifying the saved toolpath preview…"/>}
    </div>
    <aside className="panel inset stack">
      <div className="panel-title"><ListChecks size={17}/> Print review</div>
      <div className="metrics"><div><small>ESTIMATED TIME</small><strong>{duration(slice.summary.estimatedSeconds)}</strong></div><div><small>ESTIMATED MATERIAL</small><strong>{nonNegative(grams) ? `${mm(grams)} g` : 'Unknown'}</strong></div></div>
      <p className="muted small">{slice.profile.label} · {slice.engine.id} {slice.engine.version}. Local geometric and archive checks passed. A slice is not proof of printability.</p>
      {tool && <SavedSliceDiagnostics engine={slice.engine} diagnostics={slice.diagnostics}/>}
      <label>Filament cost (SGD/kg)<input type="number" min="0" step="0.01" value={sgd} placeholder="Optional" onChange={e => setSgd(e.target.value)}/></label>
      {nonNegative(cost) && <div className="small">Estimated material cost: {new Intl.NumberFormat('en-SG', { style: 'currency', currency: 'SGD' }).format(cost)}</div>}
      {tool && <ElectricityReview seconds={slice.summary.estimatedSeconds}/>}
      {tool && <><div className="mini-title">LINE TYPES</div><div className="legend">{tool.legend.map((label, i) => <label className="check" key={label}><input type="checkbox" checked={shown.has(label)} onChange={e => setShown(prev => { const next = new Set(prev); if (e.target.checked) next.add(label); else next.delete(label); return next; })}/><i style={{ background: features[i % features.length] }}/>{label}</label>)}</div>
      <div className="form-row"><label>Filament<select value={filament} onChange={e => setFilament(e.target.value)}><option value="">All filaments</option>{tool.filamentIds.map(id => <option key={id} value={String(id)}>{describedFilament(id)}</option>)}</select></label><label>Object<select value={object} onChange={e => setObject(e.target.value)}><option value="">All objects</option>{tool.objectIds.map(id => <option key={id} value={String(id)}>Slicer object {id}</option>)}</select></label></div>
      <p className="muted small">Objects use slicer labels. Filaments are logical slots, not AMS trays.</p>
      {shown.has('Travel') && (filament || object) && <p className="muted small">Travel is hidden while filtering by object or filament.</p>}</>}
      <p className="muted small">The preview shows the print body, not machine startup or shutdown. Filters do not change the whole-plate estimates. The verified recipe does not report a separate support or purge estimate.</p>
      {(onPrint || current) && <a className="button secondary" href={assetUrl(slice.assetId)} download><Download size={16}/> Download sliced archive</a>}
      {onPrint && <button onClick={() => onPrint(slice)} disabled={!current || !!error}><Printer size={16}/> {printLabel} <ArrowRight size={16}/></button>}
    </aside>
  </div>;
}

function ProfileReview({ profile }: { profile: Schemas['PreparationProfile'] }) {
  const process = profile.processReview;
  const rows = [
    ['Process preset', profile.presets?.process ?? 'Not reported'],
    ['Engine build', profile.variant ?? 'Not reported'],
    ['Nominal layer height', nonNegative(profile.layerHeightMm) && profile.layerHeightMm > 0 ? `${mm(profile.layerHeightMm)} mm` : 'Unknown'],
    ['First layer', process?.firstLayerHeightMm != null ? `${mm(process.firstLayerHeightMm)} mm` : 'Unknown'],
    ['Walls', process?.wallLoops != null ? `${process.wallLoops} perimeters` : 'Unknown'],
    ['Sparse infill', process?.sparseInfillPercent != null ? `${mm(process.sparseInfillPercent)}%` : 'Unknown'],
    ['Supports', process?.supportsEnabled == null ? 'Unknown' : process.supportsEnabled ? 'On' : 'Off'],
    ['Brim policy', process?.brimPolicy === 'auto' ? 'Engine decides' : process?.brimPolicy === 'none' ? 'None' : 'Not specified in the verified preset'],
  ];
  return <details className="details"><summary>Review effective settings</summary>
    {rows.map(([name, value]) => <div className="timeline-row" key={name}><span>{name}</span><strong>{value}</strong></div>)}
    <p className="muted small">These are read-only preset settings, not measured toolpaths or speeds. This recipe doesn’t accept custom overrides.</p>
    <AdvancedPresetReview review={profile.advancedReview}/>
  </details>;
}

function reviewKey(projectId: string, revision: number, plate: string, profile: Pick<Profile, 'engine' | 'id' | 'variant' | 'profileHash'>) {
  return JSON.stringify([projectId, revision, plate, profile.engine, profile.id, profile.variant, profile.profileHash]);
}

export default function Prepare({ projectId, onEdit, onPrint }: { projectId?: string; onEdit: () => void; onPrint: (result: SliceResult) => void }) {
  const projectQuery = useGet<Project>(projectId ? `/projects/${projectId}` : undefined);
  const profileQuery = useGet<Schemas['PreparationProfile'][]>('/profiles');
  const profileList = profileQuery.data || [];
  const action = useAction();
  const [profile, setProfile] = useState('');
  const [plate, setPlate] = useState('');
  const [preservationApproval, setPreservationApproval] = useState<string | null>(null);
  const [dimensionApproval, setDimensionApproval] = useState<string | null>(null);
  const [pending, setPending] = useState<Job | null>(null);
  const job = useJob(pending);
  const p = projectQuery.data;
  const selected = profileList.find(pr => pr.id === profile) || profileList[0];
  const activePlate = p?.scene.plates.find(pl => pl.id === plate) || p?.scene.plates[0];
  // An SSE refresh can replace the reviewed revision without unmounting this page.
  const dimensionKey = p ? `${p.id}:${p.currentRevision}` : null;
  const preservationKey = p && activePlate && selected ? reviewKey(p.id, p.currentRevision, activePlate.id, selected) : null;
  const reviewedDimensions = dimensionKey !== null && dimensionApproval === dimensionKey;
  const acknowledgeGeometryOnly = preservationKey !== null && preservationApproval === preservationKey;
  const result = job?.kind === 'slice' && job.state === 'completed' && job.result?.previewAssetId ? job.result as unknown as SliceResult : null;
  const currentResult = result && reviewKey(result.projectId, result.revision, result.projectPlate, result.profile) === preservationKey;
  // Cached geometry stays readable during a refresh, but isn't a fresh basis for a new slice.
  const canSlice = !!activePlate?.objectIds.length && !!selected && !p?.dimensionReviewPending && !action.busy
    && projectQuery.isSuccess && projectQuery.fetchStatus === 'idle' && profileQuery.isSuccess && profileQuery.fetchStatus === 'idle'
    && job?.state !== 'queued' && job?.state !== 'running';

  function slicePlate() {
    if (!canSlice || !p || !activePlate || !selected) return;
    const request: Schemas['SliceRequest'] = {
      expectedRevision: p.currentRevision, plate: activePlate.id, profileId: selected.id,
      engine: selected.engine, variant: selected.variant, profileHash: selected.profileHash, options: { acknowledgeGeometryOnly },
    };
    void action.run(async () => {
      try {
        setPending(await post<Job>(`/projects/${p.id}/slices`, request));
      } catch (err) {
        if (err instanceof StudioError && ['SLICE_PROFILE_CHANGED', 'PROFILE_UNAVAILABLE'].includes(err.info.code)) {
          setPreservationApproval(null);
          await profileQuery.refetch();
        }
        throw err; // Refresh for review, never replay the rejected request.
      }
    });
  }
  return <div className="page">
    <Header eyebrow="PREPARATION · LOCAL PROCESSING" title="Prepare plate" description="Review mesh geometry, choose a verified profile, then inspect real layers before reviewing any printer action." actions={<button className="secondary" onClick={onEdit}><ArrowLeft size={16}/> {p ? 'Back to workspace' : 'Open a project'}</button>}/>
    {!projectId ? <div className="panel"><Empty title="Choose a project">Open a project in the library or workspace before slicing.</Empty></div> : !p ? projectQuery.error ? <ErrorNotice error={projectQuery.error}/> : <Loading/> : <div className="panel inset stack">
      <div className="panel-title"><Chip>{p.title} · R{p.currentRevision}</Chip></div>
      {activePlate && <label>Project plate<select value={activePlate.id} onChange={e => { setPlate(e.target.value); setPreservationApproval(null); }}>{p.scene.plates.map(pl => <option key={pl.id} value={pl.id}>Plate {pl.id} · {pl.objectIds.length} {pl.objectIds.length === 1 ? 'object' : 'objects'}</option>)}</select></label>}
      <GeometryFindings scene={p.scene} plate={activePlate} revision={p.currentRevision} envelope={selected?.buildEnvelopeMm}/>
      <h2 className="panel-title"><SlidersHorizontal size={18} aria-hidden="true"/> Slicing profile</h2>
      <PreservationReports scene={p.scene}/>
      {p.dimensionReviewPending && <div className="panel inset stack"><strong>Review generated dimensions</strong><p className="muted small">Generated models do not have reliable design dimensions. Review each displayed bounding size; resize the objects first if needed.</p>
        {p.scene.objects.map(o => <div className="timeline-row" key={o.objectId}><span>{o.name}</span><strong>{o.dimensions.map(mm).join(' × ')} mm</strong></div>)}
        <label className="check"><input type="checkbox" checked={reviewedDimensions} onChange={e => setDimensionApproval(e.target.checked ? dimensionKey : null)}/> These are the dimensions I intend to slice.</label>
        <button className="secondary" disabled={!reviewedDimensions || action.busy} onClick={() => void action.run(async () => {
          await post(`/projects/${projectId}/readiness/dimensions`, { expectedRevision: p.currentRevision, reviewedDimensions: true });
          setDimensionApproval(current => current === dimensionKey ? null : current);
          await projectQuery.refetch();
        })}>Confirm current dimensions</button></div>}
      {profileQuery.isPending ? <Loading text="Checking installed engines…"/> : profileList.length ? <>
        <label>Effective profile<select value={selected?.id || ''} onChange={e => { setProfile(e.target.value); setPreservationApproval(null); }}>{profileList.map(pr => <option key={pr.id} value={pr.id}>{pr.label}</option>)}</select></label>
        {selected && <>
          <div className="button-row"><Chip>{selected.material}</Chip><Chip>{selected.nozzleMm} mm nozzle</Chip><Chip>{selected.layerHeightMm} mm layers</Chip><Chip>{selected.bedType}</Chip></div>
          <ProfileReview profile={selected}/>
        </>}
        <label className="check"><input type="checkbox" checked={acknowledgeGeometryOnly} disabled={!preservationKey} onChange={e => setPreservationApproval(e.target.checked ? preservationKey : null)}/> I reviewed the preservation report. Use local approved settings for geometry-only slicing; leave unsupported content in the original.</label>
        <div className="notice"><Box size={18}/> The available recipe is single-material. Display colours and textures are not printed. Unsupported paint, support, or seam annotations block slicing. Place objects inside the bed before slicing.</div>
      </> : <div className="notice warning">No verified slicer profile is installed for this host. See Settings → diagnostics for evidence; editing and project exports still work.</div>}
      {activePlate && <PrintabilityReview projectId={p.id} revision={p.currentRevision} plateId={activePlate.id}
        profile={selected ?? null} plateObjectIds={activePlate.objectIds} objects={p.scene.objects.filter(o => activePlate.objectIds.includes(o.objectId))}/>}
      {selected && <div><button disabled={!canSlice} onClick={slicePlate}><Layers2 size={17}/> Slice plate</button>
        {projectQuery.fetchStatus !== 'idle' && <p className="muted small" role="status">Refreshing the saved project. Review the current revision before slicing.</p>}</div>}
      <ErrorNotice error={action.error || projectQuery.error || profileQuery.error}/>
      {job && <JobState job={job} download={false}/>}
      {result && !currentResult && <p className="notice">This slice is for a different revision, plate, or profile. Review that saved slice in <a href="#/history">History</a>, or slice the current selection.</p>}
    </div>}
    {result && currentResult && <SlicePreview slice={result} onPrint={onPrint}/>}
  </div>;
}
