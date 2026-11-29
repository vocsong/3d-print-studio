import { useId } from 'react';
import { mm } from './api';
import type { Scene, SceneObject, Schemas } from './api';
import { Chip } from './components';

const asReport = (value: unknown) => value && typeof value === 'object' && !Array.isArray(value)
  ? value as Record<string, unknown> : undefined;
const count = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
const countText = (value: unknown) => count(value)?.toLocaleString('en-SG') ?? 'Unknown';
const vector = (value: unknown): value is [number, number, number] =>
  Array.isArray(value) && value.length === 3 && value.every(n => typeof n === 'number' && Number.isFinite(n));
const axes = ['X', 'Y', 'Z'];

function placedBounds(value: unknown) {
  if (!Array.isArray(value) || value.length !== 2) return;
  const [low, high] = value;
  if (vector(low) && vector(high) && low.every((n, i) => n <= high[i])) return { low, high };
}

function BedFit({ objects, complete, envelope }: { objects: SceneObject[]; complete: boolean; envelope?: Schemas['BuildEnvelopeMm'] }) {
  const nominal = placedBounds([envelope?.min, envelope?.max]);
  if (!nominal || nominal.low.some((n, i) => n >= nominal.high[i])) {
    return <p className="muted small">Bed fit: unknown — the selected profile does not supply a verified build envelope.</p>;
  }
  if (!objects.length && complete) return null;
  const { low, high } = nominal;
  const checks = objects.map(({ objectId, name, bounds }) => {
    const placement = placedBounds(bounds);
    const outside = placement && axes.flatMap((axis, i) => [
      ...(placement.low[i] < low[i] ? [`${axis} minimum`] : []),
      ...(placement.high[i] > high[i] ? [`${axis} maximum`] : []),
    ]);
    return { objectId, name, outside };
  });
  const over = checks.filter(c => c.outside?.length);
  const unknown = checks.filter(c => !c.outside);
  return <div className="stack" role="group" aria-label="Bed fit by placed bounds">
    <h3>Bed fit by placed bounds</h3>
    <p className="small">Nominal profile envelope (X, Y, Z): ({low.map(mm).join(', ')}) to ({high.map(mm).join(', ')}) mm</p>
    {!!over.length && <div className="notice warning"><div>
      <strong>Placed bounds extend outside the nominal build envelope.</strong>
      <ul style={{ margin: '4px 0 0', paddingInlineStart: '1.2em' }}>
        {over.map(c => <li key={c.objectId}>{c.name}: {c.outside!.join(', ')}</li>)}
      </ul>
      <p>Adjust placement in Workspace and review this plate again.</p>
    </div></div>}
    {!over.length && !unknown.length && complete && <p className="small">All placed object bounds are within the nominal build envelope.</p>}
    {(!complete || !!unknown.length) && <p className="muted small">Bed fit is unknown for objects without placed bounds{unknown.length ? `: ${unknown.map(c => c.name).join(', ')}` : ''}.</p>}
    <p className="muted small">This is a placement check only. It does not check clearance, supports, or actual toolpaths.</p>
  </div>;
}

function ObjectFindings({ item }: { item: SceneObject }) {
  const report = asReport(item.geometryReport);
  const checks = [
    { label: 'Boundary edges', count: count(report?.boundaryEdges), advice: 'These edges are open. Preview Repair Mesh with Fill Small Holes in Workspace and review the result before applying.' },
    { label: 'Non-manifold edges', count: count(report?.nonManifoldEdges), advice: 'More than two faces meet at these edges. Inspect the mesh in Workspace or correct the source model.' },
    { label: 'Degenerate faces', count: count(report?.degenerateFaces), advice: 'Preview Repair Mesh in Workspace to remove collapsed faces.' },
  ];
  const findings = checks.flatMap(check => check.count ? [{ label: `${check.label}: ${countText(check.count)}`, advice: check.advice }] : []);
  if (report?.windingConsistent === false) {
    findings.push({ label: 'Inconsistent face winding', advice: 'Preview Repair Mesh with Fix Normals in Workspace.' });
  }
  const unknown = checks.filter(check => check.count === undefined).map(check => check.label.toLowerCase());
  if (typeof report?.windingConsistent !== 'boolean') unknown.push('face winding');
  const watertight = report?.watertight === true ? 'Yes' : report?.watertight === false ? 'No' : 'Unknown';
  const bounds = placedBounds(item.bounds);
  const components = count(report?.components);
  if (components !== undefined && components > 1) {
    findings.push({ label: `Disconnected mesh components: ${countText(components)}`,
      advice: 'These pieces do not share mesh edges. Review them in Workspace; this check does not say whether a piece is supported.' });
  }
  const dimensions = vector(item.dimensions) ? `${item.dimensions.map(mm).join(' × ')} mm` : 'Unknown';

  return <article className="panel inset stack">
    <h3>{item.name}</h3>
    {!!findings.length && <div className="notice warning"><div>
      <strong>Mesh findings</strong>
      <ul style={{ margin: '4px 0 0', paddingInlineStart: '1.2em' }}>
        {findings.map(({ label, advice }) => <li key={label}><strong>{label}</strong><br/>{advice}</li>)}
      </ul>
    </div></div>}
    <p className="small"><strong>Dimensions (X × Y × Z):</strong> {dimensions}</p>
    {bounds && <p className="small"><strong>Placed bounds (X, Y, Z):</strong> ({bounds.low.map(mm).join(', ')}) to ({bounds.high.map(mm).join(', ')}) mm</p>}
    <div className="button-row"><Chip>Components: {countText(report?.components)}</Chip><Chip>Triangles: {countText(report?.triangles)}</Chip><Chip>Watertight (mesh check): {watertight}</Chip></div>
    {!report ? <p className="muted small">Mesh findings unknown — no geometry report for this revision.</p>
      : unknown.length ? <p className="muted small">Unknown mesh checks: {unknown.join(', ')}.</p>
      : !findings.length && <p className="muted small">No boundary, non-manifold, degenerate-face, or winding issues reported.</p>}
  </article>;
}

export function GeometryFindings({ scene, plate, revision, envelope }: {
  scene: Scene; plate?: Scene['plates'][number]; revision: number; envelope?: Schemas['BuildEnvelopeMm'];
}) {
  const heading = useId();
  const membership = new Set(plate?.objectIds);
  const objects = scene.objects.filter(o => membership.has(o.objectId));
  const complete = objects.length === plate?.objectIds.length && new Set(objects.map(o => o.objectId)).size === membership.size;
  return <section className="stack" aria-labelledby={heading} style={{ overflowWrap: 'anywhere' }}>
    <h2 id={heading}>Geometry review</h2>
    {plate ? <>
      <p className="small" role="status">Plate {plate.id} · Revision {revision}</p>
      {objects.length ? objects.map(item => <ObjectFindings key={item.objectId} item={item}/>) : <p className="muted small">No objects on this plate.</p>}
      <BedFit objects={objects} complete={complete} envelope={envelope}/>
      <div className="muted small">
        <p>Not assessed in this review: self-intersections, thin features, or support needs.</p>
        <p>These mesh checks do not establish printability.</p>
      </div>
    </> : <p className="muted small">No plate is available for review.</p>}
  </section>;
}
