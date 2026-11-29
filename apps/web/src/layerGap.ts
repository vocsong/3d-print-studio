import type { Layer, Segment } from './toolpathView';

export const layerGapDistanceMm = 1;
const maxPairRows = 16_384;
// The only schema this advisory check accepts is the pinned 256 mm P2S preview.
const envelopeMm = 256;
const coordinateTolerance = 0.00501;
const depositedZTolerance = 0.02001;
const pad = layerGapDistanceMm + 0.00001;
// One-mm cells with indices -2 through 257, plus one sentinel on each axis.
const firstCell = -2;
const cells = 260;
const stride = cells + 1;
type XY = readonly [number, number];

type Finding = { deposited: number; separated: number; example: readonly [XY, XY] | null };
export type LayerGap =
  | { status: 'first_layer' }
  | { status: 'not_assessed'; reason: 'row_limit' | 'unfamiliar_layer' }
  | ({ status: 'compared' } & Finding);

function inEnvelope(value: number) {
  return value >= -coordinateTolerance && value <= envelopeMm + coordinateTolerance;
}

function validDepositedRow(row: Segment, z: number) {
  return inEnvelope(row[0]) && inEnvelope(row[1]) && inEnvelope(row[2]) &&
    inEnvelope(row[3]) && inEnvelope(row[4]) && inEnvelope(row[5]) &&
    Math.abs(row[2] - z) <= depositedZTolerance && Math.abs(row[5] - z) <= depositedZTolerance;
}

function validLayer(layer: Layer) {
  return layer.z > 0 && inEnvelope(layer.z) && layer.height >= 0.001 && layer.height <= 1;
}

function cellIndex(coordinate: number) {
  return Math.floor(coordinate) - firstCell;
}

function rectangle(row: Segment, padding: number) {
  return [cellIndex(Math.min(row[0], row[3]) - padding), cellIndex(Math.min(row[1], row[4]) - padding),
    cellIndex(Math.max(row[0], row[3]) + padding), cellIndex(Math.max(row[1], row[4]) + padding)] as const;
}

function integrate(grid: Int32Array, occupiedOnly: boolean) {
  for (let y = 0; y < cells; ++y) {
    let across = 0;
    for (let x = 0; x < cells; ++x) {
      const i = y * stride + x;
      across += occupiedOnly ? Number(grid[i] > 0) : grid[i];
      grid[i] = across + (y ? grid[i - stride] : 0);
    }
  }
}

// Run only on a checked, parsed preview. Empty overlap of the padded XY cell
// rectangles proves separation of the stored chords, but overlap proves nothing.
// Work is linear in pair rows plus two fixed grid passes, never all-pairs.
export function compareLayerGap(current: Layer, previous?: Layer): LayerGap {
  if (current.index === 0 && !previous) return { status: 'first_layer' };
  if (!previous || current.index !== previous.index + 1 || !validLayer(current) || !validLayer(previous) ||
      current.z <= previous.z || Math.abs(current.z - previous.z - current.height) > coordinateTolerance) {
    return { status: 'not_assessed', reason: 'unfamiliar_layer' };
  }
  if (previous.segments.length + current.segments.length > maxPairRows) {
    return { status: 'not_assessed', reason: 'row_limit' };
  }
  const grid = new Int32Array(stride * stride);
  let priorDeposited = false;
  for (const row of previous.segments) {
    if (row[7] === null) continue;
    if (!validDepositedRow(row, previous.z)) return { status: 'not_assessed', reason: 'unfamiliar_layer' };
    priorDeposited = true;
    const [x0, y0, x1, y1] = rectangle(row, pad);
    // Inclusive rectangle: four difference-array updates, not an area scan.
    ++grid[y0 * stride + x0];
    --grid[y0 * stride + x1 + 1];
    --grid[(y1 + 1) * stride + x0];
    ++grid[(y1 + 1) * stride + x1 + 1];
  }
  if (!priorDeposited) return { status: 'not_assessed', reason: 'unfamiliar_layer' };
  integrate(grid, false);  // How many padded prior rectangles cover each cell.
  integrate(grid, true);   // Summed area of cells covered at least once.
  const sum = (x: number, y: number) => x < 0 || y < 0 ? 0 : grid[y * stride + x];

  let deposited = 0, separated = 0;
  let example: Finding['example'] = null;
  for (const row of current.segments) {
    if (row[7] === null) continue;
    if (!validDepositedRow(row, current.z)) return { status: 'not_assessed', reason: 'unfamiliar_layer' };
    ++deposited;
    if (row[0] === row[3] && row[1] === row[4]) continue;
    const [x0, y0, x1, y1] = rectangle(row, 0);
    const occupied = sum(x1, y1) - sum(x0 - 1, y1) - sum(x1, y0 - 1) + sum(x0 - 1, y0 - 1);
    if (occupied === 0) {
      ++separated;
      example ??= [[row[0], row[1]], [row[3], row[4]]];
    }
  }
  return deposited ? { status: 'compared', deposited, separated, example } : { status: 'not_assessed', reason: 'unfamiliar_layer' };
}
