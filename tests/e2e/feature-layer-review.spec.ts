import type { Locator } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { compactSlice, routeHistoryJobs, routeJobDetails } from './support/history';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { previewBytes, previewFixture } from './support/toolpath';
import { libraryImport } from './support/ui';

type Schemas = components['schemas'];
type ReceiptEngine = { id: string; version: string; variant: string; recipe: string; runner: string };
const engine = { id: 'bambu', version: '02.09.01.70', variant: 'bambu-win-x64-02.09.01.70',
  recipe: 'bambu-win-p2s-3mf-v1', runner: 'windows-appcontainer-v1' } satisfies ReceiptEngine;
// Receipt identities from the native coupon evidence; the toolpaths below are synthetic.
const pla: Schemas['PreparationProfile'] = {
  id: 'bambu-p2s-04-pla-standard', profileHash: '95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a',
  engine: engine.id, variant: engine.variant, label: 'Fixture PLA Standard', machine: 'Bambu Lab P2S',
  material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2, presets: { process: 'Standard' },
  effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1], upstreamFilamentId: 'fixture-filament',
  approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};
const petg: Schemas['PreparationProfile'] = {
  ...pla, id: 'bambu-p2s-04-petg-standard', profileHash: 'c457833260c5938deb874496bba1945d70dd010cc284d5bb86dbb9bf3b6458ad',
  material: 'PETG', label: 'Fixture PETG Standard',
};

function toolpaths(rolesByLayer: number[][]) {
  const layers = rolesByLayer.map((roles, index) => {
    const z = (index + 1) / 5;
    return { index, z, height: 0.2, segments: [
      [106, 118, z, 118, 118, z, 0, null, 901],
      [118, 118, z, 138, 118, z, 1, 1, 101],
      ...roles.map((role, i) => [152, 118 + i, z, 172, 118 + i, z, role, 1, 102]),
    ] };
  });
  return { ...previewFixture, layers,
    legend: ['Travel', 'Outer wall', 'Bridge', 'Overhang wall', 'Bridge skin', 'Overhang Wall', 'Floating vertical shell'],
    segmentCount: layers.reduce((total, layer) => total + layer.segments.length, 0),
    depositionMoveCount: layers.reduce((total, layer) => total + layer.segments.length - 1, 0),
  };
}

// Bridge: 2–3 and 5; Overhang wall: 1 and 3–5. Duplicate rows on one layer count only once.
const markedPaths = toolpaths([[3, 4, 6], [2, 2, 5], [2, 3], [3, 4], [2, 3, 3]]);
const marked = previewBytes(markedPaths);
// Exact labels remain in the legend but have no deposition rows. Near names are not roles.
const unmarked = previewBytes(toolpaths([[4], [5], [6], [4], [5]]));
const wrongSchema = previewBytes({ ...markedPaths, schemaVersion: 99 });

function completed(id: string, previewSha256: string, profile = pla, receiptEngine = engine,
  binding = { projectId: 'fixture-project', projectPlate: id, revision: 1 }, layerCount = markedPaths.layers.length): Schemas['Job'] {
  return { id, kind: 'slice', state: 'completed', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:01:00Z',
    attempts: 1, cancelRequested: false, error: null,
    result: { id, ...binding, plate: 1, assetId: `archive-${id}`, previewAssetId: `paths-${id}`,
      artifactSha256: 'b'.repeat(64), filename: 'fixture.gcode.3mf', profile, engine: receiptEngine, provenance: { previewSha256 },
      filaments: [{ projectFilamentId: 'slot-1', material: profile.material, used: true, index: 0 }],
      summary: { layerCount, envelopeMm: [256, 256, 256], estimatedSeconds: 3599,
        estimatedGrams: 2, filaments: [{ filamentId: 1, material: profile.material }] } },
  };
}

test('verified feature layers jump locally in History and Prepare and never reuse a previous receipt', async ({ page, studio, isMobile }) => {
  await bootstrap(page, studio);
  const projectId = await libraryImport(page, 'Feature layer fixture');
  const projectPath = `/projects/${projectId}` as const;
  const project = await readJson<Schemas['Project']>(page, projectPath);
  const slicePath = `${projectPath}/slices` as const;
  const prepare = completed('prepare', marked.sha256, petg, engine, {
    projectId, projectPlate: project.scene.plates[0].id, revision: project.currentRevision,
  });
  const history = [completed('marked', marked.sha256), completed('unmarked', unmarked.sha256),
    completed('unknown-engine', marked.sha256, pla, { ...engine, recipe: 'unfamiliar-recipe' }),
    completed('unknown-profile', marked.sha256, { ...pla, profileHash: 'a'.repeat(64) }),
    completed('wrong-digest', unmarked.sha256), completed('wrong-schema', wrongSchema.sha256)];
  const captured: Schemas['SliceRequest'][] = [];
  const writes: string[] = [];
  let releaseUnmarked!: () => void;
  const holdUnmarked = new Promise<void>(resolve => { releaseUnmarked = resolve; });
  await routeHistoryJobs(page, studio.origin, () => history.map(compactSlice));
  await routeJobDetails(page, studio.origin, [...history, prepare]);
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [petg] }));
  await page.route(`${studio.origin}${API}/assets/paths-*`, async route => {
    const id = new URL(route.request().url()).pathname.split('/paths-')[1];
    if (id === 'unmarked') await holdUnmarked;
    const bytes = id === 'unmarked' ? unmarked : id === 'wrong-schema' ? wrongSchema : marked;
    await route.fulfill({ contentType: 'application/json', body: bytes.body });
  });
  // After importing the fixture, only the explicit Prepare slice POST is expected, and even it never reaches the service.
  await page.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (isRequest(slicePath, 'POST')(request)) {
      captured.push(request.postDataJSON());
      return route.fulfill({ status: 202, json: prepare });
    }
    writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    await route.abort('blockedbyclient');
  });

  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  const reviews = page.getByRole('button', { name: 'Review toolpaths', exact: true });
  const selectReceipt = (id: string) => reviews.nth(history.findIndex(job => job.id === id)).click();
  const disclosure = page.getByText('Engine-reported feature layers', { exact: true });
  const caveat = page.getByText(/not a support assessment/);
  const bridge = page.getByRole('region', { name: 'Bridge', exact: true });
  const overhang = page.getByRole('region', { name: 'Overhang wall', exact: true });
  const slider = page.getByRole('slider', { name: 'Layer', exact: true });
  const plot = page.getByRole('img', { name: /^XY toolpaths,/ });
  const proceed = page.getByRole('button', { name: 'Review printer and AMS' });
  const jumps = page.getByRole('button', { name: /^Jump to / });
  const openReview = async () => {
    await expect(disclosure).toBeVisible({ timeout: 4000 });
    await activate(disclosure);
  };
  const expectLayer = async (layer: number) => {
    await expect(slider).toHaveValue(String(layer));
    await expect(page.getByRole('img', { name: new RegExp(`^XY toolpaths, layer ${layer},`) })).toBeVisible();
  };
  const jump = (role: Locator, name: string) => role.getByRole('button', { name, exact: true });

  await page.goto('/#/history');
  await expect(reviews).toHaveCount(history.length);
  await selectReceipt('marked');
  await expectLayer(1);
  await expect(bridge).toHaveCount(0);
  await expect(overhang).toHaveCount(0);
  await openReview();
  await expect(caveat).toBeVisible();
  await expect(bridge.getByText('3 marked layers in 2 ranges.', { exact: true })).toBeVisible();
  await expect(overhang.getByText('4 marked layers in 2 ranges.', { exact: true })).toBeVisible();
  await expect(jumps).toHaveCount(4);

  const bridgeFilter = page.getByRole('checkbox', { name: 'Bridge', exact: true });
  const overhangFilter = page.getByRole('checkbox', { name: 'Overhang wall', exact: true });
  const travel = page.getByRole('checkbox', { name: 'Travel', exact: true });
  const object = page.getByRole('combobox', { name: 'Object', exact: true });
  const filament = page.getByRole('combobox', { name: 'Filament', exact: true });
  const price = page.getByRole('spinbutton', { name: 'Filament cost (SGD/kg)', exact: true });
  await bridgeFilter.uncheck();
  await overhangFilter.uncheck();
  await travel.check();
  await object.selectOption('101');
  await filament.selectOption('1');
  await price.fill('20');
  const estimates = [page.getByText('1 h', { exact: true }), page.getByText('2 g', { exact: true }),
    page.getByText(/Estimated material cost: .*0\.04$/)];
  for (const estimate of estimates) await expect(estimate).toBeVisible();

  await jump(bridge, 'Jump to Bridge layers 2–3').press('Enter');
  await expectLayer(2);
  await expect(page.getByText('Showing 1 of 5 segments on this layer.', { exact: true })).toBeVisible();
  await activate(jump(overhang, 'Jump to Overhang wall layers 3–5'));
  await expectLayer(3);
  await jump(bridge, 'Jump to Bridge layer 5').press('Enter');
  await expectLayer(5);
  await expect(jump(overhang, 'Jump to Overhang wall layer 1')).toBeVisible();
  await expect(bridgeFilter).not.toBeChecked();
  await expect(overhangFilter).not.toBeChecked();
  await expect(travel).toBeChecked();
  await expect(object).toHaveValue('101');
  await expect(filament).toHaveValue('1');
  await expect(price).toHaveValue('20');
  for (const estimate of estimates) await expect(estimate).toBeVisible();
  await expect(proceed).toBeEnabled();

  // Withhold the replacement bytes so the previous open review cannot pass as the new receipt during verification.
  try {
    await Promise.all([
      page.waitForRequest(isRequest('/assets/paths-unmarked', 'GET')),
      selectReceipt('unmarked'),
    ]);
    await expect(page.getByText('Verifying the saved toolpath preview…', { exact: true })).toBeVisible();
    await expect(disclosure).toHaveCount(0);
    await expect(jumps).toHaveCount(0);
    await expect(plot).toHaveCount(0);
  } finally {
    releaseUnmarked();
  }
  await expectLayer(1);
  await openReview();
  await expect(caveat).toBeVisible();
  for (const role of [bridge, overhang]) {
    await expect(role.getByText('No matching deposition recorded.', { exact: true })).toBeVisible();
  }
  await expect(jumps).toHaveCount(0);

  for (const id of ['unknown-engine', 'unknown-profile']) {
    await selectReceipt(id);
    await expectLayer(1);
    await openReview();
    await expect(page.getByText('Feature layer review is unavailable for this saved engine and profile.', { exact: true })).toBeVisible();
    await expect(jumps).toHaveCount(0);
    await expect(proceed).toBeEnabled();
  }
  for (const [id, message] of [
    ['wrong-digest', 'The saved toolpath preview does not match this slice'],
    ['wrong-schema', 'The saved toolpath preview format could not be verified'],
  ]) {
    await selectReceipt(id);
    await expect(page.getByRole('alert')).toContainText(message);
    await expect(disclosure).toHaveCount(0);
    await expect(jumps).toHaveCount(0);
    await expect(plot).toHaveCount(0);
    await expect(proceed).toBeDisabled();
  }
  expect(captured, 'History does not submit a slice').toEqual([]);

  // Exercise the same verified viewer in Prepare with the other pinned profile.
  await page.goto(`/#/prepare/${projectId}`);
  await page.getByRole('button', { name: 'Slice plate', exact: true }).click();
  await expectLayer(1);
  await openReview();
  await expect(overhang.getByText('4 marked layers in 2 ranges.', { exact: true })).toBeVisible();
  await jump(bridge, 'Jump to Bridge layers 2–3').press('Enter');
  await expectLayer(2);
  expect(captured).toEqual([{ expectedRevision: project.currentRevision, plate: project.scene.plates[0].id,
    profileId: petg.id, engine: petg.engine, variant: petg.variant, profileHash: petg.profileHash,
    options: { acknowledgeGeometryOnly: false } }]);
  expect(writes, 'Disclosing and jumping to saved layers make no API writes').toEqual([]);
});

test('feature-layer paging keeps every separated range reachable with at most eight jump buttons per role', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const paths = toolpaths(Array.from({ length: 19 }, (_, i) => i % 2 === 0 ? [2] : []));
  const dense = previewBytes(paths);
  const job = completed('dense', dense.sha256, pla, engine, undefined, paths.layers.length);
  await routeHistoryJobs(page, studio.origin, () => [compactSlice(job)]);
  await routeJobDetails(page, studio.origin, [job]);
  await page.route(`${studio.origin}${API}/assets/paths-dense`, route => route.fulfill({ contentType: 'application/json', body: dense.body }));
  await page.goto('/#/history');
  await page.getByRole('button', { name: 'Review toolpaths', exact: true }).click();
  await page.getByText('Engine-reported feature layers', { exact: true }).click();
  const bridge = page.getByRole('region', { name: 'Bridge', exact: true });
  const jumps = bridge.getByRole('button', { name: /^Jump to Bridge / });
  const next = bridge.getByRole('button', { name: 'Next Bridge ranges', exact: true });
  const previous = bridge.getByRole('button', { name: 'Previous Bridge ranges', exact: true });
  await expect(bridge.getByText('10 marked layers in 10 ranges.', { exact: true })).toBeVisible();
  await expect(jumps).toHaveCount(8);
  await expect(previous).toBeDisabled();
  await next.click();
  await expect(jumps).toHaveCount(2);
  await expect(next).toBeDisabled();
  await bridge.getByRole('button', { name: 'Jump to Bridge layer 19', exact: true }).press('Enter');
  const slider = page.getByRole('slider', { name: 'Layer', exact: true });
  await expect(slider).toHaveValue('19');
  await previous.click();
  await expect(jumps).toHaveCount(8);
  await expect(slider).toHaveValue('19');
});
