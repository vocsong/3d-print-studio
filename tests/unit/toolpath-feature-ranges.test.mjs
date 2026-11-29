import assert from 'node:assert/strict';
import test from 'node:test';
import { hasQualifiedFeatureLabels, indexFeatureLayers } from '../../apps/web/src/featureLayerReview.ts';

const variant = 'bambu-win-x64-02.09.01.70';
const pla = { id: 'bambu-p2s-04-pla-standard', profileHash: '95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a' };
const petg = { id: 'bambu-p2s-04-petg-standard', profileHash: 'c457833260c5938deb874496bba1945d70dd010cc284d5bb86dbb9bf3b6458ad' };
function receipt(preset) {
  return { engine: { id: 'bambu', version: '02.09.01.70', variant, recipe: 'bambu-win-p2s-3mf-v1', runner: 'windows-appcontainer-v1' },
    profile: { engine: 'bambu', variant, ...preset } };
}

const legend = ['Travel', 'Outer wall', 'Bridge', 'Overhang wall', 'Internal bridge', 'BRIDGE', 'Floating vertical shell'];
function tool(...layers) {
  return { legend, layers: layers.map((segments, index) => ({ index, z: (index + 1) * .2, height: .2,
    segments: segments.map(item => {
      const [label, filament, object] = Array.isArray(item) ? item : [item, item === 0 ? null : 1, null];
      return [20, 20, .2, 30, 30, .2, label, filament, object];
    }) })), objectIds: [], filamentIds: [1] };
}
const neither = { Bridge: { marked: 0, ranges: [] }, 'Overhang wall': { marked: 0, ranges: [] } };

test('feature layers are qualified by saved build, recipe, profile ID and hash', () => {
  const stock = receipt(pla);
  assert.equal(hasQualifiedFeatureLabels(stock), true);
  assert.equal(hasQualifiedFeatureLabels(receipt(petg)), true);
  for (const [key, value] of Object.entries({ id: 'orca', version: '02.09.02.01', variant: 'other', recipe: 'other', runner: undefined })) {
    assert.equal(hasQualifiedFeatureLabels({ ...stock, engine: { ...stock.engine, [key]: value } }), false);
  }
  for (const patch of [{ profileHash: '0'.repeat(64) }, { profileHash: undefined }, { variant: undefined },
    { id: 'bambu-p2s-04-pla-stock-quality-probe' }, { engine: 'orca' }, petg]) {
    const changed = { ...stock, profile: { ...stock.profile, ...patch } };
    if (patch === petg) assert.equal(hasQualifiedFeatureLabels(changed), true);
    else assert.equal(hasQualifiedFeatureLabels(changed), false);
  }
  assert.equal(hasQualifiedFeatureLabels({ ...stock, profile: { ...stock.profile, id: petg.id } }), false);
  assert.equal(hasQualifiedFeatureLabels({}), false);
});

test('groups consecutive deposited role layers, preserves holes, and counts chords only once per layer', () => {
  const view = tool([1], [2, 2, 3], [2, 4], [4, 5, 6], [[3, 1, null], [2, 2, 403]], [1]);
  assert.deepEqual(indexFeatureLayers(view), {
    Bridge: { marked: 3, ranges: [[1, 2], [4, 4]] }, 'Overhang wall': { marked: 2, ranges: [[1, 1], [4, 4]] },
  });
});

test('unused legend entries, near-case labels, and travel cannot mark a layer', () => {
  assert.deepEqual(indexFeatureLayers(tool([0, 1, 4, 5, 6], [[2, null, 10], [3, null, 11], [0, null, 40], 1])), neither);
  const noRoles = tool([0, 1]);
  assert.deepEqual(indexFeatureLayers({ ...noRoles, legend: legend.slice(0, 2) }), neither);
});

test('indexes both ends of the v1 layer limit without dropping exact ranges', () => {
  const layers = Array.from({ length: 3000 }, (_, i) => [i % 2 === 0 ? 2 : 3]);
  const result = indexFeatureLayers(tool(...layers));
  assert.equal(result.Bridge.marked, 1500);
  assert.equal(result['Overhang wall'].marked, 1500);
  assert.equal(result.Bridge.ranges.length, 1500);
  assert.equal(result['Overhang wall'].ranges.length, 1500);
  assert.deepEqual(result.Bridge.ranges.at(0), [0, 0]);
  assert.deepEqual(result['Overhang wall'].ranges.at(-1), [2999, 2999]);
});
