import { useState } from 'react';
import { id, post, useAction, useJob } from './api';
import type { EditCommand, Job, SceneObject } from './api';
import { ErrorNotice, JobState } from './components';

export const PLANAR_LIST = 'brepPlanarFaces';
export const PLANAR_AREA = 'brepFaceArea';
export const PLANAR_METHOD = 'occt-brep-planar-v1';
export type PlanarMode = typeof PLANAR_LIST | typeof PLANAR_AREA;
export type PlanarScope = { projectId: string; revision: number; plate: string; object: SceneObject };
type Face = { handle: string; ordinal: number; centroidMm: number[]; normal: number[]; innerLoops: number };
type Family = 'straight-edged-planar' | 'capped-cylinder';
type PlanarList = { mode: typeof PLANAR_LIST; family: Family; faces: Face[] };
type PlanarArea = { mode: typeof PLANAR_AREA; family: Family; face: Face; areaMm2: number; inventoryPreviewId: string };

const ID = /^[a-f0-9]{32}$/;
const SHA = /^[a-f0-9]{64}$/;
const HANDLE = /^bf1:(0|[1-9][0-9]{0,3}):[a-f0-9]{64}$/;
const MAX_MM = 1_000_000;
const maxArea = 8 * MAX_MM ** 2;
const maxFaces = 128;
const coordinate = new Intl.NumberFormat('en-SG', { maximumFractionDigits: 6 });
const readNumber = (n: number) => n !== 0 && Math.abs(n) < 1e-6 ? n.toExponential(5) : coordinate.format(n);
const record = (x: unknown): Record<string, unknown> | undefined => x && typeof x === 'object' && !Array.isArray(x) ? x as Record<string, unknown> : undefined;
const finite = (x: unknown): x is number => typeof x === 'number' && Number.isFinite(x);
const integer = (x: unknown): x is number => typeof x === 'number' && Number.isSafeInteger(x) && x >= 0;
const vec = (x: unknown, n: number): x is number[] => Array.isArray(x) && x.length === n && x.every(finite);
const keys = (x: Record<string, unknown>, fields: string[]) => Object.keys(x).length === fields.length && fields.every(k => Object.hasOwn(x, k));
const name = (face: Face) => `Face ${face.ordinal + 1}`;
const centre = (face: Face) => face.centroidMm.map(readNumber).join(', ');
export const isPlanarMode = (mode: unknown): mode is PlanarMode => mode === PLANAR_LIST || mode === PLANAR_AREA;

function parseFace(value: unknown): Face | undefined {
  const f = record(value);
  if (!f || !keys(f, ['handle', 'ordinal', 'centroidMm', 'normal', 'innerLoops'])) return;
  const { handle, ordinal, centroidMm, normal, innerLoops } = f;
  if (typeof handle !== 'string' || !HANDLE.test(handle) || !integer(ordinal) || ordinal > 4095 || !handle.startsWith(`bf1:${ordinal}:`)
      || !vec(centroidMm, 3) || centroidMm.some(n => Math.abs(n) > MAX_MM)
      || !vec(normal, 3) || Math.abs(normal.reduce((sum, n) => sum + n * n, 0) - 1) > 1e-10
      || !integer(innerLoops) || innerLoops > 4095) return;
  return { handle, ordinal, centroidMm, normal, innerLoops };
}

export function readPlanarReport(job: Job | null | undefined, id: string, scope: PlanarScope | undefined): PlanarList | PlanarArea | undefined {
  if (!scope || job?.id !== id || !ID.test(id) || job.kind !== 'edit' || job.state !== 'completed') return;
  const result = job.result, mode = result?.measurementMode;
  if (!result || !isPlanarMode(mode) || result.previewId !== id || result.projectId !== scope.projectId
      || result.baseRevision !== scope.revision || result.stale !== false || result.appliedRevision !== null || Object.hasOwn(result, 'scene')
      || !['changes', 'artifactIds', 'invalidated', 'diagnostics'].every(key => Array.isArray(result[key]) && result[key].length === 0)) return;
  const report = record(result.measurements);
  if (!report || !keys(report, ['mode', 'method', 'objects']) || report.mode !== mode || report.method !== PLANAR_METHOD
      || !Array.isArray(report.objects) || report.objects.length !== 1) return;
  const row = record(report.objects[0]);
  const { object, projectId, revision, plate } = scope;
  const fields = ['projectId', 'revision', 'plate', 'objectId', 'geometryRevision', 'solidRevision', 'matrix', 'surface', 'family'];
  if (!row || !keys(row, mode === PLANAR_LIST ? [...fields, 'faces'] : [...fields, 'face', 'inventoryPreviewId', 'areaMm2'])
      || row.projectId !== projectId || row.revision !== revision || row.plate !== plate || row.objectId !== object.objectId
      || object.kind !== 'imported_solid' || typeof object.solidAssetId !== 'string' || !object.solidAssetId
      || typeof object.solidRevision !== 'string' || !SHA.test(object.solidRevision) || row.solidRevision !== object.solidRevision
      || row.geometryRevision !== object.geometryRevision || row.surface !== 'brep'
      || (row.family !== 'straight-edged-planar' && row.family !== 'capped-cylinder')
      || !vec(row.matrix, 16) || !row.matrix.every((x, i) => x === object.matrix[i])) return;
  const { family } = row;
  const cap = (face: Face) => face.ordinal <= 2 && face.innerLoops === 0;
  if (mode === PLANAR_LIST) {
    if (!Array.isArray(row.faces) || row.faces.length < 1 || row.faces.length > maxFaces
        || (family === 'capped-cylinder' && row.faces.length !== 2)) return;
    const faces: Face[] = [];
    for (const value of row.faces) {
      const face = parseFace(value);
      if (!face || (family === 'capped-cylinder' ? !cap(face) || (faces.length > 0 && face.ordinal <= faces[0].ordinal)
        : face.ordinal !== faces.length)) return;
      faces.push(face);
    }
    return { mode, family, faces };
  }
  const face = parseFace(row.face);
  const { areaMm2, inventoryPreviewId } = row;
  if (face && (family !== 'capped-cylinder' || cap(face)) && finite(areaMm2) && areaMm2 > 0 && areaMm2 <= maxArea
      && typeof inventoryPreviewId === 'string' && ID.test(inventoryPreviewId) && inventoryPreviewId !== id) {
    return { mode, family, face, areaMm2, inventoryPreviewId };
  }
}

export function PlanarAreaView({ result }: { result: PlanarArea }) {
  return <section className="stack" aria-label="Planar face area result">
    <strong>{readNumber(result.areaMm2)} mm²</strong>
    <p className="small">{name(result.face)} · Centroid XYZ: {centre(result.face)} mm</p>
    <p className="small muted">B-rep · placed planar face · mm² (OCCT tolerance)</p>
  </section>;
}

export function SavedPlanarList({ result }: { result: PlanarList }) {
  return <section className="stack" aria-label="Saved native planar faces">
    <p className="small">{result.faces.length} supported planar {result.faces.length === 1 ? 'face' : 'faces'} in this saved list.</p>
    <ul className="small">{result.faces.map(face => <li key={face.handle}>{name(face)} · Centroid {centre(face)} mm</li>)}</ul>
    <p className="small muted">To measure a face, open the current Workspace and list planar faces there.</p>
  </section>;
}

export function PlanarFaceTool({ scope, blocked }: { scope?: PlanarScope; blocked: boolean }) {
  // Workspace keys the tool by the exact reviewed occurrence. A delayed receipt
  // can still be durable in History, but cannot reactivate an unmounted picker.
  const action = useAction();
  const [listed, setListed] = useState<Job | null>(null);
  const [chosen, setChosen] = useState('');
  const [attempt, setAttempt] = useState<{ job: Job; listId: string; face: Face; family: Family } | null>(null);
  const listJob = useJob(listed);
  const areaJob = useJob(attempt?.job ?? null);
  const loaded = listed && readPlanarReport(listJob, listed.id, scope);
  const list = loaded && loaded.mode === PLANAR_LIST ? loaded : undefined;
  const face = list?.faces.find(f => f.handle === chosen);
  const review = attempt && readPlanarReport(areaJob, attempt.job.id, scope);
  const area = review && review.mode === PLANAR_AREA && attempt && review.inventoryPreviewId === attempt.listId
    && review.family === attempt.family && JSON.stringify(review.face) === JSON.stringify(attempt.face) ? review : undefined;
  const waiting = [listJob, areaJob].some(job => job?.state === 'queued' || job?.state === 'running');
  const disabled = blocked || action.busy || waiting;

  function submit(mode: PlanarMode) {
    if (!scope || disabled || (mode === PLANAR_AREA && (!face || !listed))) return;
    const { projectId, revision, object } = scope;
    const selection = { kind: 'object' as const, objectId: object.objectId, geometryRevision: object.geometryRevision, elementIds: [] };
    const selected = mode === PLANAR_AREA && face && listed && list ? { listId: listed.id, face, family: list.family } : null;
    const parameters = { mode, solidRevision: object.solidRevision,
      ...(selected ? { inventoryPreviewId: selected.listId, faceHandle: selected.face.handle } : {}) };
    const body: EditCommand = { commandId: id(), projectId, expectedRevision: revision, source: 'user', operation: 'measure', selections: [selection], parameters };
    setAttempt(null);
    if (mode === PLANAR_LIST) { setListed(null); setChosen(''); }
    void action.run(async () => {
      const job = await post<Job>(`/projects/${projectId}/operations/preview`, body);
      if (job.kind !== 'edit' || !ID.test(job.id)) throw new Error('Studio did not return a usable measurement receipt. Check History before trying again.');
      if (selected) setAttempt({ job, ...selected });
      else setListed(job);
    });
  }

  return <div className="stack">
    <p className="muted small">{scope
      ? 'List supported planar faces on this retained solid. Pick from the list, not the mesh triangles. This does not edit the project.'
      : 'Select one imported STEP solid with retained B-rep geometry.'}</p>
    <button type="button" disabled={!scope || disabled} onClick={() => submit(PLANAR_LIST)}>List planar faces</button>
    {listJob && (!list || listJob.state !== 'completed') && <JobState job={listJob} download={false}/>}
    {listJob?.state === 'completed' && !list && <p className="notice warning" role="status">The saved planar face list could not be verified. List planar faces again.</p>}
    {list && <section className="stack" aria-label="Native planar face list">
      <label>Native planar face<select value={face?.handle ?? ''} disabled={disabled} onChange={e => { setChosen(e.target.value); setAttempt(null); }}>
        <option value="">Choose one native face</option>
        {list.faces.map(f => <option key={f.handle} value={f.handle}>{name(f)} · Centroid {centre(f)} mm</option>)}
      </select></label>
      {face && <p className="muted small">Outward normal XYZ: {face.normal.map(readNumber).join(', ')} · {face.innerLoops} inner {face.innerLoops === 1 ? 'loop' : 'loops'}</p>}
    </section>}
    <button type="button" disabled={!face || disabled} onClick={() => submit(PLANAR_AREA)}>Measure selection</button>
    {areaJob && <JobState job={areaJob} download={false}/>}
    {area && <PlanarAreaView result={area}/>}
    {areaJob?.state === 'completed' && !area && <p className="notice warning" role="status">The saved face area could not be verified. List planar faces again.</p>}
    <ErrorNotice error={action.error}/>
  </div>;
}
