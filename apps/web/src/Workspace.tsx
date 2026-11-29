import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowLeft, ArrowRight, Box, ChevronDown, CircleHelp, DraftingCompass, History, Layers2, Move3D, Paintbrush, Ruler, Sparkles, Upload } from 'lucide-react';
import { api, assetUrl, date, id, mm, post, useAction, useGet, useJob } from './api';
import type { EditCommand, Job, Project, Scene, SceneObject, Schemas } from './api';
import { Chip, Empty, ErrorNotice, ImportForm, JobState, Loading } from './components';
import { Assistant } from './Cloud';
import { OriginalFiles } from './OriginalFiles';
import { isPlanarMode, PLANAR_AREA, PLANAR_LIST, PLANAR_METHOD, PlanarAreaView, PlanarFaceTool, readPlanarReport, SavedPlanarList } from './PlanarFaceReview';
import { partChange, partOptions, samePartChange } from './partAssignment';
import type { PartBinding, PartOption } from './partAssignment';
import type { ViewportPick } from './Viewport';
import './repair-comparison.css';

const Viewport = lazy(() => import('./Viewport'));
type Operation = { operation: string; name: string; description?: string; parameterSchema: Parameter; measurementModes?: Record<string, Parameter>; minimumSelections: number; maximumSelections: number; selectionKinds: string[]; geometryKinds: string[]; topologyEffect: string };
type Parameter = { type?: string; enum?: string[]; oneOf?: Parameter[]; properties?: Record<string, Parameter>; items?: Parameter; required?: string[]; minimum?: number; maximum?: number; multipleOf?: number; minItems?: number; maxItems?: number; maxLength?: number; pattern?: string };
type FormValue = string | number | boolean | null | FormValue[] | { [key: string]: FormValue };
const defaults: Record<string, Record<string, FormValue>> = {
  move: { offset: [0, 0, 0] }, rotate: { degrees: [0, 0, 0] }, scale: { factors: [1, 1, 1] }, duplicate: { offset: [25, 0, 0] },
  center: { point: [128, 128] }, arrange: { bedSize: [256, 256], spacing: 6, margin: 8 },
  planeCut: { point: [0, 0, 10], normal: [0, 0, 1], keep: 'both' },
  addHole: { start: [0, 0, 0], axis: [0, 0, 1], diameter: 4, depth: 10 },
  repair: { fixNormals: true, fillSmallHoles: true }, upsertFilament: { filamentId: 'filament-1', material: 'PLA', color: '#a4edcd' },
  paintFaces: { layer: 'filament' }, addText: { depth: 1, pixelSize: 0.6 }, addRelief: { depth: 1, pixelSize: 0.5 },
};
const operationsByGroup: Record<string, string[]> = {
  Place: ['move','rotate','scale','mirror','duplicate','center','dropToBed','arrange','delete'],
  Measure: ['measure'],
  Create: ['createTemplate','createPrimitive','extrude','createFitCoupon','setParameters','patternHoles','edgeTreatment','addHole','cutout','addBase','addText','addRelief'],
  Mesh: ['planeCut','splitComponents','removeComponents','boolean','repair','remesh'],
  Material: ['upsertFilament','assignFilament','paintFaces','reducePalette','mapTexturePalette','discardUnresolvedAnnotations'],
};
type TexturePaletteReview = {
  slots: { filamentId: string; assignments: number }[];
  texture?: { totalFaces: number; mappedFaces: number; preservedPaintedFaces: number; ambiguousFaces: number; degenerateFaces: number };
};
const EMPTY_FACES: number[] = [];
const SOLID_BOUNDS_MODE = 'brepBounds';
const SOLID_BOUNDS_METHOD = 'occt-brep-optimal-v1';
type MeasureMode = 'bounds' | 'area' | typeof SOLID_BOUNDS_MODE | typeof PLANAR_AREA;
const solidNumberFormat = new Intl.NumberFormat('en-SG', { maximumFractionDigits: 6 });
const solidMm = (n: number) => n !== 0 && Math.abs(n) < 1e-6 ? n.toExponential(5) : solidNumberFormat.format(n);
const swatchName = (f: Scene['filaments'][number]) => typeof f.name === 'string' && f.name && f.name !== f.id ? `${f.name} (${f.id})` : f.id;
const logicalName = (f: Scene['filaments'][number]) => `${swatchName(f)} · ${f.material}`;
const UNASSIGNED = 'Unassigned';
const human = (text: string) => text.replace(/([a-z])([A-Z])/g, '$1 $2').replace(/^./, c => c.toUpperCase());
const couponLabels: Record<string, string> = { pegDiameter: 'Peg diameter (mm)', diametralClearance: 'Diametral clearance (mm)' };
function seed(param: Parameter, label: string): FormValue {
  if (Object.hasOwn(couponLabels, label)) return '';
  if (param.enum) return param.enum[0];
  if (param.type === 'object') return Object.fromEntries((param.required || []).map(k => [k, seed(param.properties![k], k)]));
  if (param.type === 'array' && param.minItems === param.maxItems && (param.minItems || 0) <= 4) return Array.from({ length: param.minItems! }, () => seed(param.items!, label));
  if (param.type === 'number' || param.type === 'integer') return Math.max(param.minimum ?? 0, /width|depth|height|length/.test(label) ? 20 : 0);
  if (param.type === 'boolean') return false;
  return '';
}
function ReliefRows({ value, change }: { value: FormValue | undefined; change: (value: FormValue) => void }) {
  const action = useAction();
  return <fieldset><legend>Bitmap relief</legend><div className="stack">
    <label>Local PNG/JPEG (optional)<input type="file" accept="image/png,image/jpeg" onChange={e => {
      const file = e.target.files?.[0];
      e.target.value = '';
      if (!file) return;
      void action.run(async () => {
        if (file.size > 5 * 1024 * 1024) throw new Error('Use a local PNG or JPEG under 5 MiB.');
        const image = await createImageBitmap(file);
        try {
          if (image.width * image.height > 16_000_000) throw new Error('Reduce the image to at most 16 megapixels.');
          const factor = Math.min(1, 64 / Math.max(image.width, image.height));
          const canvas = document.createElement('canvas');
          canvas.width = Math.max(1, Math.round(image.width * factor)); canvas.height = Math.max(1, Math.round(image.height * factor));
          const ctx = canvas.getContext('2d');
          if (!ctx) throw new Error('The browser could not read the image pixels.');
          ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
          const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
          change(Array.from({ length: canvas.height }, (_, y) => Array.from({ length: canvas.width }, (_, x) => {
            const n = 4 * (y * canvas.width + x);
            return data[n + 3] > 127 && 0.2126 * data[n] + 0.7152 * data[n + 1] + 0.0722 * data[n + 2] < 128 ? '1' : '0';
          }).join('')));
        } finally { image.close(); }
      });
    }}/></label>
    <small>Dark opaque pixels become geometry. The image is converted locally; only the binary rows are saved in the edit.</small>
    <label>Rows of 0 and 1<textarea rows={4} spellCheck={false} value={Array.isArray(value) ? value.join('\n') : ''} onChange={e => change(e.target.value.split('\n'))}/></label>
    <ErrorNotice error={action.error}/>
  </div></fieldset>;
}
function FieldValue({ name, schema, value, change, filaments, required }: { name: string; schema: Parameter; value: FormValue | undefined; change: (value: FormValue) => void; filaments: Scene['filaments']; required?: boolean }) {
  if (name === 'rows' && schema.type === 'array') return <ReliefRows value={value} change={change}/>;
  if (name === 'points' && schema.items) {
    const points: FormValue[] = Array.isArray(value) ? value : [[0,0,0], [0,0,0]];
    return <fieldset><legend>Point distance (mm; optional)</legend>{points.map((point, index) =>
      <FieldValue key={index} name={`Point ${index + 1}`} schema={schema.items!} value={point} change={next => change(points.map((p, n) => n === index ? next : p))} filaments={filaments}/>)}</fieldset>;
  }
  if (schema.oneOf?.some(o => o.type === 'null')) {
    const choices = filaments.map(f => ({ value: f.id, label: `${f.material} · ${f.id}` }));
    return <label>{human(name)} <select value={typeof value === 'string' ? value : ''} onChange={e => change(e.target.value || null)}><option value="">{UNASSIGNED}</option>{choices.map(o => <option key={o.value} value={o.value}>{o.label}</option>)}</select></label>;
  }
  if (schema.enum) return <label>{human(name)} <select value={String(value ?? schema.enum[0])} onChange={e => change(e.target.value)}>{schema.enum.map(mode => <option key={mode} value={mode}>{human(mode)}</option>)}</select></label>;
  if (schema.type === 'object') return <fieldset><legend>{human(name)}</legend><ParameterFields schema={schema} values={(value && typeof value === 'object' && !Array.isArray(value) ? value : {}) || {}} onChange={change} filaments={filaments} /></fieldset>;
  if (schema.type === 'boolean') return <label className="check"><input type="checkbox" checked={value === true} onChange={e => change(e.target.checked)}/>{human(name)}</label>;
  if (schema.type === 'array' && schema.minItems === schema.maxItems && [2, 3].includes(schema.minItems || 0) && schema.items?.type === 'number') {
    const parts = (Array.isArray(value) ? value : seed(schema, name)) as number[];
    return <fieldset><legend>{human(name)}{name === 'offset' ? ' (mm)' : name === 'degrees' ? ' (degrees)' : ''}</legend><div className="vector-fields">{parts.map((n, i) => <label key={i}>{['X','Y','Z'][i]} <input required step="any" type="number" min={schema.items?.minimum} max={schema.items?.maximum} value={Number.isFinite(n) ? n : ''} onChange={e => change(parts.map((before, j) => i === j ? e.target.valueAsNumber : before))} /></label>)}</div></fieldset>;
  }
  if (name === 'filamentIds' && schema.type === 'array') {
    const ids = Array.isArray(value) ? value : [];
    return <fieldset><legend>Logical palette (up to {schema.maxItems})</legend>
      {filaments.length ? filaments.map(f => <label className="check palette-line" key={f.id}>
        <input type="checkbox" checked={ids.includes(f.id)} disabled={!ids.includes(f.id) && ids.length >= (schema.maxItems || 4)}
          onChange={e => change(e.target.checked ? [...ids, f.id] : ids.filter(id => id !== f.id))}/>
        <i aria-hidden="true" style={{ backgroundColor: f.color }}/><span>{swatchName(f)} · {f.material}</span>
      </label>) : <p className="muted small">Add logical filaments using Set Logical Filament first.</p>}
    </fieldset>;
  }
  if (schema.type === 'array') return <label>{human(name)} <input value={Array.isArray(value) ? value.join(', ') : String(value || '')} onChange={e => change(e.target.value.split(',').map(v => schema.items?.type === 'number' ? Number(v) : v.trim()))} placeholder="Comma-separated values" /></label>;
  if (schema.type === 'number' || schema.type === 'integer') {
    const couponLabel = Object.hasOwn(couponLabels, name) ? couponLabels[name] : undefined;
    return <label>{couponLabel ?? human(name)} <input type="number" required={!!couponLabel && required} step={schema.multipleOf ?? (schema.type === 'integer' ? 1 : 'any')} min={schema.minimum} max={schema.maximum} value={typeof value === 'number' && Number.isFinite(value) ? value : ''} onChange={e => change(e.target.valueAsNumber)}/></label>;
  }
  if (name === 'filamentId' && value === undefined && filaments.length) return <label>Logical filament <select value="" onChange={e => change(e.target.value)}><option value="">Choose a logical filament</option>{filaments.map(f => <option key={f.id} value={f.id}>{f.id} · {f.material}</option>)}</select></label>;
  return <label>{human(name)} <input type={name === 'color' ? 'color' : 'text'} value={String(value ?? (name === 'color' ? '#a4edcd' : ''))} maxLength={schema.maxLength} onChange={e => change(e.target.value)}/></label>;
}
function ParameterFields({ schema, values, onChange, filaments }: { schema: Parameter; values: Record<string, FormValue>; onChange: (values: Record<string, FormValue>) => void; filaments: Scene['filaments'] }) {
  if (schema.oneOf?.length && schema.oneOf.every(v => v.properties)) {
    const discriminator = Object.keys(schema.oneOf[0].properties!)[0];
    const match = schema.oneOf.find(v => v.properties![discriminator].enum?.[0] === values[discriminator]) || schema.oneOf[0];
    const variant = match.properties![discriminator].enum![0];
    const { [discriminator]: _omit, ...fields } = match.properties!;
    return <><label>{human(discriminator)} <select value={variant} onChange={e => {
      const selected = schema.oneOf!.find(v => v.properties![discriminator].enum?.[0] === e.target.value)!;
      onChange({ ...(seed(selected, '') as Record<string, FormValue>), [discriminator]: e.target.value });
    }}>{schema.oneOf.map(v => <option key={v.properties![discriminator].enum![0]} value={v.properties![discriminator].enum![0]}>{human(v.properties![discriminator].enum![0])}</option>)}</select></label>
      <ParameterFields schema={{ ...match, properties: fields }} values={values} onChange={next => onChange({ ...next, [discriminator]: variant })} filaments={filaments}/></>;
  }
  return <>{Object.entries(schema.properties || {}).map(([key, child]) => <FieldValue key={key} name={key} schema={child} required={schema.required?.includes(key)} value={values[key] ?? (schema.required?.includes(key) ? seed(child, key) : undefined)} filaments={filaments} change={value => onChange({ ...values, [key]: value })}/>)}</>;
}
function complete(schema: Parameter, values: Record<string, FormValue>): Record<string, FormValue> {
  if (schema.oneOf?.every(v => v.properties) && schema.oneOf.length) {
    const field = Object.keys(schema.oneOf[0].properties!)[0];
    const variant = schema.oneOf.find(v => v.properties![field].enum![0] === values[field]) || schema.oneOf[0];
    return complete(variant, { ...values, [field]: variant.properties![field].enum![0] });
  }
  return Object.fromEntries(Object.entries(schema.properties || {}).flatMap(([k, s]) => {
    if (!Object.hasOwn(values, k) && !schema.required?.includes(k)) return [];
    const v = values[k] ?? (values[k] === null ? null : seed(s, k));
    return [[k, s.type === 'object' && v && typeof v === 'object' && !Array.isArray(v) ? complete(s, v) : v]];
  }));
}

const asRecord = (value: unknown): Record<string, unknown> | undefined =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;

type RepairChange = Record<string, unknown> & { objectId: string };

function repairComparison(diagnostics: unknown) {
  if (!Array.isArray(diagnostics)) return;
  return diagnostics.map(asRecord).find((item): item is RepairChange => item?.code === 'GEOMETRY_CHANGE'
    && typeof item.objectId === 'string' && (item.operation === 'repair' || item.operation === 'removeComponents' || item.operation === 'remesh'));
}

const finite = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n);
const xyz = (row: unknown): row is number[] => Array.isArray(row) && row.length === 3 && row.every(finite);
const retainedSolid = (object?: SceneObject) => object?.kind === 'imported_solid' && typeof object.solidAssetId === 'string'
  && !!object.solidAssetId && typeof object.solidRevision === 'string' && /^[a-f0-9]{64}$/.test(object.solidRevision);

function solidBoundsReadback(report: Record<string, unknown> | undefined, item: Record<string, unknown> | undefined,
  object: SceneObject | undefined, plate: Scene['plates'][number] | undefined) {
  if (report?.method !== SOLID_BOUNDS_METHOD || report.mode !== SOLID_BOUNDS_MODE || item?.surface !== 'brep'
    || !['capped-cylinder', 'straight-edged-planar'].includes(String(item.family)) || !object || !retainedSolid(object)
    || item.objectId !== object.objectId || !plate?.objectIds.includes(object.objectId) || item.plate !== plate.id
    || item.geometryRevision !== object.geometryRevision || item.solidRevision !== object.solidRevision
    || !Array.isArray(item.matrix) || item.matrix.length !== 16 || !item.matrix.every((n, i) => finite(n) && n === object.matrix[i])) return;
  const { bounds, dimensions } = item;
  if (!Array.isArray(bounds) || bounds.length !== 2 || !xyz(bounds[0]) || !xyz(bounds[1]) || !xyz(dimensions)) return;
  const [lo, hi] = bounds;
  if (!dimensions.every((d, i) => lo[i] >= -1_000_000 && hi[i] <= 1_000_000 && d > 0 && d === hi[i] - lo[i])) return;
  return { name: object.name, lo, hi, dimensions };
}

function FitCouponReview({ object, draft = false }: { object: SceneObject; draft?: boolean }) {
  const graph = asRecord(object.featureGraph);
  if (object.kind !== 'parametric' || graph?.schemaVersion !== 1 || graph.base !== 'template' || graph.type !== 'fitCoupon'
    || !Array.isArray(graph.features) || graph.features.length) return null;
  const facts = asRecord(asRecord(object.geometryReport)?.fitCoupon);
  const rows = [
    ['Peg diameter', facts?.pegDiameterMm], ['Hole diameter', facts?.holeDiameterMm],
    ['Diametral clearance', facts?.diametralClearanceMm], ['Center spacing', facts?.centerSpacingMm],
  ] as const;
  if (!rows.every(([, value]) => finite(value) && value >= 0)) return null;
  const title = draft ? 'Fit coupon preview' : 'Nominal fit coupon';
  return <section className="stack small" aria-label={title}>
    <h3>{title}</h3>
    <dl>{rows.map(([label, value]) => <div className="timeline-row" key={label}>
      <dt>{label}</dt><dd style={{ margin: 0, textAlign: 'right', whiteSpace: 'nowrap' }}><strong>{mm(value as number)} mm</strong></dd>
    </div>)}</dl>
    <p className="muted small">Unscaled design values, not placed dimensions or measured fit. Measure the printed pieces before relying on their fit.</p>
  </section>;
}

const count = (n: unknown) => finite(n) && Number.isSafeInteger(n) && n >= 0 ? n : undefined;
const formatCount = (n?: number) => n?.toLocaleString('en-SG') ?? 'Unknown';
const repairNumber = (n: number) => n > 0 && (n < 0.01 || n >= 1e9) ? n.toExponential(3) : mm(n);

function repairMetrics(snapshot: unknown) {
  const side = asRecord(snapshot);
  const dims = side?.dimensions;
  const volume = side?.placedVolumeMm3;
  return [
    Array.isArray(dims) && dims.length === 3 && dims.every(n => finite(n) && n >= 0) ? `${dims.map(repairNumber).join(' × ')} mm` : 'Unknown',
    formatCount(count(side?.components)),
    finite(volume) && volume > 0 ? `${repairNumber(volume)} mm³` : 'Unknown',
    formatCount(count(side?.triangles)),
  ];
}

function RepairComparison({ change, name, revision }: { change: RepairChange; name: string; revision: number }) {
  const before = repairMetrics(change.before), after = repairMetrics(change.after);
  const added = count(change.addedFaces), removed = count(change.removedFaces);
  const delta = finite(change.faceDelta) && Number.isSafeInteger(change.faceDelta) ? change.faceDelta : undefined;
  return <section className="repair-comparison stack" aria-label="Repair comparison">
    <div><h3>Repair comparison</h3><p className="muted small">{name} · Revision {revision}</p></div>
    <table>
      <thead><tr><th scope="col">Metric</th><th scope="col">Before</th><th scope="col">After</th></tr></thead>
      <tbody>{['Dimensions (X × Y × Z)', 'Shared-edge components', 'Placed volume', 'Triangles'].map((label, index) =>
        <tr key={label}><th scope="row">{label}</th><td>{before[index]}</td><td>{after[index]}</td></tr>)}</tbody>
    </table>
    <p className="small">{added !== undefined && removed !== undefined
      ? <>Triangles added: {formatCount(added)} · Triangles removed: {formatCount(removed)}</>
      : <>Net triangle-count change: {delta !== undefined && delta > 0 ? '+' : ''}{formatCount(delta)} (not a face-by-face diff).</>}</p>
    <p className="muted small">Volume is estimated only for closed, consistently wound meshes with positive signed volume.
      Shell overlap and self-intersections aren’t checked. This comparison does not establish printability.</p>
  </section>;
}

function preservationSource(report: unknown, fallback: string, importedSettings?: unknown) {
  const record = asRecord(report);
  const settings = asRecord(importedSettings ?? record?.importedSettings);
  const features = Array.isArray(report) ? report : record?.features;
  const warnings = Array.isArray(features) ? features.flatMap((entry: unknown) => {
    const feature = asRecord(entry);
    const status = feature && ('status' in feature ? feature.status : feature.disposition);
    if (status !== 'unsupported' && status !== 'invalidated') return [];
    const name = typeof feature?.feature === 'string' ? human(feature.feature) : 'Some source content';
    return [typeof feature?.detail === 'string' && feature.detail ? feature.detail : `${name}: ${status}.`];
  }) : [];
  if (!warnings.length && Array.isArray(record?.originalOnlyParts) && record.originalOnlyParts.length) {
    warnings.push('Unparsed archive parts are retained only in the original file.');
  }
  if (settings && Object.keys(settings).length) warnings.push('Imported settings are retained for inspection only.');
  const name = typeof record?.originalFilename === 'string' && record.originalFilename ? record.originalFilename : fallback;
  return { name, warnings, data: importedSettings && settings ? { ...record, ...(Array.isArray(report) ? { features: report } : {}), importedSettings: settings } : report };
}

export function PreservationReports({ scene }: { scene: Scene }) {
  const additional = Array.isArray(scene.additionalPreservation) ? scene.additionalPreservation : [];
  const sources = [preservationSource(scene.preservation, 'Project report', scene.importedSettings),
    ...additional.map((report, i) => preservationSource(report, `Additional source ${i + 1}`))].filter(source => source.data != null);
  const flagged = sources.filter(source => source.warnings.length);
  return <section className="stack" aria-label="Preservation review">
    {!!flagged.length && <div className="notice warning"><div className="stack">
      <div><strong>Project-wide preservation review</strong><small>This review applies to every plate. Local slicing uses only the approved profile. Originals are retained.</small></div>
      {flagged.map(({ name, warnings }, i) => <div key={i}><strong>{name}</strong>{warnings.map((text, j) => <small key={j}>{text}</small>)}</div>)}
    </div></div>}
    <details className="details"><summary>Preservation report <ChevronDown size={14}/></summary>
      {sources.length ? sources.map(({ name, data }, i) => <div key={i} style={{ overflowWrap: 'anywhere' }}><strong>{name}</strong><pre>{JSON.stringify(data, null, 2)}</pre></div>) : <p className="muted small">No import report yet.</p>}
    </details>
  </section>;
}

export function savedEditProject(job: Job | undefined) {
  if (job?.kind !== 'edit' || job.state !== 'completed' || !/^[0-9a-f]{32}$/.test(job.id)) return undefined;
  const result = job.result;
  const base = result?.baseRevision, applied = result?.appliedRevision;
  if (result?.previewId !== job.id || typeof result.projectId !== 'string' || !/^[0-9a-f]{32}$/.test(result.projectId)
      || typeof base !== 'number' || !Number.isSafeInteger(base) || base < 1 || typeof result.stale !== 'boolean'
      || !(applied === null || (typeof applied === 'number' && Number.isSafeInteger(applied) && applied > base))) return undefined;
  return result.projectId;
}

type WorkspaceProps = { projectId: string; onLibrary: () => void; onPrepare: () => void };
type Recovery = { job: Job; refresh: () => Promise<unknown>; onClose: () => void };

export function SavedEditWorkspace({ jobId, onClose, ...props }: WorkspaceProps & { jobId: string; onClose: () => void }) {
  const receipt = useQuery({ queryKey: ['saved-edit', props.projectId, jobId], refetchOnMount: 'always',
    queryFn: ({ signal }) => api<Job>(`/jobs/${jobId}`, { signal }) });
  if (!receipt.isError && !receipt.isFetchedAfterMount) return <Loading text="Opening the saved preview…"/>;
  const job = receipt.data;
  const draft = asRecord(job?.result?.scene);
  const planar = isPlanarMode(job?.result?.measurementMode);
  if (receipt.isError || job?.id !== jobId || savedEditProject(job) !== props.projectId
      || (!planar && (!Array.isArray(draft?.objects) || !Array.isArray(draft?.plates) || !Array.isArray(draft?.filaments)
        || !Array.isArray(job.result?.changes)))) {
    return <div className="page"><div className="panel inset stack">
      {receipt.isError ? <ErrorNotice error={receipt.error}/>
        : <p role="status">This saved preview is not available for this project.</p>}
      <div><button className="quiet" onClick={onClose}>Return to project</button></div>
    </div></div>;
  }
  return <Workspace {...props} recovery={{ job, onClose, refresh: receipt.refetch }}/>;
}

export default function Workspace({ projectId, onLibrary, onPrepare, recovery }: WorkspaceProps & { recovery?: Recovery }) {
  const projectQuery = useGet<Project>(`/projects/${projectId}`, 4000, recovery ? 'always' : true);
  const operations = useGet<Operation[]>(recovery ? undefined : '/operations');
  const history = useGet<Schemas['RevisionEntry'][]>(`/projects/${projectId}/history`);
  const project = projectQuery.data;
  const [selection, setSelection] = useState<string[]>([]);
  const [facePick, setFacePick] = useState<{ key: string; indices: number[] } | null>(null);
  const [points, setPoints] = useState<number[][]>([]);
  const [measureBy, setMeasureBy] = useState<MeasureMode>('bounds');
  const [textureSourcePreview, setTextureSourcePreview] = useState<string | null>(null);
  const [plate, setPlate] = useState(recovery ? '' : '1');
  const [group, setGroup] = useState('Place');
  const [operation, setOperation] = useState('move');
  const [params, setParams] = useState<Record<string, FormValue>>(defaults.move);
  const [namedDraft, setNamedDraft] = useState<{ target: string; values: Record<string, FormValue> } | null>(null);
  const [assignmentTarget, setAssignmentTarget] = useState<'object' | 'part'>('object');
  const [partDraft, setPartDraft] = useState<{ target: string; filamentId: string | null } | null>(null);
  const [panel, setPanel] = useState<'tools' | 'history' | 'assistant' | 'import'>('tools');
  const [pending, setPending] = useState<{ job: Job; part?: PartBinding; measurement: boolean } | null>(null);
  const measurementView = useRef(0);
  const [exportJob, setExportJob] = useState<Job | null>(null);
  const livePreview = useJob(pending?.job ?? null);
  const preview = recovery?.job ?? livePreview;
  const exported = useJob(exportJob);
  const action = useAction();
  const tools = operations.data || [];
  const chosen = tools.find(op => op.operation === operation);
  const review = preview?.state === 'completed' && (preview.result?.scene || isPlanarMode(preview.result?.measurementMode)) ? preview.result : null;
  const appliedRevision = typeof review?.appliedRevision === 'number' ? review.appliedRevision : null;
  const stale = !!review && (review.stale === true || review.baseRevision !== project?.currentRevision);
  const measurement = asRecord(review?.measurements);
  const solidRow = Array.isArray(measurement?.objects) && measurement.objects.length === 1 ? asRecord(measurement.objects[0]) : undefined;
  const planarReport = isPlanarMode(review?.measurementMode) || isPlanarMode(measurement?.mode) || measurement?.method === PLANAR_METHOD;
  const readOnlyMeasurement = !!measurement || planarReport;
  const solidReport = planarReport || measurement?.mode === SOLID_BOUNDS_MODE || measurement?.method === SOLID_BOUNDS_METHOD || solidRow?.surface === 'brep';
  const faceAreas = Array.isArray(measurement?.objects) ? measurement.objects.flatMap((item: unknown) => {
    const area = asRecord(item)?.selectedAreaMm2;
    return typeof area === 'number' && Number.isFinite(area) ? [area] : [];
  }) : [];
  // Measurements and historical settled previews don't replace the saved model view.
  const draftScene = !readOnlyMeasurement && !stale && appliedRevision === null && review?.scene ? review.scene as Scene : null;
  const changes = (planarReport ? [] : review?.changes || []) as Array<{ objectId: string; change: string; dimensions?: number[]; previousDimensions?: number[] }>;
  const scene = project?.scene;
  const changedId = recovery ? (solidReport && typeof solidRow?.objectId === 'string' ? solidRow.objectId : changes[0]?.objectId) : undefined;
  const affectedPlate = changedId && (draftScene?.plates.find(p => p.objectIds.includes(changedId))
    ?? scene?.plates.find(p => p.objectIds.includes(changedId)))?.id;
  const resolvedPlate = scene?.plates.find(p => p.id === (plate || affectedPlate)) ?? scene?.plates[0];
  const objects = scene?.objects.filter(o => resolvedPlate?.objectIds.includes(o.objectId)) || [];
  const offersPart = operation === 'assignFilament' && chosen?.selectionKinds.includes('part');
  const partMode = offersPart && assignmentTarget === 'part';
  const parts = partMode && scene ? partOptions(objects, scene.filaments) : [];
  const partKey = (part: PartOption) => JSON.stringify([projectId, project?.currentRevision, resolvedPlate?.id,
    part.object.objectId, part.partId, part.object.geometryRevision, part.filamentId]);
  const selectedPart = partMode && partDraft ? parts.find(part => partDraft.target === partKey(part)) : undefined;
  const nextPartFilament = selectedPart ? partDraft!.filamentId : null;
  const editedId = draftScene && Array.isArray(changes) && changes.length === 1 && changes[0]?.change === 'updated' ? changes[0].objectId : undefined;
  const editedPlate = editedId ? scene?.plates.find(p => p.objectIds.includes(editedId)) : undefined;
  const editedPart = editedPlate && scene ? partOptions(scene.objects.filter(o => editedPlate.objectIds.includes(o.objectId)), scene.filaments)
    .find(part => part.object.objectId === editedId) : undefined;
  const partReview = scene && draftScene && editedPlate && editedPart ? partChange(scene, draftScene, editedPlate.id, editedPart) : undefined;
  const knownPartPreview = !pending?.part || (!!partReview && samePartChange(partReview.binding, pending.part)
    && preview?.id === pending.job.id && savedEditProject(preview) === projectId);
  const onPartPlate = !partReview || partReview.binding.plate === resolvedPlate?.id;
  const previewScene = knownPartPreview && onPartPlate ? draftScene : null;
  const canApply = !!review && !readOnlyMeasurement && !stale && appliedRevision === null && !action.busy && knownPartPreview && onPartPlate;
  const partPickerBusy = action.busy || !!draftScene || preview?.state === 'queued' || preview?.state === 'running';
  const chosenObjects = selection.map(key => objects.find(o => o.objectId === key)).filter((o): o is SceneObject => !!o);
  const active = partMode ? selectedPart?.object : chosenObjects[0] || objects[0];
  const currentObjects = !partMode && chosenObjects.length ? chosenObjects : active ? [active] : [];
  // Highlight the reviewed instance in the draft, not in the saved selection
  // used by exports and other tools.
  const draftFocus = previewScene && partReview ? editedPart?.object : undefined;
  const viewportSelection = draftFocus ?? active;
  const measuredObject = recovery ? objects.find(o => o.objectId === solidRow?.objectId) : currentObjects.length === 1 ? active : undefined;
  const solidReading = !stale && solidReport && !planarReport ? solidBoundsReadback(measurement, solidRow, measuredObject, resolvedPlate) : undefined;
  const planarReading = planarReport && !stale && preview && project && measuredObject && resolvedPlate
    ? readPlanarReport(preview, preview.id, { projectId, revision: project.currentRevision, plate: resolvedPlate.id, object: measuredObject }) : undefined;
  const singleDraftObject = changes.length === 1 ? previewScene?.objects.find(o => o.objectId === changes[0].objectId) : undefined;
  const repairChange = planarReport ? undefined : repairComparison(review?.diagnostics);
  const paletteReview = planarReport ? undefined : review?.paletteReview as TexturePaletteReview | undefined;
  const textureReview = paletteReview?.texture;
  const texturePreviewId = previewScene && textureReview && typeof review?.previewId === 'string' ? review.previewId : null;
  const showTextureSource = !!texturePreviewId && texturePreviewId === textureSourcePreview;
  const visibleObjects = previewScene?.objects.filter(o => previewScene.plates.find(p => p.id === resolvedPlate?.id)?.objectIds.includes(o.objectId))
    .map(o => showTextureSource && o.objectId === changes[0]?.objectId && typeof o.textureAssetId === 'string'
      ? { ...o, previewAssetId: o.textureAssetId } : o) || objects;
  const coarse = window.matchMedia('(pointer: coarse)').matches;
  const triangles = (item: SceneObject) => Number((item.geometryReport as { triangles?: number } | undefined)?.triangles || 0);
  const outlineOnly = coarse && visibleObjects.reduce((sum, item) => sum + triangles(item), 0) > 160_000;
  const surfacePicking = !outlineOnly && !previewScene;
  const isMeasuring = operation === 'measure';
  const measureFaces = isMeasuring && measureBy === 'area';
  const measureSolid = isMeasuring && measureBy === SOLID_BOUNDS_MODE;
  const supportsSolid = chosen?.measurementModes?.[SOLID_BOUNDS_MODE]?.properties?.mode?.enum?.includes(SOLID_BOUNDS_MODE);
  const measurePlanar = isMeasuring && measureBy === PLANAR_AREA;
  const supportsPlanar = [PLANAR_LIST, PLANAR_AREA].every(mode => chosen?.measurementModes?.[mode]?.properties?.mode?.enum?.includes(mode));
  const planarObject = chosenObjects.length === 1 ? chosenObjects[0] : undefined;
  const planarScope = measurePlanar && supportsPlanar && project && resolvedPlate && planarObject && retainedSolid(planarObject)
    ? { projectId, revision: project.currentRevision, plate: resolvedPlate.id, object: planarObject } : undefined;
  const planarKey = planarScope ? JSON.stringify([projectId, planarScope.revision, planarScope.plate, planarScope.object.objectId,
    planarScope.object.geometryRevision, planarScope.object.solidRevision, planarScope.object.solidAssetId, planarScope.object.matrix]) : 'no-planar-selection';
  const isFace = measureFaces || (chosen?.selectionKinds.length === 1 && chosen.selectionKinds[0] === 'face_set');
  const selectionCount = chosen?.maximumSelections === 0 ? 0 : currentObjects.length;
  const isTextureOperation = operation === 'mapTexturePalette';
  const paletteMissing = ['reducePalette', 'mapTexturePalette'].includes(operation) && (!Array.isArray(params.filamentIds) || !params.filamentIds.length);
  const faceKey = (o: SceneObject) => JSON.stringify([projectId, project?.currentRevision, o.objectId, o.geometryRevision]);
  const faces = isFace && surfacePicking && active && facePick?.key === faceKey(active) ? facePick.indices : EMPTY_FACES;
  const wrongKind = !!chosen && chosen.maximumSelections > 0 && currentObjects.some(o => !chosen.geometryKinds.includes(o.kind));
  const editingNamed = operation === 'setParameters';
  const namedTarget = editingNamed && active && selectionCount === 1 && !wrongKind ? faceKey(active) : null;
  const namedSchema = editingNamed ? chosen?.parameterSchema.properties?.parameters : undefined;
  const storedNamed = namedTarget ? asRecord(asRecord(active?.featureGraph)?.parameters) : undefined;
  const namedKeys = Object.keys(namedSchema?.properties || {}).filter(key => finite(storedNamed?.[key]));
  const savedNamed: Record<string, FormValue> = Object.fromEntries(namedKeys.map(key => [key, storedNamed![key] as number]));
  const formSchema = namedSchema ? { ...chosen!.parameterSchema, properties: { parameters: {
    ...namedSchema, properties: Object.fromEntries(namedKeys.map(key => [key, namedSchema.properties![key]])),
  } } } : chosen?.parameterSchema;
  const formValues = !editingNamed ? params : namedTarget && namedDraft?.target === namedTarget ? namedDraft.values : { parameters: savedNamed };
  const editedNamed = asRecord(formValues.parameters);
  const namedPatch = Object.fromEntries(namedKeys.flatMap(key =>
    editedNamed?.[key] === savedNamed[key] ? [] : [[key, editedNamed?.[key] as number]]));
  const namedReady = !editingNamed || (Object.keys(namedPatch).length > 0 && Object.values(namedPatch).every(finite));
  const couponReady = operation !== 'createFitCoupon' || (finite(params.pegDiameter) && finite(params.diametralClearance));
  const solidReady = !measureSolid || (supportsSolid && selectionCount === 1 && retainedSolid(active));
  const partReady = !partMode || (!!selectedPart && nextPartFilament !== selectedPart.filamentId
    && (nextPartFilament === null || !!scene?.filaments.some(f => f.id === nextPartFilament)));
  const canSubmit = !recovery && !measurePlanar && !!chosen && !partPickerBusy
    && selectionCount >= chosen.minimumSelections && selectionCount <= chosen.maximumSelections && !wrongKind && !paletteMissing && namedReady && couponReady && solidReady && partReady
    && (!isFace || (selectionCount === 1 && !!faces.length)) && (!isTextureOperation || !!active?.textureAssetId);
  useEffect(() => { setFacePick(null); setPoints([]); }, [project?.currentRevision, projectId, resolvedPlate?.id, outlineOnly]);
  useEffect(() => { setNamedDraft(null); }, [namedTarget]);
  useEffect(() => { setPartDraft(null); }, [project?.currentRevision, projectId, resolvedPlate?.id]);

  function leaveMeasurementView() {
    // Keep the saved receipt in History, but don't display it after changing tools or modes.
    measurementView.current += 1;
    setPending(old => old?.measurement ? null : old);
  }
  function choose(op: string) {
    if (isMeasuring && op !== operation) leaveMeasurementView();
    setOperation(op); setParams(defaults[op] || {}); setNamedDraft(null);
    setFacePick(null); setPoints([]); setAssignmentTarget('object'); setPartDraft(null);
  }
  function choosePart(objectId: string) {
    if (partPickerBusy) return;
    const option = parts.find(part => part.object.objectId === objectId);
    setPartDraft(option ? { target: partKey(option), filamentId: option.filamentId } : null);
  }
  function clicked(pick: ViewportPick) {
    const { objectId } = pick;
    const obj = objects.find(o => o.objectId === objectId);
    if (!obj || draftScene) return;
    if (partMode) { choosePart(objectId); return; }
    const surface = surfacePicking && pick.kind === 'surface' ? pick : undefined;
    const face = surface?.face;
    if (isFace && face !== undefined) {
      const key = faceKey(obj);
      setFacePick(old => {
        const indices = old?.key === key ? old.indices : EMPTY_FACES;
        return { key, indices: indices.includes(face) ? indices.filter(i => i !== face) : [...indices, face] };
      });
    } else if (active?.objectId !== objectId) setFacePick(null);
    if (surface && isMeasuring && !measureFaces && !measureSolid && !measurePlanar) setPoints(current => current.length >= 2 ? [surface.point] : [...current, surface.point]);
    setSelection([objectId]);
  }
  async function begin(command: EditCommand, part?: PartBinding) {
    const measurement = command.operation === 'measure';
    const view = measurementView.current;
    const current = () => !measurement || view === measurementView.current;
    await action.run(async () => {
      try {
        const job = await post<Job>(`/projects/${projectId}/operations/preview`, command);
        if (current()) setPending({ job, part, measurement });
      } catch (error) { if (current()) throw error; }
    });
  }
  function dragMove(objectId: string, offset: number[]) {
    const obj = objects.find(item => item.objectId === objectId);
    if (!project || !obj || action.busy || preview) return;
    setGroup('Place'); setOperation('move'); setParams({ offset }); setPanel('tools');
    void begin({ commandId: id(), projectId, expectedRevision: project.currentRevision, operation: 'move', source: 'user',
      parameters: { offset }, selections: [{ objectId, geometryRevision: obj.geometryRevision, kind: 'object', elementIds: [] }] });
  }
  function command() {
    if (!project || !chosen || !canSubmit) return;
    if (partMode) {
      if (!selectedPart || !resolvedPlate) return;
      const { object, partId, filamentId } = selectedPart;
      const { objectId, geometryRevision } = object;
      void begin({ commandId: id(), projectId, expectedRevision: project.currentRevision, operation: 'assignFilament', source: 'user',
        parameters: { filamentId: nextPartFilament }, selections: [{ objectId, geometryRevision, kind: 'part', elementIds: [partId] }] },
      { plate: resolvedPlate.id, objectId, partId, geometryRevision, before: filamentId, after: nextPartFilament });
      return;
    }
    const candidates = chosen.maximumSelections > 0 ? currentObjects : [];
    const selections: NonNullable<EditCommand['selections']> = candidates.map(obj => ({ objectId: obj.objectId, geometryRevision: obj.geometryRevision,
      kind: isFace ? 'face_set' : 'object', elementIds: isFace ? faces.map(n => `f:${n}`) : [] }));
    const inParams: Record<string, FormValue> = measureSolid ? { mode: SOLID_BOUNDS_MODE, solidRevision: String(active?.solidRevision) }
      : measureFaces ? {} : editingNamed ? { parameters: namedPatch } : complete(chosen.parameterSchema, params);
    if (surfacePicking && points.length === 2 && isMeasuring && !measureFaces && !measureSolid) inParams.points = points;
    if (['createTemplate', 'createPrimitive', 'createFitCoupon', 'extrude'].includes(chosen.operation) && !inParams.plateId) inParams.plateId = resolvedPlate?.id || '1';
    void begin({ commandId: id(), projectId, expectedRevision: project.currentRevision, operation, source: 'user', parameters: inParams, selections });
  }
  async function restore(revision: number) {
    if (!project) return;
    await action.run(async () => {
      await post(`/projects/${projectId}/history/restore`, { revision, expectedRevision: project.currentRevision });
      await projectQuery.refetch(); await history.refetch(); setPending(null);
    });
  }
  function applyReview() {
    if (!canApply || !review) return;
    void action.run(async () => {
      const apply = () => post(`/projects/${projectId}/operations/apply`, { previewId: review.previewId, expectedRevision: review.baseRevision });
      if (recovery) {
        // Even if the HTTP reply is lost, reread the result; never repeat the edit automatically.
        try { await apply(); }
        finally { await Promise.all([projectQuery.refetch(), recovery.refresh()]); }
      } else {
        await apply();
        await projectQuery.refetch(); await history.refetch(); setPending(null);
      }
    });
  }
  if (recovery && projectQuery.isError) return <div className="page"><div className="panel inset stack">
    <ErrorNotice error={projectQuery.error}/><div><button className="quiet" onClick={recovery.onClose}>Return to project</button></div>
  </div></div>;
  if (!project || (recovery && !projectQuery.isFetchedAfterMount)) return projectQuery.error
    ? <ErrorNotice error={projectQuery.error}/> : <Loading text="Opening the project…"/>;
  return <div className="workspace">
    <header className="workspace-header">
      <div className="workspace-name"><button className="icon" aria-label="Back to library" onClick={onLibrary}><ArrowLeft size={19}/></button><div><div className="eyebrow">PROJECT WORKSPACE</div><h1>{project.title}</h1></div><Chip>REV {project.currentRevision}</Chip></div>
      <div className="workspace-actions">{!recovery && <button className="quiet" onClick={() => setPanel('import')}><Upload size={16}/> Add files</button>}<button onClick={onPrepare}>Prepare plate <ArrowRight size={17}/></button></div>
    </header>
    <PreservationReports scene={project.scene}/>
    <div className="workspace-body">
      <aside className="objects panel">
        <div className="panel-title"><Layers2 size={16}/> Scene</div>
        <label className="plate-select">Build plate<select value={resolvedPlate?.id || '1'} onChange={e => { setPlate(e.target.value); setSelection([]); setPartDraft(null); }}>{scene?.plates.map(p => <option key={p.id} value={p.id}>Plate {p.id}</option>)}</select></label>
        <div className="mini-title">OBJECTS <span>{objects.length}</span></div>
        {!objects.length && <p className="muted small">No objects on this plate.</p>}
        {objects.map(obj => <div className={`object-row ${currentObjects.includes(obj) ? 'selected' : ''}`} key={obj.objectId}>
          <button className="quiet" onClick={() => clicked({ kind: 'object', objectId: obj.objectId })} aria-pressed={active?.objectId === obj.objectId}
            disabled={partMode && (partPickerBusy || !parts.some(part => part.object.objectId === obj.objectId))}><Box size={16}/><span>{obj.name}<small>{obj.kind.replace('_', ' ')}</small></span></button>
          {!partMode && <input type="checkbox" checked={selection.includes(obj.objectId)} aria-label={`Add ${obj.name} to selection`} onChange={e => setSelection(selection => e.target.checked ? [...selection, obj.objectId] : selection.filter(key => key !== obj.objectId))}/>}
        </div>)}
        <div className="mini-title">LOGICAL FILAMENTS <span>{scene?.filaments.length || 0}</span></div>
        {scene?.filaments.map(f => <div className="palette-line" key={f.id}><i style={{ backgroundColor: f.color }} /> <span>{f.material} <small>{f.id}</small></span></div>)}
        {active && <><div className="object-dims"><span>BOUNDING SIZE</span><strong>{active.dimensions.map(mm).join(' × ')}</strong><small>millimetres · placed axes</small></div><FitCouponReview object={active}/>{!!active.geometryReport && <details className="details"><summary>Geometry checks</summary><pre>{JSON.stringify(active.geometryReport, null, 2)}</pre></details>}</>}
      </aside>
      <div className="workspace-stage">
        <Suspense fallback={<Loading text="Loading viewport…"/>}><Viewport objects={visibleObjects} selected={viewportSelection?.objectId} selectedFaces={faces} onSelect={clicked} onMove={!partMode && !isFace && !isMeasuring && !action.busy && !preview ? dragMove : undefined} revision={project.currentRevision} preview={!!previewScene} coarse={coarse} outlineOnly={outlineOnly}/></Suspense>
        <div className="stage-info"><span><Move3D size={14}/> RIGHT-HANDED · Z-UP</span><span>{objects.length} object{objects.length === 1 ? '' : 's'} · millimetres</span></div>
      </div>
      <aside className="inspector panel">
        {!recovery && <div className="inspector-tabs" aria-label="Inspector views"><button aria-label="Edit tools" title="Edit tools" aria-pressed={panel === 'tools'} onClick={() => setPanel('tools')}><DraftingCompass size={17}/></button><button aria-label="Revision history" title="Revision history" aria-pressed={panel === 'history'} onClick={() => setPanel('history')}><History size={17}/></button><button aria-label="AI assistant" title="AI assistant" aria-pressed={panel === 'assistant'} onClick={() => setPanel('assistant')}><Sparkles size={17}/></button><button aria-label="Import into project" title="Import into project" aria-pressed={panel === 'import'} onClick={() => setPanel('import')}><Upload size={17}/></button></div>}
        <ErrorNotice error={(recovery && appliedRevision !== null ? null : action.error) || operations.error}/>
        {!recovery && panel === 'tools' && <div className="inspector-content stack">
          <div className="panel-title"><DraftingCompass size={16}/> Edit tools</div>
          <div className="segmented" aria-label="Tool groups">{Object.keys(operationsByGroup).map(g => <button key={g} className="quiet" aria-pressed={group === g} onClick={() => { setGroup(g); choose(operationsByGroup[g][0]); }}>{g}</button>)}</div>
          <label>Operation <select value={operation} onChange={e => choose(e.target.value)}>{tools.filter(op => operationsByGroup[group].includes(op.operation)).map(op => <option key={op.operation} value={op.operation}>{op.name}</option>)}</select></label>
          {chosen?.description && <p className="muted small">{chosen.description}</p>}
          {isMeasuring && <label>Measure by<select value={measureBy} onChange={e => {
            const value = e.target.value;
            setMeasureBy(value === 'area' || value === SOLID_BOUNDS_MODE || value === PLANAR_AREA ? value : 'bounds');
            setFacePick(null); setPoints([]);
            leaveMeasurementView();
          }}><option value="bounds">Object bounds and point distance</option><option value="area">Face area</option>
            {supportsSolid && <option value={SOLID_BOUNDS_MODE}>Solid bounds (B-rep)</option>}
            {supportsPlanar && <option value={PLANAR_AREA}>Planar face area (B-rep)</option>}
          </select></label>}
          {measureSolid && <p className="small muted">{solidReady
            ? 'Uses the retained solid, not its triangles. Supports planar solids with straight edges and full capped cylinders with rigid, mirrored or uniformly scaled placement.'
            : 'Select one imported STEP solid with retained B-rep geometry.'}</p>}
          {isFace && <div className="notice">{measureFaces ? <Ruler size={16}/> : <Paintbrush size={16}/>} <div>
            <span>Click or tap faces on one object to select or deselect them. A bounding-box-only preview can't pick faces.</span>
            <small aria-live="polite">{faces.length} {faces.length === 1 ? 'face' : 'faces'} selected</small>
          </div></div>}
          {isTextureOperation && <p className="muted small">{active?.textureAssetId ? 'Choose up to four logical filaments of one material family. Review the draft before applying it. Existing paint stays in place.' : 'Select a mesh with a retained embedded display texture.'}</p>}
          {measurePlanar && <PlanarFaceTool key={planarKey} scope={planarScope} blocked={partPickerBusy}/>}
          {isMeasuring && !measureFaces && !measureSolid && !measurePlanar && <div className="notice"><Ruler size={16}/><span>{outlineOnly
            ? "This preview shows bounding boxes only. Surface points can't be picked here. Enter XYZ coordinates below for point distance."
            : previewScene ? 'Dismiss or apply the edit preview to pick surface points.'
            : `Click or tap two points on the mesh, or enter XYZ coordinates below. ${points.length === 2 ? `${mm(Math.hypot(...points[1].map((v, i) => v - points[0][i])))} mm` : `${points.length}/2 points`}`}
          </span></div>}
          {!measurePlanar && chosen && formSchema && <form className="stack" onSubmit={e => { e.preventDefault(); command(); }}>
            {offersPart && <label>Assignment target <select value={assignmentTarget} disabled={partPickerBusy} onChange={e => {
              setAssignmentTarget(e.target.value === 'part' ? 'part' : 'object'); setPartDraft(null); setParams({});
            }}><option value="object">Selected objects</option><option value="part">One part</option></select></label>}
            {partMode && <>
              <label>Part <select value={selectedPart?.object.objectId ?? ''} disabled={!parts.length || partPickerBusy} onChange={e => choosePart(e.target.value)}>
                <option value="">Choose a part on this plate</option>
                {parts.map(part => <option key={part.object.objectId} value={part.object.objectId}>{part.label}</option>)}
              </select></label>
              <label>Logical filament <select value={nextPartFilament ?? ''} disabled={!selectedPart || partPickerBusy} onChange={e => {
                if (selectedPart) setPartDraft({ target: partKey(selectedPart), filamentId: e.target.value || null });
              }}><option value="">{UNASSIGNED}</option>{scene?.filaments.map(f => <option key={f.id} value={f.id}>{logicalName(f)}</option>)}</select></label>
              <p className="muted small">{parts.length
                ? 'Pick one occurrence, even if several parts share a name or mesh. This changes a project assignment, not an AMS tray or a native multi-material setting.'
                : 'No assignable parts on this plate. Use Selected objects for a standalone mesh or solid.'}</p>
            </>}
            {!partMode && !measureFaces && !measureSolid && <ParameterFields schema={formSchema} values={formValues} onChange={values => {
              if (editingNamed) {
                if (namedTarget) setNamedDraft({ target: namedTarget, values });
              } else setParams(values);
            }} filaments={scene?.filaments || []}/>}
            {editingNamed && namedTarget && <p className="muted small">{namedKeys.length
              ? <>Editing {active?.name} · Revision {project.currentRevision}</>
              : 'No editable named dimensions are available.'}</p>}
            {!partMode && selectionCount < chosen.minimumSelections && <p className="muted small">Select at least {chosen.minimumSelections} object{chosen.minimumSelections === 1 ? '' : 's'}.</p>}
            {wrongKind && <p className="muted small">This operation is unavailable for the selected geometry kind.</p>}
            <button type="submit" disabled={!canSubmit}>{isMeasuring ? 'Measure selection' : 'Preview edit'} <ArrowRight size={16}/></button>
          </form>}
        </div>}
        {panel === 'assistant' && <div className="inspector-content stack">
          {partMode && <p className="muted small">Part picks are for local assignment. Switch to Selected objects to choose object context for the assistant.</p>}
          <Assistant project={project} selected={partMode ? undefined : chosenObjects[0]} onPropose={begin}/>
        </div>}
        {panel === 'import' && <div className="inspector-content"><ImportForm projectId={projectId} onOpen={() => { void projectQuery.refetch(); setPanel('tools'); }}/></div>}
        {panel === 'history' && <div className="inspector-content stack">
          <div className="panel-title"><History size={16}/> Revision history</div>
          <p className="muted small">Restoring a revision creates a new one. Original assets stay unchanged.</p>
          {(history.data || []).map(entry => <div className="timeline-row" key={entry.number}><div><Chip>R{entry.number}</Chip> <strong>{human(String(entry.operation.operation || 'Edit'))}</strong><small>{String(entry.operation.source || 'user').toUpperCase()} · {date(entry.createdAt)}</small></div>{entry.number !== project.currentRevision && <button className="quiet" onClick={() => void restore(entry.number)} disabled={action.busy}>Restore</button>}</div>)}
          <label>Export format<select id="workspace-export-format"><option value="project">Studio project &amp; history</option><option value="3mf">Editable 3MF</option><option value="stl">Selected object's local STL</option><option value="glb">Selected object's preview GLB</option><option value="step">Selected object's placed STEP</option></select></label>
          <button className="secondary" disabled={action.busy} onClick={() => void action.run(async () => setExportJob(await post<Job>('/exports', { projectId, revision: project.currentRevision, format: (document.querySelector('#workspace-export-format') as HTMLSelectElement).value, objectId: active?.objectId })))}>Create export</button>
          {exported && <JobState job={exported}/>}</div>}
        {preview && <div className="inspector-content stack preview-review">
          {recovery && <div className="panel-title">{readOnlyMeasurement ? 'Saved measurement' : 'Saved edit preview'} · R{String(review?.baseRevision)}</div>}
          <JobState job={preview} download={false}/>
          {review && <><div className="mini-title">{readOnlyMeasurement ? 'MEASUREMENT REPORT' : repairChange ? 'REPAIR PREVIEW' : 'REVIEW EXACT CHANGES'}</div>
          {appliedRevision !== null && !planarReport ? <p className="notice" role="status">This preview was applied as revision {appliedRevision}.</p>
            : stale && <div className="notice error">{readOnlyMeasurement ? 'This measurement used an older revision. Measure again for the current geometry.' : 'This preview used an older revision. Nothing was applied.'}</div>}
          {planarReading?.mode === PLANAR_AREA && <PlanarAreaView result={planarReading}/>}
          {planarReading?.mode === PLANAR_LIST && <SavedPlanarList result={planarReading}/>}
          {planarReport && !stale && !planarReading && <p className="notice warning" role="status">The saved planar measurement could not be verified. List planar faces again.</p>}
          {solidReading && <section className="stack" aria-label="Solid bounds result">
            <strong>{solidReading.dimensions.map(solidMm).join(' × ')} mm</strong>
            <p className="small">{solidReading.name}</p>
            <p className="small muted">B-rep · placed XYZ · mm (OCCT tolerance)</p>
            <p className="small">Minimum XYZ: {solidReading.lo.map(solidMm).join(', ')} mm<br/>Maximum XYZ: {solidReading.hi.map(solidMm).join(', ')} mm</p>
          </section>}
          {solidReport && !planarReport && !stale && !solidReading && <p className="notice warning" role="status">Solid bounds could not be verified for this selection.</p>}
          {!stale && !solidReport && faceAreas.length > 0 && <section className="stack" aria-label="Face area result">
            <strong>{mm(faceAreas.reduce((sum, area) => sum + area, 0))} mm²</strong>
            <p className="muted small">Area of the selected triangles in their placed mesh, not an analytic CAD surface.</p>
          </section>}
          {previewScene && partReview && <section className="stack" aria-label="Logical filament change">
            <strong>{partReview.label} · Plate {partReview.binding.plate}</strong>
            {(['before', 'after'] as const).map((when, i) => {
              const value = partReview.binding[when];
              const f = (i === 0 ? scene : previewScene)?.filaments.find(row => row.id === value);
              return <div className="palette-line" key={when}>{f && <i aria-hidden="true" style={{ backgroundColor: f.color }}/>}<span>{i === 0 ? 'Saved' : 'Draft'}: {f ? logicalName(f) : UNASSIGNED}</span></div>;
            })}
            <p className="muted small">Other parts keep their logical assignments. Existing face paint still takes precedence.</p>
          </section>}
          {draftScene && !knownPartPreview && <p className="notice warning" role="status">This draft does not match the selected part. Dismiss it and preview again.</p>}
          {draftScene && knownPartPreview && !onPartPlate && <p className="notice warning" role="status">Open plate {partReview?.binding.plate} to review this part assignment, or dismiss it.</p>}
          {singleDraftObject && <FitCouponReview object={singleDraftObject} draft/>}
          {previewScene && repairChange && <RepairComparison change={repairChange} revision={project.currentRevision}
            name={previewScene.objects.find(o => o.objectId === repairChange.objectId)?.name || repairChange.objectId.slice(0, 8)}/>}
          {changes.filter(c => c.objectId !== repairChange?.objectId).map(c => <div className="mini-result" key={c.objectId}>{c.change} {((previewScene?.objects || objects).find(o => o.objectId === c.objectId)?.name || c.objectId.slice(0, 8))}{c.dimensions && <small style={{ textTransform: 'none' }}>{c.previousDimensions ? `${c.previousDimensions.map(mm).join(' × ')} → ` : ''}{c.dimensions.map(mm).join(' × ')} mm</small>}</div>)}
          {!planarReport && (!repairChange || !stale) && Array.isArray(review.invalidated) && review.invalidated.length > 0 && <div className="notice warning">
            <span>{repairChange ? 'If applied, the listed selections or annotations will be invalidated.' : 'Topology changed. Review invalidated annotations before slicing.'}</span>
            <pre>{JSON.stringify(review.invalidated, null, 2)}</pre>
          </div>}
          {textureReview && paletteReview && <section className="stack" aria-label="Texture palette review">
            <div className="notice warning">Project preview only. Native filament routing for face paint is not verified.</div>
            <p>{textureReview.mappedFaces} of {textureReview.totalFaces} faces newly mapped. {textureReview.ambiguousFaces + textureReview.degenerateFaces} left unassigned by this edit; {textureReview.preservedPaintedFaces} existing assignments kept.</p>
            {paletteReview.slots.map(slot => {
              const f = previewScene?.filaments.find(item => item.id === slot.filamentId);
              return <div className="palette-line" key={slot.filamentId}><i aria-hidden="true" style={{ backgroundColor: f?.color }}/><span>{f ? swatchName(f) : slot.filamentId}: {slot.assignments} newly mapped</span></div>;
            })}
            <p className="muted small">Tool changes, purge and time are unknown. Use Paint Faces to correct individual triangles after applying.</p>
            <button type="button" className="secondary" disabled={!texturePreviewId} onClick={() => setTextureSourcePreview(showTextureSource ? null : texturePreviewId)}>{showTextureSource ? 'View palette draft' : 'View source texture'}</button>
          </section>}
          {(!repairChange || !stale) && !textureReview && !solidReport && !!(measurement || review.paletteReview || review.diagnostics) && <details className="details" open={(!!measurement && !faceAreas.length) || !!review.paletteReview}><summary><CircleHelp size={15}/> Findings</summary><pre>{JSON.stringify(measurement || review.paletteReview || review.diagnostics, null, 2)}</pre></details>}
          <div className="button-row">{!readOnlyMeasurement && <button disabled={!canApply} onClick={applyReview}>Apply edit</button>}
            <button className="quiet" onClick={recovery?.onClose ?? (() => setPending(null))}>Dismiss</button></div></>}
        </div>}
      </aside>
    </div>
  </div>;
}

export function ProjectLibrary({ onOpen }: { onOpen: (id: string) => void }) {
  const [search, setSearch] = useState('');
  const [collection, setCollection] = useState('');
  const [tag, setTag] = useState('');
  const [cursor, setCursor] = useState<string | null>(null);
  const [form, setForm] = useState<'create' | 'import' | undefined>();
  const action = useAction();
  const params = new URLSearchParams({ q: search, collection, tag });
  if (cursor) params.set('cursor', cursor);
  const path = `/projects/library?${params}`;
  const query = useGet<Schemas['ProjectLibraryPage']>(path);
  const reading = query.isPending || query.fetchStatus !== 'idle';
  const data = query.data;
  const page = !reading && query.isSuccess && Array.isArray(data?.items) && data.items.length <= 48
    && (data.nextCursor === null || (typeof data.nextCursor === 'string' && data.nextCursor !== cursor
      && /^[A-Za-z0-9_-]{1,384}$/.test(data.nextCursor))) ? data : null;
  const filtered = !!(search || collection || tag);
  function filter(value: string, limit: number, set: (value: string) => void) {
    // Match the API's Unicode code-point limits, not the DOM's UTF-16 maxLength.
    set(value.length <= limit ? value : Array.from(value).slice(0, limit).join(''));
    setCursor(null);
  }
  return <div className="page library">
    <header className="page-header"><div><div className="eyebrow">YOUR WORKSHOP</div><h1>Model library</h1><p>Original files, working models, and every revision in one place.</p></div><div className="page-actions"><button className="secondary" onClick={() => setForm(form === 'create' ? undefined : 'create')}>New project</button><button onClick={() => setForm(form === 'import' ? undefined : 'import')}><Upload size={17}/> Import model</button></div></header>
    {form === 'import' && <div className="panel inset composer"><div className="panel-title"><Upload size={17}/> Import local model</div><ImportForm onOpen={onOpen}/></div>}
    {form === 'create' && <form className="panel inset stack composer" onSubmit={e => { e.preventDefault(); const fields = new FormData(e.currentTarget); void action.run(async () => { const p = await post<Project>('/projects', { title: fields.get('title') }); onOpen(p.id); }); }}><label>Project name<input name="title" required maxLength={120} autoFocus placeholder="e.g. Workshop bracket"/></label><button type="submit" disabled={action.busy}>Create blank project</button></form>}
    <div className="filter-bar"><label>Search library<input type="search" value={search} placeholder="Find a project…" onChange={e => filter(e.target.value, 4096, setSearch)}/></label><label>Collection<input value={collection} onChange={e => filter(e.target.value, 120, setCollection)} placeholder="All collections"/></label><label>Tag<input value={tag} onChange={e => filter(e.target.value, 40, setTag)} placeholder="All tags"/></label></div>
    <ErrorNotice error={action.error}/>
    {(cursor || page?.nextCursor) && <nav className="button-row" aria-label="Library pages">
      {cursor && <button type="button" className="quiet" onClick={() => setCursor(null)}>Back to newest</button>}
      {page?.nextCursor && <button type="button" className="secondary" onClick={() => setCursor(page.nextCursor)}>{filtered ? 'Search older projects' : 'Show older projects'}</button>}
    </nav>}
    {reading ? <Loading text="Reading Library…"/> : !page ? <div className="panel inset stack">
      <ErrorNotice error={query.error || new Error('The Library did not return a usable page.')}/>
      {!cursor && <div><button className="quiet" onClick={() => void query.refetch()}>Retry Library read</button></div>}
    </div> : !page.items.length && <div className="panel"><Empty title={page.nextCursor ? 'No matches in this batch' : cursor ? 'No more matching projects' : 'No projects found'}>
      {page.nextCursor ? 'Continue to search older projects.' : cursor ? 'Return to the newest results or change the filters.' : filtered ? 'Try different search terms, collections or tags.' : 'Import a local file, start a CAD template in a blank project, or save a model from Discover.'}
    </Empty></div>}
    <LibraryCards key={path} path={path} records={page?.items || []} onOpen={onOpen}/>
  </div>;
}

function LibraryCards({ path, records, onOpen }: { path: string; records: Schemas['ProjectSummary'][]; onOpen: (id: string) => void }) {
  const [draft, setDraft] = useState<{ project: Project; read: number } | null>(null);
  const [opening, setOpening] = useState(false);
  const [detailError, setDetailError] = useState<unknown>(null);
  const requests = useRef<{ controller: AbortController | null; read: number }>({ controller: null, read: 0 });
  const action = useAction();
  const cache = useQueryClient();
  const active = draft?.project;
  useEffect(() => () => requests.current.controller?.abort(), []);
  async function openDetails(projectId: string) {
    requests.current.controller?.abort();
    const controller = new AbortController();
    const read = requests.current.read + 1;
    requests.current = { controller, read };
    setDraft(null);
    setDetailError(null);
    action.clear();
    setOpening(true);
    try {
      const project = await api<Project>(`/projects/${encodeURIComponent(projectId)}`, { signal: controller.signal });
      if (controller.signal.aborted) return;
      if (project?.id !== projectId || !Number.isSafeInteger(project.metaVersion) || project.metaVersion < 1) {
        throw new Error('Project details did not match the selected project.');
      }
      setDraft({ project, read });
    } catch (error) {
      if (!controller.signal.aborted) setDetailError(error);
    } finally {
      if (!controller.signal.aborted) setOpening(false);
    }
  }
  return <>
    <ErrorNotice error={detailError || action.error}/>
    {!!records.length && <div className="project-grid">{records.map(item => <article className="project-card panel" key={item.id}>
      <button className="project-visual" onClick={() => onOpen(item.id)} aria-label={`Open ${item.title}`}><Box size={42} strokeWidth={1.25}/><Chip>REV {item.currentRevision}</Chip></button>
      <div className="project-details"><h2><button className="text-button" onClick={() => onOpen(item.id)}>{item.title}</button></h2>
        <p>{item.collection || 'Unfiled'} · {date(item.updatedAt)}</p>
        {!!item.tags?.length && <div className="button-row">{item.tags.map(t => <Chip key={t}>{t}</Chip>)}</div>}
        <div className="spread"><button className="quiet" disabled={action.busy} onClick={() => void openDetails(item.id)}>Details</button><button className="icon" aria-label={`Open project ${item.title}`} onClick={() => onOpen(item.id)}><ArrowRight size={17}/></button></div>
      </div></article>)}</div>}
    {opening && <Loading text="Reading project details…"/>}
    {draft && active && <form className="panel inset stack composer" key={draft.read} onSubmit={e => { e.preventDefault(); const fields = new FormData(e.currentTarget); void action.run(async () => { await api(`/projects/${encodeURIComponent(active.id)}`, { method: 'PATCH', body: { title: fields.get('title'), collection: fields.get('collection') || null, tags: String(fields.get('tags')).split(',').map(s => s.trim()).filter(Boolean), expectedMetaVersion: active.metaVersion } }); setDraft(current => current === draft ? null : current); await cache.invalidateQueries({ queryKey: [path], exact: true }); }); }}>
      <div className="panel-title"><Box size={18}/> Project details</div><label>Project name<input name="title" defaultValue={active.title} required maxLength={120} /></label>
      <label>Collection<input name="collection" defaultValue={active.collection ?? ''} maxLength={120}/></label><label>Tags (comma-separated)<input name="tags" defaultValue={active.tags?.join(', ')}/></label>
      <OriginalFiles key={`${active.id}:${active.currentRevision}`} projectId={active.id} revision={active.currentRevision}/>
      <div className="button-row"><button type="submit" disabled={action.busy}>Save details</button><button type="button" className="quiet" onClick={() => setDraft(null)}>Close</button></div>
    </form>}
  </>;
}
