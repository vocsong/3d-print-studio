// The viewer consumes the stored, validated preview, never raw G-code or a mesh proxy.
export type Segment = [number, number, number, number, number, number, number, number | null, number | null];
export type Layer = { index: number; z: number; height: number; segments: Segment[] };
export type ToolpathView = { legend: string[]; layers: Layer[]; filamentIds: number[]; objectIds: number[] };

const maxPreviewBytes = 32 * 1024 ** 2;
const maxLayers = 3000;
const maxSegments = 200_000;
const columns = ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId'];
const safeInt = (value: unknown, min: number, max = Number.MAX_SAFE_INTEGER): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= min && value <= max;
const finite = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);

function need(condition: unknown): asserts condition {
  if (!condition) throw new Error('The saved toolpath preview format could not be verified. Slice the plate again to review it.');
}

async function boundedBody(response: Response) {
  const reader = response.body?.getReader();
  if (!reader) throw new Error('The toolpath preview could not be retrieved.');
  const chunks: Uint8Array[] = [];
  let size = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > maxPreviewBytes) {
        void reader.cancel().catch(() => undefined);
        throw new Error('This toolpath preview exceeds the browser review limit. Slice a simpler plate.');
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
  return bytes;
}

function indexPreview(value: unknown, plate: number, expectedLayers: number): ToolpathView {
  need(value && typeof value === 'object');
  const raw = value as Record<string, unknown>;
  need(raw.schemaVersion === 1 && raw.dialect === 'bambu-p2s-gcode-v1' && raw.units === 'mm' &&
    raw.coordinateSpace === 'machine' && raw.plate === plate && Array.isArray(raw.segmentColumns));
  need(raw.segmentColumns.length === columns.length && columns.every((col, i) => (raw.segmentColumns as unknown[])[i] === col));
  const { legend, layers, segmentCount } = raw;
  need(Array.isArray(legend) && legend[0] === 'Travel' && legend.length <= 128 &&
    legend.every(label => typeof label === 'string' && label.length > 0 && label.length <= 128) && new Set(legend).size === legend.length);
  need(Array.isArray(layers) && layers.length === expectedLayers && safeInt(layers.length, 1, maxLayers) && safeInt(segmentCount, 1, maxSegments));
  const filaments = new Set<number>(), objects = new Set<number>();
  let count = 0, lastZ = 0;
  for (const [index, layer] of layers.entries()) {
    need(layer && layer.index === index && finite(layer.z) && layer.z > lastZ && finite(layer.height) && layer.height > 0 &&
      Array.isArray(layer.segments) && layer.segments.length > 0);
    lastZ = layer.z;
    count += layer.segments.length;
    need(count <= segmentCount);
    let deposition = false;
    for (const row of layer.segments) {
      need(Array.isArray(row) && row.length === columns.length &&
        finite(row[0]) && finite(row[1]) && finite(row[2]) && finite(row[3]) && finite(row[4]) && finite(row[5]) &&
        safeInt(row[6], 0, legend.length - 1) && (row[8] === null || safeInt(row[8], 0, 999_999_999)));
      if (row[6] === 0) {
        need(row[7] === null); // Travel isn't a logical-filament movement.
      } else {
        need(safeInt(row[7], 1));
        deposition = true;
        filaments.add(row[7]);
        if (row[8] !== null) objects.add(row[8]);
      }
    }
    need(deposition);
  }
  need(count === segmentCount);
  return { legend, layers, filamentIds: [...filaments].sort((a, b) => a - b), objectIds: [...objects].sort((a, b) => a - b) };
}

export async function readVerifiedToolpaths(response: Response, sha256: string | undefined, plate: number, layers: number) {
  if (!response.ok) throw new Error('The toolpath preview could not be retrieved.');
  if (!sha256 || !/^[0-9a-f]{64}$/.test(sha256) || !globalThis.crypto?.subtle) {
    throw new Error('The saved toolpath preview cannot be verified here. Use the local or trusted HTTPS Studio address and slice again if needed.');
  }
  const bytes = await boundedBody(response);
  const hash = await crypto.subtle.digest('SHA-256', bytes);
  const actual = Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== sha256) throw new Error('The saved toolpath preview does not match this slice. Slice the plate again before reviewing it for printing.');
  let data: unknown;
  try { data = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)); }
  catch { throw new Error('The saved toolpath preview could not be decoded. Slice the plate again to review it.'); }
  return indexPreview(data, plate, layers);
}

export function visiblePaths(layer: Layer, legend: string[], types: ReadonlySet<string>, filament: string, object: string) {
  const groups = new Map<number, Segment[]>();
  for (const row of layer.segments) {
    const feature = row[6];
    if (!types.has(legend[feature])) continue;
    // Body travel markers can carry the previous object's ID. Don't imply ownership.
    if (feature === 0 && (filament || object)) continue;
    if ((filament && String(row[7]) !== filament) || (object && String(row[8]) !== object)) continue;
    let group = groups.get(feature);
    if (!group) { group = []; groups.set(feature, group); }
    group.push(row);
  }
  return [...groups.entries()].sort(([a], [b]) => a - b);
}
