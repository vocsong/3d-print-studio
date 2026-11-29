import { useId, useState } from 'react';
import { post, useAction, useJob } from './api';
import type { Job, SceneObject, Schemas } from './api';
import { ErrorNotice, JobState } from './components';

type Profile = { engine: string; id: string; profileHash: string };
type ReviewProfile = Profile & { buildEnvelopeMm?: Schemas['BuildEnvelopeMm'] };
type Binding = { projectId: string; revision: number; plate: string; profile: Profile | null };
type SectionResult = {
  state: 'sampled' | 'unavailable'; reason?: string; planes?: number; examinedIslands?: number; narrowIslands?: number;
};
type SectionResidual = { geometryRevision: string } & (
  { state: 'observed'; sample: number; zMm: number; boundsMm: { min: [number, number]; max: [number, number] } } |
  { state: 'unconfirmed' } | { state: 'unavailable'; reason: string }
);
type SurfacePair<Hit extends 'crossing' | 'overlap'> = { geometryRevision: string } & (
  { state: Hit; faceIndices: [number, number] } | { state: 'unconfirmed' } |
  { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' | 'triangle-budget' }
);
type CoplanarContact = { geometryRevision: string } & (
  { state: 'contact'; faceIndices: [number, number]; componentIndices: [number, number]; contactKind: 'point' | 'segment' } |
  { state: 'unconfirmed' } | { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' }
);
type ReviewResult = {
  binding: Binding;
  hints: { outerWallWidthMm: number | null; firstLayerHeightMm: number; supportsEnabled: boolean } | null;
  profileNote: 'no_profile' | 'unsupported_preset' | 'plate_incompatible' | null;
  stale: boolean;
  method: 'mesh-detail-v1' | 'mesh-detail-v2';
  // Validate optional v2 findings against the current plate before display.
  placedCrossing?: unknown;
  placedCoplanar?: unknown;
  placedNoncoplanarContact?: unknown;
  horizontalCentroidPath?: unknown;
  bedReference?: unknown;
  objects: Array<{
    objectId: string;
    componentCount: number;
    components: Array<{ id: number | string; triangles: number; boundsMm: { min: number[]; max: number[] } }>;
    aboveFirstLayerCount: number | null;
    sectionReview: SectionResult;
    sectionResidual?: SectionResidual;
    sectionSeparation?: unknown;
    surfaceCrossing?: SurfacePair<'crossing'>;
    coplanarOverlap?: SurfacePair<'overlap'>;
    coplanarContact?: CoplanarContact;
    noncoplanarContact?: unknown;
  }>;
};

const componentRowLimit = 32;
const formatCount = (n: number) => n.toLocaleString('en-SG');
const profileNotes = {
  no_profile: 'No profile selected. Exact mesh component findings are available without a profile; first-layer and section comparisons are unavailable.',
  unsupported_preset: 'The selected preset does not supply all settings for the profile comparisons.',
  plate_incompatible: 'The selected profile is incompatible with this plate for these comparisons. Exact mesh component findings are still available.',
};

function sameBinding(a: Binding, b: Binding) {
  return a.projectId === b.projectId && a.revision === b.revision && a.plate === b.plate &&
    (a.profile === null ? b.profile === null : !!a.profile && !!b.profile && a.profile.engine === b.profile.engine &&
      a.profile.id === b.profile.id && a.profile.profileHash === b.profile.profileHash);
}

const sectionReasons: Record<string, string> = {
  'no-profile': 'no compatible profile settings',
  'unsupported-width': 'no supported nominal outer wall width',
  'unsupported-topology': 'the mesh topology does not qualify for sampling',
  'section-budget': 'the section contours exceed the review limit',
  'sweep-unavailable': 'section sampling could not be completed',
};

function SectionFindings({ section, width }: { section: SectionResult; width?: number | null }) {
  if (!isRecord(section) || (section.state !== 'sampled' && section.state !== 'unavailable')) {
    return <p className="muted small">Sampled XY section comparison: not assessed in this report.</p>;
  }
  if (section.state === 'unavailable') {
    const reason = section.reason && Object.hasOwn(sectionReasons, section.reason) && sectionReasons[section.reason];
    return <p className="muted small">Sampled XY section comparison: Unavailable{reason ? ` (${reason})` : ''}.</p>;
  }
  const { planes, examinedIslands, narrowIslands = 0 } = section;
  return <div>
    <p className="small">Sampled XY sections{planes !== undefined && `: ${formatCount(planes)} planes`}{examinedIslands !== undefined && ` · ${formatCount(examinedIslands)} islands examined`}.</p>
    {typeof width === 'number' && (narrowIslands > 0
      ? <p className="small"><strong>Sampled thin XY islands: {formatCount(narrowIslands)}</strong> disappeared when the contour was inset by roughly half the nominal outer wall width ({width} mm).</p>
      : <p className="small">No whole islands disappeared in these samples.</p>)}
    <p className="muted small">This heuristic can miss narrow features. It does not measure wall thickness or predict a sliced layer.</p>
  </div>;
}

const residualReasons: Record<string, string> = {
  ...sectionReasons,
  'no-surviving-island': 'no contour island survived the inset',
  'deadline': 'time limit',
  'region-budget': 'work limit',
  'region-unavailable': 'the localized check could not be completed',
  'bounds-unavailable': 'saved placement bounds unavailable',
};
const sectionCoordinate = new Intl.NumberFormat('en-SG', { maximumFractionDigits: 3, useGrouping: false });

function LocalizedSectionFindings({ finding, revision }: { finding?: SectionResidual; revision?: string }) {
  if (!finding || !revision || finding.geometryRevision !== revision) {
    return <p className="muted small">Localized narrow sections: not assessed in this report.</p>;
  }
  if (finding.state === 'unavailable') {
    const reason = Object.hasOwn(residualReasons, finding.reason) && residualReasons[finding.reason];
    return <p className="muted small">Localized narrow section check: Unavailable{reason ? ` (${reason})` : ''}.</p>;
  }
  if (finding.state === 'unconfirmed') return <p className="small">No localized narrow section cue found in these samples.</p>;
  const { min, max } = finding.boundsMm;
  return <div className="stack small">
    <strong>Localized narrow section cue</strong>
    <p>Sample {finding.sample} of 7 · Z = {sectionCoordinate.format(finding.zMm)} mm</p>
    <p>Placed XY bounds: ({min.map(n => sectionCoordinate.format(n)).join(', ')}) to ({max.map(n => sectionCoordinate.format(n)).join(', ')}) mm.</p>
    <p className="muted">These bounds enclose the area left outside a padded inner contour. A rib or sharp tip can leave this cue. This is not a wall-thickness measurement and does not predict supports or printability.</p>
  </div>;
}

function CrossingFindings({ finding, revision }: { finding?: SurfacePair<'crossing'>; revision?: string }) {
  if (!finding || finding.geometryRevision !== revision) return <p className="muted small">Surface crossings: not assessed in this report.</p>;
  if (finding.state === 'crossing') return <p className="small"><strong>Surface crossing confirmed</strong> between triangles f:{finding.faceIndices[0]} and f:{finding.faceIndices[1]} in this mesh.</p>;
  if (finding.state === 'incomplete') return <p className="muted small">Surface crossing search incomplete ({finding.reason === 'deadline' ? 'time limit' : 'work limit'}). Not a clearance check.</p>;
  return <p className="muted small">No transverse crossing confirmed in this search. Not a clearance check.</p>;
}

function CoplanarFindings({ finding, revision }: { finding?: SurfacePair<'overlap'>; revision?: string }) {
  if (finding && revision && finding.geometryRevision === revision) {
    if (finding.state === 'overlap' && Array.isArray(finding.faceIndices) && finding.faceIndices.length === 2) {
      return <p className="small"><strong>Coplanar overlap confirmed</strong> between triangles f:{finding.faceIndices[0]} and f:{finding.faceIndices[1]} in this mesh.</p>;
    }
    if (finding.state === 'incomplete') return <p className="muted small">Coplanar overlap search incomplete ({finding.reason === 'deadline' ? 'time limit' : 'work limit'}). Not a clearance check.</p>;
    if (finding.state === 'unconfirmed') return <p className="muted small">No coplanar overlap confirmed in this search. Not a clearance check.</p>;
  }
  return <p className="muted small">Coplanar overlaps: not assessed in this report.</p>;
}

function ContactFindings({ finding, model, components }: { finding?: CoplanarContact; model?: SceneObject; components: number }) {
  if (finding && model?.geometryRevision && finding.geometryRevision === model.geometryRevision) {
    if (finding.state === 'contact' && (finding.contactKind === 'point' || finding.contactKind === 'segment')) {
      const { faceIndices: faces, componentIndices: ids } = finding;
      const summary = model.geometryReport;
      const count = summary && typeof summary === 'object' && 'triangles' in summary ? summary.triangles : undefined;
      if (Array.isArray(faces) && faces.length === 2 && faces.every(i => Number.isSafeInteger(i) && i >= 0)
          && faces[0] < faces[1] && (typeof count !== 'number' || faces[1] < count)
          && Array.isArray(ids) && ids.length === 2 && ids.every(i => Number.isSafeInteger(i) && i >= 0 && i < components)
          && ids[0] !== ids[1] && ids.every((i, n) => i <= faces[n] && (components !== count || i === faces[n]))) {
        return <p className="small"><strong>Coplanar boundary contact confirmed</strong>{`: ${finding.contactKind === 'point' ? 'point' : 'line segment'} contact between triangles f:${faces[0]} (component c:${ids[0]}) and f:${faces[1]} (component c:${ids[1]}) in this mesh.`}</p>;
      }
    }
    if (finding.state === 'incomplete') return <p className="muted small">Coplanar boundary contact search incomplete ({finding.reason === 'deadline' ? 'time limit' : 'work limit'}). Not a clearance check.</p>;
    if (finding.state === 'unconfirmed') return <p className="muted small">No coplanar boundary contact confirmed between components in this search. Not a clearance check.</p>;
  }
  return <p className="muted small">Coplanar boundary contact: not assessed in this report.</p>;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === 'object' && !Array.isArray(value);
const isNonnegativeInteger = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;

// mesh-detail-v2 limits for the selected plate and separate pair searches.
const meshReviewFaceLimit = 60_000;
const meshReviewObjectLimit = 16;
const localNoncoplanarBroadLimit = 60_000;
const localNoncoplanarExactLimit = 12_000;
const placedBroadLimit = 60_000;
const placedExactLimit = 12_000;

function knownFaceCount(model: SceneObject) {
  const triangles = isRecord(model.geometryReport) ? model.geometryReport.triangles : undefined;
  return isNonnegativeInteger(triangles) ? triangles : undefined;
}

type ReviewObject = ReviewResult['objects'][number];
type LocalNoncoplanar = { state: 'unconfirmed' } | { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' } |
  { state: 'contact'; faces: [number, number]; ids: [number, number]; kind: 'point' | 'segment' };

const isPoint = (p: unknown, dimensions = 3): p is number[] =>
  Array.isArray(p) && p.length === dimensions && Array.from(p).every(n => typeof n === 'number' && Number.isFinite(n));

function componentInventory(item: ReviewObject, model: SceneObject | undefined, rowsLeft: number, v2: boolean) {
  const components = item.componentCount;
  if (!isNonnegativeInteger(components) || !components || components > meshReviewFaceLimit || !Array.isArray(item.components)
      || (v2 && item.components.length !== Math.min(rowsLeft, components))) return;
  const rows = item.components.slice(0, rowsLeft), sizes: number[] = [];
  for (const [index, row] of rows.entries()) {
    if (!isRecord(row) || (v2 ? row.id !== `c:${index}` : typeof row.id !== 'string' && typeof row.id !== 'number')
        || !isNonnegativeInteger(row.triangles) || !row.triangles || row.triangles > meshReviewFaceLimit
        || !isRecord(row.boundsMm) || !isPoint(row.boundsMm.min) || !isPoint(row.boundsMm.max)) return;
    sizes.push(row.triangles);
  }
  const shown = sizes.reduce((sum, n) => sum + n, 0), hidden = components - sizes.length;
  const count = (model && knownFaceCount(model)) ?? (hidden ? meshReviewFaceLimit : shown);
  if (hidden < 0 || count > meshReviewFaceLimit || (hidden ? shown + hidden > count : shown !== count)) return;
  return { rows, sizes, shown, hidden, count, components };
}

type ComponentInventory = NonNullable<ReturnType<typeof componentInventory>>;

function readLocalNoncoplanar(finding: unknown, revision: string | undefined, objectCount: number, inventory: ComponentInventory): LocalNoncoplanar | undefined {
  if (!objectCount || !revision || !isRecord(finding) || finding.geometryRevision !== revision) return;
  const { sizes, shown, hidden, count, components } = inventory;
  const { broadSteps: broad, testedPairs: tested } = finding;
  const possible = count * (count - 1) / 2, hiddenFaces = count - shown;
  // Same conservative exclusion bound as the parent: one and two shared-edge joins in a spanning tree.
  const excluded = sizes.reduce((sum, n) => sum + Math.max(0, 2 * n - 3), 0) + Math.max(hiddenFaces - hidden, 2 * hiddenFaces - 3 * hidden);
  const exactPossible = possible - excluded;
  const broadLimit = Math.floor(localNoncoplanarBroadLimit / objectCount), exactLimit = Math.floor(localNoncoplanarExactLimit / objectCount);
  if (!isNonnegativeInteger(broad) || broad > Math.min(possible, broadLimit) || !isNonnegativeInteger(tested)
      || tested > Math.min(broad, exactLimit, exactPossible)) return;
  const fields = Object.keys(finding).length;
  if (fields === 4 && finding.state === 'unconfirmed') return { state: 'unconfirmed' };
  if (fields === 5 && finding.state === 'incomplete') {
    const reason = finding.reason;
    if (reason === 'deadline' || (reason === 'broad-budget' && broad === broadLimit && broad < possible)
        || (reason === 'exact-budget' && tested === exactLimit && tested < Math.min(broad, exactPossible))) return { state: 'incomplete', reason };
    return;
  }
  const { faceIndices: faces, componentIndices: ids, contactKind: kind } = finding;
  if (fields !== 7 || finding.state !== 'contact' || !tested || (kind !== 'point' && kind !== 'segment')
      || !Array.isArray(faces) || faces.length !== 2 || !faces.every(f => isNonnegativeInteger(f) && f < count) || faces[0] >= faces[1]
      || !Array.isArray(ids) || ids.length !== 2 || !ids.every(i => isNonnegativeInteger(i) && i < components)) return;
  const singleton = (i: number) => i < sizes.length ? sizes[i] === 1 : hiddenFaces === hidden;
  const preceding = (i: number) => i < sizes.length ? sizes.slice(0, i).reduce((sum, n) => sum + n, 0) : shown + i - sizes.length;
  if (!ids.every((i, n) => i <= faces[n] && (!singleton(i) || faces[n] <= preceding(i)))) return;
  const [first, second] = ids;
  if (first > second && singleton(second)) return;
  if (first < second && singleton(first) && faces[1] - faces[0] < second - first) return;
  if (first === second && (sizes[first] ?? hiddenFaces - hidden + 1) < 4) return;
  return { state: 'contact', faces: [faces[0], faces[1]], ids: [first, second], kind };
}

function sameLocalPair(local: LocalNoncoplanar | undefined, other: unknown, state: string, revision?: string) {
  return local?.state === 'contact' && isRecord(other) && other.state === state && other.geometryRevision === revision
    && Array.isArray(other.faceIndices) && other.faceIndices.length === 2 && other.faceIndices.every((f, i) => f === local.faces[i]);
}

function LocalNoncoplanarFindings({ finding }: { finding?: LocalNoncoplanar }) {
  if (!finding) return <p className="muted small">Noncoplanar contact in this mesh: not assessed in this report.</p>;
  if (finding.state === 'unconfirmed') return <p className="muted small">No noncoplanar contact confirmed in this mesh. Not a clearance check.</p>;
  if (finding.state === 'incomplete') {
    return <p className="muted small">Noncoplanar contact search in this mesh incomplete ({finding.reason === 'deadline' ? 'time limit' : 'work limit'}). Not a clearance check.</p>;
  }
  const { faces, ids, kind } = finding;
  return <p className="small"><strong>Noncoplanar contact in this mesh confirmed</strong>{`: ${kind === 'point' ? 'point' : 'line segment'} contact between triangles f:${faces[0]} (component c:${ids[0]}) and f:${faces[1]} (component c:${ids[1]}).`}</p>;
}

type SectionSeparation = { state: 'unavailable'; reason: string } | { state: 'unconfirmed' } | {
  state: 'observed'; lowerSample: number; upperSample: number; lowerZMm: number; upperZMm: number;
  areaMm2: number; minXY: number[]; maxXY: number[];
};

const sectionSeparationEps = 1e-5;  // Keep in step with the independent API placement check.
const sectionSeparationPad = 0.001;
const sectionSamples = 7;
const maxSampledRegions = 128;
const sectionSeparationReasons: Record<string, string> = {
  ...sectionReasons,
  'multi-object-plate': 'a single object is required',
  'surface-unverified': 'a surface finding or an unfinished search',
  'section-unavailable': 'the section comparison could not be completed',
  'bounds-unavailable': 'saved placement bounds unavailable',
  'deadline': 'time limit',
};

function readSectionSeparation(item: ReviewObject, model: SceneObject | undefined, objectCount: number,
  profileSample: boolean, local: LocalNoncoplanar | undefined): SectionSeparation | undefined {
  const { sectionSeparation: finding, sectionReview: section } = item;
  if (!objectCount || !model?.geometryRevision || !isRecord(finding) || finding.geometryRevision !== model.geometryRevision) return;
  const fields = Object.keys(finding).length;
  const unavailable = finding.state === 'unavailable' && fields === 3 && typeof finding.reason === 'string'
    && Object.hasOwn(sectionSeparationReasons, finding.reason) ? { state: 'unavailable' as const, reason: finding.reason } : undefined;
  if (objectCount > 1) return unavailable?.reason === 'multi-object-plate' ? unavailable : undefined;
  if (!isRecord(section)) return;
  if (section.state === 'unavailable') return unavailable?.reason === section.reason && section.reason
    && Object.hasOwn(sectionReasons, section.reason) ? unavailable : undefined;
  const { examinedIslands: total, narrowIslands: narrow } = section;
  if (!profileSample || item.componentCount !== 1 || section.state !== 'sampled' || section.planes !== sectionSamples
      || !isNonnegativeInteger(total) || total < sectionSamples || total > maxSampledRegions
      || !isNonnegativeInteger(narrow) || narrow > total) return;
  const triangles = item.components[0].triangles;  // The caller has validated the single component row.
  const possible = triangles * (triangles - 1) / 2;
  function settledPair(pair: unknown, cap: number) {
    return isRecord(pair) && Object.keys(pair).length === 3 && pair.state === 'unconfirmed'
      && pair.geometryRevision === model?.geometryRevision && isNonnegativeInteger(pair.testedPairs)
      && pair.testedPairs <= Math.min(possible, cap);
  }
  const settled = local?.state === 'unconfirmed' && settledPair(item.surfaceCrossing, 20_000)
    && settledPair(item.coplanarOverlap, 12_000) && settledPair(item.coplanarContact, 0);
  if (!settled) return unavailable?.reason === 'surface-unverified' ? unavailable : undefined;
  if (unavailable) return ['deadline', 'section-unavailable', 'bounds-unavailable'].includes(unavailable.reason) ? unavailable : undefined;
  if (finding.state === 'unconfirmed' && fields === 2) return { state: 'unconfirmed' };
  const { lowerSample, upperSample, lowerZMm, upperZMm, lowerRegions, upperRegions, areaMm2, boundsMm } = finding;
  if (finding.state !== 'observed' || fields !== 10 || !isNonnegativeInteger(lowerSample) || lowerSample < 1
      || upperSample !== lowerSample + 1 || upperSample > sectionSamples
      || typeof lowerZMm !== 'number' || !Number.isFinite(lowerZMm) || typeof upperZMm !== 'number' || !Number.isFinite(upperZMm)
      || lowerZMm >= upperZMm || !isNonnegativeInteger(lowerRegions) || lowerRegions < 1 || !isNonnegativeInteger(upperRegions)
      || upperRegions < 2 || lowerRegions + upperRegions + sectionSamples - 2 > total || !isRecord(boundsMm)
      || Object.keys(boundsMm).length !== 2 || !isPoint(boundsMm.min, 2) || !isPoint(boundsMm.max, 2)
      || typeof areaMm2 !== 'number' || !Number.isFinite(areaMm2) || areaMm2 <= 0) return;
  const [minXY, maxXY] = [boundsMm.min, boundsMm.max];
  const bounds = model.bounds, eps = sectionSeparationEps;
  if (!Array.isArray(bounds) || bounds.length !== 2 || !isPoint(bounds[0]) || !isPoint(bounds[1])) return;
  const [start, end] = bounds;
  if (![...start, ...end].every(value => Math.abs(value) <= 1_000_000 + eps)) return;
  const component = item.components[0].boundsMm;
  if (start.some((lo, i) => Math.abs(lo - component.min[i]) > eps || Math.abs(end[i] - component.max[i]) > eps)) return;
  const height = end[2] - start[2];
  if (!(start[2] < lowerZMm && upperZMm < end[2]) || Math.abs(lowerZMm - (start[2] + height * lowerSample / (sectionSamples + 1))) > eps
      || Math.abs(upperZMm - (start[2] + height * upperSample / (sectionSamples + 1))) > eps
      || !minXY.every((lo, i) => start[i] - eps <= lo && lo < maxXY[i] && maxXY[i] <= end[i] + eps)
      || !minXY.some((lo, i) => Math.max(lo - start[i], end[i] - maxXY[i]) > 2 * (sectionSeparationPad - eps))
      || areaMm2 > (maxXY[0] - minXY[0] + eps) * (maxXY[1] - minXY[1] + eps)) return;
  return { state: 'observed', lowerSample, upperSample, lowerZMm, upperZMm, areaMm2, minXY, maxXY };
}

function SectionSeparationFindings({ finding }: { finding?: SectionSeparation }) {
  if (!finding) return <p className="muted small">Sampled model section separation: not assessed in this report.</p>;
  if (finding.state === 'unavailable') return <p className="muted small">Sampled model section separation: Unavailable ({sectionSeparationReasons[finding.reason]}).</p>;
  if (finding.state === 'unconfirmed') return <p className="small">No separated region confirmed in these sampled model sections.</p>;
  const { lowerSample, upperSample, lowerZMm, upperZMm, areaMm2, minXY, maxXY } = finding;
  const format = (n: number) => sectionCoordinate.format(n);
  const intervalEnd = (n: number, other: number) => format(n) === format(other) ? String(n) : format(n);
  const area = areaMm2 < 0.0005 ? areaMm2.toExponential(3) : format(areaMm2);
  return <div className="stack small">
    <strong>Separated region in sampled model sections</strong>
    <p>{`Samples ${lowerSample} → ${upperSample} of ${sectionSamples} · Z = ${intervalEnd(lowerZMm, upperZMm)} → ${intervalEnd(upperZMm, lowerZMm)} mm`}</p>
    <p>{`Upper region: ${area} mm² · Placed XY bounds: (${minXY.map((v, i) => intervalEnd(v, maxXY[i])).join(', ')}) to (${maxXY.map((v, i) => intervalEnd(v, minXY[i])).join(', ')}) mm.`}</p>
    <p className="muted">This check does not examine the space between samples, deposited layers or support needs.</p>
  </div>;
}

function possiblePlacedPairs(objects: SceneObject[]) {
  let faces = 0;
  let pairs = 0;
  for (const model of objects) {
    const count = knownFaceCount(model);
    if (count === undefined || count > meshReviewFaceLimit - faces) return;
    pairs += faces * count;
    faces += count;
  }
  return pairs;
}

function placedWitness(witness: unknown, objects: SceneObject[]) {
  if (!isRecord(witness) || Object.keys(witness).length !== 3) return;
  const { objectId, geometryRevision, faceIndex } = witness;
  if (typeof objectId !== 'string' || !objectId || typeof geometryRevision !== 'string' || !geometryRevision ||
      !isNonnegativeInteger(faceIndex) || faceIndex >= meshReviewFaceLimit) return;
  const index = objects.findIndex(item => item.objectId === objectId);
  const model = objects[index];
  if (!model || model.geometryRevision !== geometryRevision) return;
  const triangles = knownFaceCount(model);
  if (triangles !== undefined && faceIndex >= triangles) return;
  return { index, faceIndex, label: `${model.name} (Object ${index + 1}, f:${faceIndex})` };
}

function placedPair(witnesses: unknown, objects: SceneObject[]) {
  if (!Array.isArray(witnesses) || witnesses.length !== 2) return;
  const a = placedWitness(witnesses[0], objects), b = placedWitness(witnesses[1], objects);
  return a && b && a.index < b.index ? [a, b] as const : undefined;
}

function distinctPlacedFindings(report: ReviewResult, objects: SceneObject[]) {
  if (report.method !== 'mesh-detail-v2') return [];
  const findings = [report.placedCrossing, report.placedCoplanar, report.placedNoncoplanarContact];
  const keys = findings.map(finding => {
    if (!isRecord(finding) || !['crossing', 'overlap', 'contact'].some(state => state === finding.state)) return;
    const pair = placedPair(finding.witnesses, objects);
    return pair && JSON.stringify(pair.map(witness => [witness.index, witness.faceIndex]));
  });
  return findings.map((finding, i) => !keys[i] || keys.indexOf(keys[i]) === keys.lastIndexOf(keys[i]) ? finding : undefined);
}

function PlacedFindings({ finding, objects, kind }: { finding: unknown; objects: SceneObject[]; kind: 'crossing' | 'coplanar' | 'noncoplanar' }) {
  const coplanar = kind === 'coplanar', noncoplanar = kind === 'noncoplanar';
  const label = coplanar ? 'Coplanar relations between objects' : noncoplanar ? 'Noncoplanar contacts between objects' : 'Crossings between objects';
  const notAssessed = <p className="muted small">{label}: not assessed in this report.</p>;
  if (!isRecord(finding)) return notAssessed;
  const { broadSteps, testedPairs } = finding;
  if (!isNonnegativeInteger(broadSteps) || broadSteps > placedBroadLimit || !isNonnegativeInteger(testedPairs) ||
      testedPairs > Math.min(broadSteps, placedExactLimit)) return notAssessed;
  const possiblePairs = possiblePlacedPairs(objects);
  if (possiblePairs !== undefined && broadSteps > possiblePairs) return notAssessed;
  const fields = Object.keys(finding).length;
  if (fields === 3 && finding.state === 'not-applicable' && objects.length === 1 && broadSteps === 0) {
    return <p className="muted small">{label}: not applicable (one object on this plate).</p>;
  }
  if (objects.length < 2) return notAssessed;
  if (fields === 3 && finding.state === 'unconfirmed') {
    const relation = coplanar ? 'coplanar overlap or contact' : noncoplanar ? 'noncoplanar contact' : 'transverse crossing';
    return <p className="muted small">No {relation} confirmed between objects in this search. Not a collision clearance check.</p>;
  }
  if (fields === 4 && finding.state === 'incomplete') {
    const reason = finding.reason;
    const exhausted = (reason === 'broad-budget' && broadSteps === placedBroadLimit &&
        (possiblePairs === undefined || broadSteps < possiblePairs)) ||
      (reason === 'exact-budget' && testedPairs === placedExactLimit && testedPairs < broadSteps);
    if (reason !== 'deadline' && !exhausted) return notAssessed;
    const search = coplanar ? 'Coplanar search' : noncoplanar ? 'Noncoplanar contact search' : 'Crossing search';
    return <p className="muted small">{search} between objects incomplete ({reason === 'deadline' ? 'time limit' : 'work limit'}). Not a collision clearance check.</p>;
  }
  const { state, contactKind, witnesses } = finding;
  const contact = kind !== 'crossing' && state === 'contact' && (contactKind === 'point' || contactKind === 'segment');
  const otherHit = coplanar ? state === 'overlap' : kind === 'crossing' && state === 'crossing';
  if (fields !== (contact ? 5 : 4) || (!contact && !otherHit) || !testedPairs) return notAssessed;
  const pair = placedPair(witnesses, objects);
  if (!pair) return notAssessed;
  const [a, b] = pair;
  const plane = coplanar ? 'Coplanar' : 'Noncoplanar';
  const title = contact ? `${plane} contact` : coplanar ? 'Coplanar overlap' : 'Crossing';
  const relation = contact ? `${plane} ${contactKind} contact` : coplanar ? 'Coplanar positive-area overlap' : 'Transverse crossing';
  return <div className="stack small">
    <h3>{title} between objects confirmed</h3>
    <p>{`${relation} between ${a.label} and ${b.label}.`}</p>
    {kind !== 'crossing' && <p className="muted">This is the first {kind} finding in the bounded search. It does not rule out other findings.</p>}
  </div>;
}

const horizontalFaceLimit = 1024;
const horizontalRayLimit = 32;
const horizontalBoxLimit = 8192;
const horizontalExactLimit = 1024;
const horizontalCounters = ['state', 'examinedFaces', 'startedRays', 'boxVisits', 'exactTests'];
const horizontalIncompleteReasons: Record<string, string> = {
  'face-limit': 'mesh exceeds the face limit',
  'ray-budget': 'ray limit',
  'box-budget': 'box-visit limit',
  'exact-budget': 'exact-test limit',
  'deadline': 'time limit',
};
const horizontalUnavailableReasons: Record<string, string> = {
  'multi-object-plate': 'a single object is required',
  'bed-unavailable': 'no verified bed reference',
  'not-ordinary-mesh': 'a single ordinary mesh is required',
  'surface-unverified': 'the required mesh surface checks did not pass',
  'outside-bed': 'the saved mesh extends outside the bed footprint or below its plane',
  'replay-deadline': 'verification reached its time limit',
};
type HorizontalSample = { state: 'observed'; faceIndex: number } | { state: 'unconfirmed' }
  | { state: 'incomplete' | 'unavailable'; detail: string };

const hasFields = (value: Record<string, unknown>, fields: string[]) =>
  Object.keys(value).length === fields.length && fields.every(key => Object.hasOwn(value, key));

function readBedReference(value: unknown) {
  if (!isRecord(value) || !hasFields(value, ['min', 'max'])) return;
  const { min, max } = value;
  if (isPoint(min) && isPoint(max) && min.every((lo, i) => lo < max[i])) return { min, max };
}

function isOrdinaryMesh(model: SceneObject) {
  const { assembly, printable, objectType, vendorPartRole } = model;
  const assembled = isRecord(assembly) ? Object.keys(assembly).length > 0 : Array.isArray(assembly) ? assembly.length > 0 : !!assembly;
  return model.kind === 'mesh' && !assembled && (printable === undefined || printable === true)
    && (objectType === undefined || objectType === 'model')
    && (vendorPartRole === undefined || ['normal_part', 'normal', 'model'].some(role => role === vendorPartRole));
}

function readHorizontalSample(report: ReviewResult, objects: SceneObject[], plateObjectIds: readonly string[] | undefined,
  profileEnvelope: unknown): HorizontalSample | undefined {
  const { horizontalCentroidPath: finding, bedReference } = report;
  if (report.method !== 'mesh-detail-v2' || !isRecord(finding) || !objects.length || objects.length > meshReviewObjectLimit
      || !Array.isArray(plateObjectIds) || plateObjectIds.length !== objects.length || report.objects.length !== objects.length) return;
  // Prepare's filtered objects alone cannot prove there are no unresolved or duplicate plate references.
  const ids = new Set(plateObjectIds);
  if (ids.size !== objects.length || !objects.every((model, i) => typeof model.objectId === 'string' && !!model.objectId
      && ids.delete(model.objectId) && report.objects[i].objectId === model.objectId)) return;
  const bed = readBedReference(bedReference), currentBed = readBedReference(profileEnvelope);
  const matchingBed = bed && currentBed && report.binding.profile
    && bed.min.every((lo, i) => lo === currentBed.min[i] && bed.max[i] === currentBed.max[i]);
  if (bedReference != null && !matchingBed) return;
  const [model] = objects, [item] = report.objects;
  const scopeReason = objects.length > 1 ? 'multi-object-plate' : !isOrdinaryMesh(model) ? 'not-ordinary-mesh'
    : !matchingBed ? 'bed-unavailable' : undefined;
  const { state, reason } = finding;
  if (scopeReason) {
    if (state === 'unavailable' && reason === scopeReason && hasFields(finding, ['state', 'reason'])) {
      return { state, detail: horizontalUnavailableReasons[scopeReason] };
    }
    return;
  }
  const { matrix, geometryRevision } = model;
  const faceCount = knownFaceCount(model);
  const inventory = componentInventory(item, model, componentRowLimit, true);
  if (!faceCount || !inventory || inventory.rows.some(({ boundsMm }) => !hasFields(boundsMm, ['min', 'max'])
      || boundsMm.min.some((lo, i) => lo > boundsMm.max[i]))) return;
  const checkedScope = faceCount >= 4 && inventory.components === 1;
  if (state === 'unavailable') {
    if (hasFields(finding, ['state', 'reason']) && faceCount <= horizontalFaceLimit &&
        (reason === 'surface-unverified' || reason === 'outside-bed' || (reason === 'replay-deadline' && checkedScope))) {
      return { state, detail: horizontalUnavailableReasons[reason] };
    }
    return;
  }
  if (typeof geometryRevision !== 'string' || !/^[a-f0-9]{64}$/.test(geometryRevision)
      || !isPoint(matrix, 16) || matrix.some(n => Math.abs(n) > 1_000_000) || matrix[12] !== 0 || matrix[13] !== 0 || matrix[14] !== 0 || matrix[15] !== 1) return;
  if (state !== 'observed' && state !== 'unconfirmed' && state !== 'incomplete') return;
  if (!hasFields(finding, state === 'observed' ? [...horizontalCounters, 'witness']
    : state === 'incomplete' ? [...horizontalCounters, 'reason'] : horizontalCounters)) return;
  const { examinedFaces, startedRays, boxVisits, exactTests } = finding;
  if (!isNonnegativeInteger(examinedFaces) || examinedFaces > faceCount
      || !isNonnegativeInteger(startedRays) || startedRays > Math.min(examinedFaces, horizontalRayLimit)
      || !isNonnegativeInteger(boxVisits) || boxVisits > Math.min(startedRays * (faceCount - 1), horizontalBoxLimit)
      || !isNonnegativeInteger(exactTests) || exactTests > Math.min(boxVisits, horizontalExactLimit)
      || exactTests < Math.max(0, startedRays - 1)) return;
  if (faceCount > horizontalFaceLimit) {
    return state === 'incomplete' && reason === 'face-limit' && examinedFaces === 0
      ? { state, detail: horizontalIncompleteReasons[reason] } : undefined;
  }
  if (!checkedScope && (examinedFaces > 0 || state !== 'incomplete')) return;
  if (state === 'incomplete') {
    if (reason === 'deadline' || (reason === 'ray-budget' && startedRays === horizontalRayLimit && startedRays < examinedFaces && exactTests >= startedRays)
        || (reason === 'box-budget' && boxVisits === horizontalBoxLimit && boxVisits < startedRays * (faceCount - 1))
        || (reason === 'exact-budget' && exactTests === horizontalExactLimit && exactTests < boxVisits)) {
      return { state, detail: horizontalIncompleteReasons[reason] };
    }
    return;
  }
  if (state === 'unconfirmed') return examinedFaces === faceCount && exactTests >= startedRays ? { state } : undefined;
  const { witness } = finding;
  if (startedRays > 0 && boxVisits >= faceCount - 1 + (startedRays - 1)
      && isRecord(witness) && hasFields(witness, ['objectId', 'geometryRevision', 'faceIndex', 'matrix'])
      && witness.objectId === model.objectId && witness.geometryRevision === geometryRevision
      && isNonnegativeInteger(witness.faceIndex) && witness.faceIndex === examinedFaces - 1
      && isPoint(witness.matrix, 16) && witness.matrix.every((value, i) => value === matrix[i])) {
    return { state, faceIndex: witness.faceIndex };
  }
}

function HorizontalFaceSample({ finding }: { finding?: HorizontalSample }) {
  return <section className="stack small" aria-label="Horizontal face sample">
    {finding?.state === 'observed' ? <>
      <h3>Horizontal face sample</h3>
      <p>{`The vertical segment from the centre of down-oriented triangle f:${finding.faceIndex} to the declared bed plane meets no other triangle in this saved mesh.`}</p>
      <p className="muted">This describes one line, not solid material or support needs.</p>
    </> : <>
      <strong>Horizontal face sample</strong>
      {!finding ? <p className="muted">Not assessed in this report.</p>
        : finding.state === 'unconfirmed' ? <p>No qualifying sample found.</p>
        : <p className="muted">{finding.state === 'incomplete' ? 'Incomplete' : 'Unavailable'} ({finding.detail}).</p>}
    </>}
  </section>;
}

function ReviewFindings({ report, objects, plateObjectIds, profileEnvelope }: {
  report: ReviewResult; objects: SceneObject[]; plateObjectIds?: readonly string[]; profileEnvelope: unknown;
}) {
  const saved = new Map(objects.map(item => [item.objectId, item]));
  const { binding, hints, profileNote } = report;
  const [crossing, coplanar, noncoplanar] = distinctPlacedFindings(report, objects);
  const localObjectCount = report.method === 'mesh-detail-v2' && objects.length <= meshReviewObjectLimit
    && report.objects.length === objects.length && report.objects.every((item, i) => item.objectId === objects[i].objectId) ? objects.length : 0;
  let rowsLeft = componentRowLimit;
  return <div className="stack" role="group" aria-label="Mesh detail findings">
    <p className="small">Plate {binding.plate} · Revision {binding.revision}</p>
    {profileNote && <p className="muted small">{profileNotes[profileNote]}</p>}
    {hints && <div className="small">
      <p>Nominal first-layer height: {hints.firstLayerHeightMm} mm</p>
      <p>Nominal outer wall width: {hints.outerWallWidthMm === null ? 'Unavailable' : `${hints.outerWallWidthMm} mm`}</p>
      <p>Support setting in the profile: {hints.supportsEnabled ? 'Enabled' : 'Disabled'}</p>
      <p className="muted">The first-layer comparison uses each component’s lowest Z. It does not check nearby geometry or layers and is not proof of support or lack of support.</p>
    </div>}
    <PlacedFindings kind="crossing" finding={crossing} objects={objects}/>
    <PlacedFindings kind="coplanar" finding={coplanar} objects={objects}/>
    <PlacedFindings kind="noncoplanar" finding={noncoplanar} objects={objects}/>
    {report.objects.map(item => {
      const model = saved.get(item.objectId);
      const inventory = componentInventory(item, model, rowsLeft, report.method === 'mesh-detail-v2');
      if (!inventory) {
        rowsLeft = 0;
        return <article className="panel inset stack" key={item.objectId}>
          <h3>{model?.name ?? item.objectId}</h3>
          <p className="muted small">Mesh component inventory unavailable in this report.</p>
          <LocalNoncoplanarFindings/>
          <SectionSeparationFindings/>
        </article>;
      }
      const { rows } = inventory;
      rowsLeft -= rows.length;
      const revision = model?.geometryRevision;
      const local = readLocalNoncoplanar(item.noncoplanarContact, revision, localObjectCount, inventory);
      const crossingConflict = sameLocalPair(local, item.surfaceCrossing, 'crossing', revision);
      const overlapConflict = sameLocalPair(local, item.coplanarOverlap, 'overlap', revision);
      const contactConflict = sameLocalPair(local, item.coplanarContact, 'contact', revision);
      return <article className="panel inset stack" key={item.objectId}>
        <h3>{model?.name ?? item.objectId}</h3>
        <p className="small"><strong>Connected mesh components: {formatCount(item.componentCount)}</strong> (triangles joined by shared edges)</p>
        {rows.length > 0 && <ul className="small" style={{ margin: 0, paddingInlineStart: '1.25em' }}>
          {rows.map(({ id, triangles, boundsMm }) => <li key={id}>
            <strong>Component {id} · {formatCount(triangles)} {triangles === 1 ? 'triangle' : 'triangles'}</strong><br/>
            Placed bounds (X, Y, Z): ({boundsMm.min.join(', ')}) to ({boundsMm.max.join(', ')}) mm
          </li>)}
        </ul>}
        {rows.length < item.componentCount && <p className="muted small">Showing {formatCount(rows.length)} of {formatCount(item.componentCount)} component rows.</p>}
        <p className="small">Components starting above the nominal first layer: {item.aboveFirstLayerCount === null ? 'Unavailable' : formatCount(item.aboveFirstLayerCount)}</p>
        <CrossingFindings finding={crossingConflict ? undefined : item.surfaceCrossing} revision={revision}/>
        <CoplanarFindings finding={report.method === 'mesh-detail-v2' && !overlapConflict ? item.coplanarOverlap : undefined} revision={revision}/>
        <ContactFindings finding={report.method === 'mesh-detail-v2' && !contactConflict ? item.coplanarContact : undefined} model={model} components={item.componentCount}/>
        <LocalNoncoplanarFindings finding={crossingConflict || overlapConflict || contactConflict ? undefined : local}/>
        <SectionFindings section={item.sectionReview} width={hints?.outerWallWidthMm}/>
        <LocalizedSectionFindings finding={report.method === 'mesh-detail-v2' ? item.sectionResidual : undefined} revision={model?.geometryRevision}/>
        <SectionSeparationFindings finding={readSectionSeparation(item, model, localObjectCount,
          !!binding.profile && profileNote === null && typeof hints?.outerWallWidthMm === 'number'
          && hints.outerWallWidthMm > 0.002 && hints.outerWallWidthMm <= 4, local)}/>
      </article>;
    })}
    <HorizontalFaceSample finding={readHorizontalSample(report, objects, plateObjectIds, profileEnvelope)}/>
  </div>;
}

export function PrintabilityReview({ projectId, revision, plateId, profile, objects, plateObjectIds }: {
  projectId: string; revision: number; plateId: string; profile?: ReviewProfile | null; objects: SceneObject[]; plateObjectIds?: readonly string[];
}) {
  const heading = useId();
  const action = useAction();
  // Keep polling the original job even if the owner changes the selection.
  const [pending, setPending] = useState<{ binding: Binding; job: Job | null } | null>(null);
  const job = useJob(pending?.job ?? null);
  const active = job?.state === 'queued' || job?.state === 'running';
  const binding: Binding = { projectId, revision, plate: plateId,
    profile: profile ? { engine: profile.engine, id: profile.id, profileHash: profile.profileHash } : null };
  const current = !!pending && sameBinding(pending.binding, binding);
  const result = job?.state === 'completed' ? job.result as ReviewResult | null | undefined : null;
  const report = current && (result?.method === 'mesh-detail-v1' || result?.method === 'mesh-detail-v2') && result.stale === false && result.binding &&
    sameBinding(result.binding, binding) && Array.isArray(result.objects) && result.objects.every(isRecord) ? result : null;
  const canRun = !!objects.length && !action.busy && !active;

  function run() {
    if (!canRun) return;
    setPending({ binding, job: null });
    void action.run(async () => {
      const job = await post<Job>(`/projects/${binding.projectId}/printability-reviews`, {
        expectedRevision: binding.revision, plate: binding.plate, profile: binding.profile,
      });
      setPending({ binding, job });
    });
  }

  return <section className="stack" aria-labelledby={heading} style={{ overflowWrap: 'anywhere' }}>
    <h2 id={heading} className="panel-title">Printability review</h2>
    <p className="muted small">Review connected mesh components locally. This does not slice the model, change the project, or approve printing.</p>
    <p className="muted small">These findings do not establish printability. The within-mesh checks look for transverse crossings and positive-area coplanar overlap, plus coplanar boundary contact between separate components and noncoplanar contact between triangles that share no welded vertex. Separate bounded searches between placed objects look for a transverse crossing, a coplanar overlap or contact, and a noncoplanar point or segment contact. These searches are not collision clearance checks and do not assess containment or solid interference. Wall thickness and support needs are not determined.</p>
    {!objects.length && <p className="muted small">No objects on this plate to review.</p>}
    <div><button type="button" className="secondary" disabled={!canRun} onClick={run}>Run mesh detail review</button></div>
    {current && <ErrorNotice error={action.error}/>}
    {active && !current && <p className="muted small">A review for a previous selection is still active. You can cancel it here.</p>}
    {job && (current || active) && <JobState key={job.id} job={job} download={false}/>}
    {report ? <ReviewFindings report={report} objects={objects} plateObjectIds={plateObjectIds} profileEnvelope={profile?.buildEnvelopeMm}/> : current && job?.state === 'completed' &&
      <p className="muted small">This report is stale or does not match the current selection. Run a new review for this plate.</p>}
  </section>;
}
