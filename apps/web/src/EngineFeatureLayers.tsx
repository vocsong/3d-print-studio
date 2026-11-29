import { useMemo, useState } from 'react';
import { featureLayerRoles, hasQualifiedFeatureLabels, indexFeatureLayers } from './featureLayerReview';
import type { FeatureLayerIndex, FeatureLayerReceipt, FeatureLayerRole } from './featureLayerReview';
import type { ToolpathView } from './toolpathView';

const rangesPerPage = 8;

function RoleLayers({ role, result, onLayer }: { role: FeatureLayerRole; result: FeatureLayerIndex; onLayer: (index: number) => void }) {
  const [page, setPage] = useState(0);
  const offset = page * rangesPerPage;
  const total = result.ranges.length;
  const lastPage = Math.max(0, Math.ceil(total / rangesPerPage) - 1);
  return <section className="stack" aria-label={role}>
    <div className="mini-title">{role}</div>
    {total === 0 ? <p className="muted small">No matching deposition recorded.</p> : <>
      <p className="muted small">{result.marked} marked {result.marked === 1 ? 'layer' : 'layers'} in {total} {total === 1 ? 'range' : 'ranges'}.</p>
      <div className="button-row">{result.ranges.slice(offset, offset + rangesPerPage).map(([first, last]) => {
        const label = first === last ? `layer ${first + 1}` : `layers ${first + 1}–${last + 1}`;
        return <button className="quiet" type="button" key={first} aria-label={`Jump to ${role} ${label}`} onClick={() => onLayer(first)}>{label}</button>;
      })}</div>
      {lastPage > 0 && <div className="button-row">
        <button type="button" className="quiet" disabled={!page} onClick={() => setPage(page - 1)}>Previous {role} ranges</button>
        <button type="button" className="quiet" disabled={page === lastPage} onClick={() => setPage(page + 1)}>Next {role} ranges</button>
        <span className="muted small" role="status">Ranges {offset + 1}–{Math.min(total, offset + rangesPerPage)} of {total}</span>
      </div>}
    </>}
  </section>;
}

export function EngineFeatureLayers({ tool, receipt, onLayer }: { tool: ToolpathView; receipt: FeatureLayerReceipt; onLayer: (index: number) => void }) {
  const qualified = hasQualifiedFeatureLabels(receipt);
  const indexed = useMemo(() => qualified ? indexFeatureLayers(tool) : null, [qualified, tool]);
  return <details className="details"><summary>Engine-reported feature layers</summary>
    {indexed ? <div className="stack">
      <p className="muted small">These deposition labels come from the saved slicer preview, not a support assessment. No matching labels doesn’t mean supports are unnecessary.</p>
      <p className="muted small">Ranges cover the whole plate. Jumping keeps your display filters, which may hide these paths.</p>
      {featureLayerRoles.map(role => <RoleLayers key={role} role={role} result={indexed[role]} onLayer={onLayer}/>)}
    </div> : <p className="muted small">Feature layer review is unavailable for this saved engine and profile.</p>}
  </details>;
}
