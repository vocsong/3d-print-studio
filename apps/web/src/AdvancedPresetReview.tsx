import type { Schemas } from './api';

const number = new Intl.NumberFormat('en-SG', { maximumFractionDigits: 6 });
const positive = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value > 0;

function quantity(value: number | null | undefined, suffix: string) {
  return positive(value) ? number.format(value) + suffix : 'Unknown';
}

function entrySpan(span: Schemas['PresetEntrySpan'] | null | undefined, units: string) {
  if (!span || !positive(span.min) || !positive(span.max) || span.max < span.min) return 'Unknown';
  return `${number.format(span.min)}${span.min === span.max ? '' : `–${number.format(span.max)}`} ${units}`;
}

function targets(first?: number | null, later?: number | null) {
  if (!positive(first) && !positive(later)) return 'Unknown';
  return `${quantity(first, ' °C')} first layer · ${quantity(later, ' °C')} later layers`;
}

export function AdvancedPresetReview({ review }: { review?: Schemas['AdvancedProfileReview'] | null }) {
  const pattern = review?.sparseInfillPattern === 'grid' ? 'Grid' : review?.sparseInfillPattern === 'gyroid' ? 'Gyroid' : 'Unknown';
  const rows = [
    ['Infill pattern', pattern],
    ['Nominal outer-wall width', quantity(review?.nominalOuterWallWidthMm, ' mm')],
    ['First-layer speed entries', entrySpan(review?.initialLayerSpeedEntriesMmPerSecond, 'mm/s')],
    ['Outer-wall speed entries', entrySpan(review?.outerWallSpeedEntriesMmPerSecond, 'mm/s')],
    ['Volumetric limit entries', entrySpan(review?.volumetricLimitEntriesMm3PerSecond, 'mm³/s')],
    ['Nozzle preset targets', targets(review?.firstLayerNozzleC, review?.laterLayerNozzleC)],
    ['Bed preset targets', targets(review?.firstLayerBedC, review?.laterLayerBedC)],
    ['Flow multiplier', quantity(review?.flowRatio, '×')],
  ];
  return <details className="details"><summary>Advanced preset values</summary>
    <dl>{rows.map(([label, value]) => <div className="timeline-row" key={label}><dt>{label}</dt><dd style={{ margin: 0, textAlign: 'right' }}><strong>{value}</strong></dd></div>)}</dl>
    <p className="muted small">Ranges describe the stock preset entries, not achieved speed or flow, active limits, or editable ranges. No array index is assumed.</p>
    <p className="muted small">Line width is nominal; temperature targets and the extrusion multiplier come from the selected preset, not printer measurements. Missing or ambiguous values stay unknown.</p>
  </details>;
}
