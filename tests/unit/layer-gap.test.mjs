import assert from 'node:assert/strict';
import test from 'node:test';
import { compareLayerGap } from '../../apps/web/src/layerGap.ts';

const path = (a, b, z, { role = 1, slot = 1, object = null } = {}) => [...a, z, ...b, z, role, slot, object];
const lower = segments => ({ index: 0, z: .2, height: .2, segments });
const upper = (segments, z = .4, height = .2) => ({ index: 1, z, height, segments });
const wall = path([10, 10], [20, 10], .2, { object: 101 });
const far = path([40, 40], [45, 40], .4);
const unknownLayer = { status: 'not_assessed', reason: 'unfamiliar_layer' };
const finding = (deposited, separated = 0, example = null) => ({ status: 'compared', deposited, separated, example });

function ends(row) { return [row.slice(0, 2), row.slice(3, 5)]; }

test('finds a far unlabelled path, not a bridge crossing prior deposition, and ignores travel', () => {
  const support = path([30, 10], [30, 14], .2, { role: 2 });
  const bridge = path([18, 12], [32, 12], .4, { role: 3, slot: 2, object: 102 });
  const behindTravel = path([40, 40], [45, 40], .2, { role: 0, slot: null });
  const aligned = path([19, 10], [11, 10], .4, { object: 102 });
  const travel = path([48, 53], [50, 57], .4, { role: 0, slot: null, object: 101 });
  const previous = lower([wall, support, behindTravel]);
  assert.deepEqual(compareLayerGap(upper([aligned, bridge, far, travel]), previous), finding(3, 1, ends(far)));
  const a = path([40, 40], [42, 41], .4), b = path([42, 41], [45, 40], .4);
  assert.deepEqual(compareLayerGap(upper([aligned, bridge, a, b, travel]), previous), finding(4, 2, ends(a)));
});

test('1 mm boundary and shared coarse cell do not confirm separation', () => {
  const previous = lower([wall]);
  for (const y of [11, 11.5, 11.99999]) {
    assert.deepEqual(compareLayerGap(upper([path([11, y], [19, y], .4)]), previous), finding(1));
  }
  const witness = path([11, 12], [19, 12], .4);
  assert.deepEqual(compareLayerGap(upper([witness]), previous), finding(1, 1, ends(witness)));
  // Both ends look far away, but part of this chord crosses the lower wall.
  const crossing = path([15, 7], [15, 13], .4);
  assert.deepEqual(compareLayerGap(upper([crossing]), previous), finding(1));
});

test('first and adjacent recorded layers are distinguished from unfamiliar gaps or bounds', () => {
  const previous = lower([wall]);
  assert.deepEqual(compareLayerGap(previous), { status: 'first_layer' });
  assert.deepEqual(compareLayerGap(upper([far])), unknownLayer);
  assert.deepEqual(compareLayerGap(upper([path([40, 40], [45, 40], .45)], .45, .25), previous), finding(1, 1, ends(far)));
  assert.deepEqual(compareLayerGap(upper([path([40, 40], [45, 40], .6)], .6, .2), previous), unknownLayer);
  assert.deepEqual(compareLayerGap(upper([far]), { ...previous, index: 2 }), unknownLayer);
  assert.deepEqual(compareLayerGap(upper([far, path([255, 40], [256.006, 40], .4)]), previous), unknownLayer);
  assert.deepEqual(compareLayerGap(upper([far, path([40, 40], [45, 40], .421)]), previous), unknownLayer);
  assert.deepEqual(compareLayerGap(upper([far]), lower([path([10, -.006], [11, 0], .2)])), unknownLayer);
});

test('the capped grid includes rounded bed edges and zero-length lower projections', () => {
  const low = path([-.005, -.005], [0, 0], .2);
  const high = path([256.005, 256.005], [256.005, 256.005], .2);
  const nearLow = path([-.005, 0], [0, 0], .4);
  const nearHigh = path([255.3, 256.005], [256.005, 256.005], .4);
  const degenerate = path([40, 40], [40, 40], .4);
  assert.deepEqual(compareLayerGap(upper([nearLow, nearHigh, degenerate, far]), lower([low, high])), finding(4, 1, ends(far)));
});

test('16,384 raw rows can be compared, but one more row including travel declines all findings', () => {
  const padded = Array(16_383).fill(wall);
  assert.deepEqual(compareLayerGap(upper([far]), lower(padded)), finding(1, 1, ends(far)));
  const travel = path([40, 40], [45, 40], .2, { role: 0, slot: null });
  assert.deepEqual(compareLayerGap(upper([far]), lower([...padded, travel])), { status: 'not_assessed', reason: 'row_limit' });
});

test('bounded grid agrees with an independent rectangle-overlap check on seeded path pairs', () => {
  let state = 4567;
  const random = () => ((state = (Math.imul(state, 1664525) + 1013904223) >>> 0) / 2 ** 32);
  const coord = base => base + Math.floor(random() * 50) / 5;
  const rows = z => Array.from({ length: 96 }, (_, i) => {
    const x = coord((i % 3) * 18), y = coord((i % 4) * 18);
    return path([x, y], [x + .2 + random() * 2, y + (random() - .5) * 1.5], z);
  });
  // Shift up a millimetre so no candidate exceeds the lower envelope.
  const move = row => [row[0], row[1] + 1, row[2], row[3], row[4] + 1, ...row.slice(5)];
  const supportedByCell = (a, b) => [0, 1].every(axis => {
    const a0 = Math.floor(Math.min(a[axis], a[axis + 3]));
    const a1 = Math.floor(Math.max(a[axis], a[axis + 3]));
    return Math.floor(Math.min(b[axis], b[axis + 3]) - 1.00001) <= a1 &&
      Math.floor(Math.max(b[axis], b[axis + 3]) + 1.00001) >= a0;
  });
  const previous = rows(.2).map(move), current = rows(.4).map(move);
  const witnesses = current.filter(a => !previous.some(b => supportedByCell(a, b)));
  assert.ok(witnesses.length > 0 && witnesses.length < current.length);
  assert.deepEqual(compareLayerGap(upper(current), lower(previous)), finding(current.length, witnesses.length, ends(witnesses[0])));
});
