import type { ToolpathView } from './toolpathView';

export const featureLayerRoles = ['Bridge', 'Overhang wall'] as const;
export type FeatureLayerRole = typeof featureLayerRoles[number];
export type FeatureLayerRange = [first: number, last: number];
export type FeatureLayerIndex = { marked: number; ranges: FeatureLayerRange[] };

export type FeatureLayerReceipt = {
  engine?: { id?: string; version?: string; variant?: string; recipe?: string; runner?: string };
  profile?: { id?: string; engine?: string; variant?: string; profileHash?: string };
};

// Scoped to receipts from the two pinned recipes exercised by the native coupons.
// Don't resolve History against the host's current catalog or widen this on name alone.
const variant = 'bambu-win-x64-02.09.01.70';
const stockProfiles = new Map([
  ['bambu-p2s-04-pla-standard', '95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a'],
  ['bambu-p2s-04-petg-standard', 'c457833260c5938deb874496bba1945d70dd010cc284d5bb86dbb9bf3b6458ad'],
]);

export function hasQualifiedFeatureLabels({ engine, profile }: FeatureLayerReceipt) {
  return engine?.id === 'bambu' && engine.variant === variant && engine.version === '02.09.01.70' &&
    engine.recipe === 'bambu-win-p2s-3mf-v1' && engine.runner === 'windows-appcontainer-v1' &&
    profile?.engine === 'bambu' && profile.variant === variant && !!profile.id && !!profile.profileHash &&
    stockProfiles.get(profile.id) === profile.profileHash;
}

function markLayer(index: FeatureLayerIndex, layer: number) {
  ++index.marked;
  const last = index.ranges.at(-1);
  if (last && last[1] + 1 === layer) last[1] = layer;
  else index.ranges.push([layer, layer]);
}

// Only consume schema- and hash-verified v1 data. Layer ordinals are preserved,
// including holes. This indexes role presence, not move counts or geometry.
export function indexFeatureLayers(tool: ToolpathView): Record<FeatureLayerRole, FeatureLayerIndex> {
  const bridge = tool.legend.indexOf('Bridge'), overhang = tool.legend.indexOf('Overhang wall');
  const result = { Bridge: { marked: 0, ranges: [] }, 'Overhang wall': { marked: 0, ranges: [] } };
  if (bridge < 1 && overhang < 1) return result;
  for (const layer of tool.layers) {
    let hasBridge = false, hasOverhang = false;
    for (const row of layer.segments) {
      if (row[7] === null || row[6] === 0) continue;
      if (row[6] === bridge) hasBridge = true;
      else if (row[6] === overhang) hasOverhang = true;
      if ((hasBridge || bridge < 1) && (hasOverhang || overhang < 1)) break;
    }
    if (hasBridge) markLayer(result.Bridge, layer.index);
    if (hasOverhang) markLayer(result['Overhang wall'], layer.index);
  }
  return result;
}
