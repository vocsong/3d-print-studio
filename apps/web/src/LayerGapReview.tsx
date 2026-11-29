import { useState } from 'react';
import { compareLayerGap, layerGapDistanceMm, type LayerGap } from './layerGap';
import type { Layer } from './toolpathView';

function GapResult({ finding }: { finding: LayerGap }) {
  if (finding.status === 'first_layer') return <>No previous recorded layer.</>;
  if (finding.status === 'not_assessed') return <>Not assessed: {finding.reason === 'row_limit'
    ? 'this pair of layers exceeds the review limit.' : 'this pair does not have the expected spacing or path coordinates.'}</>;
  if (finding.separated === 0) return <>No gap confirmed by this check.</>;
  const xy = (point: readonly [number, number]) => `(${point[0]}, ${point[1]})`;
  return <>
    <div>{finding.separated} of {finding.deposited} deposited preview segments confirmed more than {layerGapDistanceMm} mm away in XY from every deposited path on the previous layer.</div>
    {finding.example && <div>Example segment: {xy(finding.example[0])} → {xy(finding.example[1])} mm.</div>}
  </>;
}

export function LayerGapReview({ current, previous }: { current: Layer; previous?: Layer }) {
  const [finding, setFinding] = useState<LayerGap>();
  return <section className="stack" aria-label="Layer gap check">
    <div className="button-row"><button type="button" className="quiet" onClick={() => setFinding(compareLayerGap(current, previous))}>Compare with previous layer</button></div>
    <div className="muted small" role="status">{finding && <GapResult finding={finding}/>}</div>
    {finding && <p className="muted small">This check compares saved path centres, ignoring travel and display filters. It can miss gaps and does not determine physical islands or support needs.</p>}
  </section>;
}
