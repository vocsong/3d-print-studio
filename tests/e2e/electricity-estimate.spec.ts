import type { Locator } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { compactSlice, routeHistoryJobs, routeJobDetails } from './support/history';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { previewBytes, previewFixture } from './support/toolpath';
import { libraryImport } from './support/ui';

type Schemas = components['schemas'];
const profile: Schemas['PreparationProfile'] = {
  id: 'fixture-pla', label: 'Fixture PLA', engine: 'fixture', variant: 'fixture-v1', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};

const saved = previewBytes();
const previewAssetId = 'electricity-fixture-toolpaths';

test('verified Prepare and History toolpaths offer a read-only whole-plate electricity estimate', async ({ page, studio, isMobile }, info) => {
  await bootstrap(page, studio);
  const projectId = await libraryImport(page, 'Electricity estimate fixture');
  const projectPath = `/projects/${projectId}` as const;
  const project = await readJson<Schemas['Project']>(page, projectPath);
  const revision = project.currentRevision;
  const projectPlate = project.scene.plates[0].id;
  const slicePath = `${projectPath}/slices` as const;
  const previewUrl = `${studio.origin}${API}/assets/${previewAssetId}`;

  // Identical verified v1 toolpaths in both receipts; only the timed receipt records a duration.
  function completed(id: string, estimatedSeconds?: number): Schemas['Job'] {
    return { id, kind: 'slice', state: 'completed', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:02Z',
      attempts: 1, cancelRequested: false, error: null,
      result: { id, projectId, projectPlate, revision, plate: 1, assetId: `archive-${id}`, previewAssetId,
        artifactSha256: 'b'.repeat(64), filename: 'fixture.gcode.3mf', profile,
        engine: { id: profile.engine, version: '1.0', variant: profile.variant }, provenance: { previewSha256: saved.sha256 },
        filaments: [{ projectFilamentId: 'slot-1', material: profile.material, used: true, index: 0 }],
        summary: { layerCount: previewFixture.layers.length, envelopeMm: [256, 256, 256], estimatedGrams: 2,
          ...(estimatedSeconds === undefined ? {} : { estimatedSeconds }) } },
    };
  }
  const timed = completed('electricity-timed', 3600);
  const missing = completed('electricity-unknown');
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [profile] }));
  await routeHistoryJobs(page, studio.origin, () => [timed, missing].map(compactSlice));
  await routeJobDetails(page, studio.origin, [timed, missing]);
  let releasePreview!: () => void;
  const holdPreview = new Promise<void>(resolve => { releasePreview = resolve; });
  await page.route(previewUrl, async route => {
    await holdPreview;
    await route.fulfill({ contentType: 'application/json', body: saved.body });
  });
  const slices: Schemas['SliceRequest'][] = [];
  const writes: string[] = [];
  // The one deliberate slice request supplies a fixture, never reaching the backend. Block any other writes.
  await page.route(url => url.origin === studio.origin, route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (!slices.length && isRequest(slicePath, 'POST')(request)) {
      slices.push(request.postDataJSON());
      return route.fulfill({ status: 202, json: timed });
    }
    writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    return route.abort('blockedbyclient');
  });

  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  const summary = page.locator('details > summary').filter({ hasText: /^Estimate electricity cost$/ });
  const details = summary.locator('..');
  const watts = details.getByLabel('Average power (W)', { exact: true });
  const rate = details.getByLabel('Electricity rate (SGD/kWh)', { exact: true });
  const status = details.getByRole('status');
  const layer = (index: number) => page.getByRole('img', { name: new RegExp(`^XY toolpaths, layer ${index},`) });
  const savedTime = page.getByText('1 h', { exact: true });
  const readInputsStorage = () => page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }));
  const expectNoEstimate = async () => {
    await expect(status).toContainText(/positive average power.*nonnegative rate/);
    await expect(details.getByText(/^Modeled (energy|electricity cost):/)).toHaveCount(0);
  };
  const expectEstimate = async (cost = '0.03') => {
    await expect(status.getByText('Modeled energy: 0.1 kWh', { exact: true })).toBeVisible();
    await expect(status.getByText(`Modeled electricity cost: SGD ${cost}`, { exact: true })).toBeVisible();
    await expect(details.getByText('Not measured consumption or a bill.')).toBeVisible();
  };
  const openBlank = async () => {
    await expect(layer(1)).toBeVisible();
    await expect(savedTime).toBeVisible();
    await expect(summary, 'Electricity disclosure in the verified slice preview').toBeVisible();
    await expect(watts).toBeHidden();
    await activate(summary);
    await expect(watts).toHaveValue('');
    await expect(rate).toHaveValue('');
    await expectNoEstimate();
  };
  const fillEstimate = async () => {
    await watts.fill('100');
    await expectNoEstimate(); // No assumed rate.
    await rate.fill('0.30');
    await expectEstimate();
  };
  const storageBefore = await readInputsStorage();

  await test.step('Prepare: wait for verification, then model 0.1 kWh and SGD 0.03 from blank inputs', async () => {
    await page.goto(`/#/prepare/${projectId}`);
    try {
      await activate(page.getByRole('button', { name: 'Slice plate', exact: true }));
      await expect(page.getByText('Verifying the saved toolpath preview…', { exact: true })).toBeVisible();
      await expect(summary).toHaveCount(0);
    } finally {
      releasePreview();
    }
    await openBlank();
    await fillEstimate();
    await info.attach('prepare-electricity-status', { body: await status.innerText(), contentType: 'text/plain' });
  });

  await test.step('Prepare: time and modeled cost survive layer/filter changes; invalid inputs clear the result', async () => {
    await page.getByRole('combobox', { name: 'Object', exact: true }).selectOption('101');
    await expect(page.getByText('Showing 1 of 3 segments on this layer.', { exact: true })).toBeVisible();
    await activate(page.getByRole('button', { name: 'Last layer', exact: true }));
    await expect(layer(2)).toBeVisible();
    await expect(page.getByText('No paths match these filters on this layer.', { exact: true })).toBeVisible();
    await expect(savedTime).toBeVisible();
    await expectEstimate();

    for (const [input, valid, invalid] of [[watts, '100', ['', '0', '-1']], [rate, '0.30', ['', '-0.01']]] as const) {
      for (const value of invalid) {
        await input.fill(value);
        await expectNoEstimate();
        await input.fill(valid);
        await expectEstimate();
      }
    }
    await rate.fill('0');
    await expectEstimate('0.00');
    expect(await readInputsStorage()).toEqual(storageBefore);
  });

  const reviews = page.getByRole('button', { name: 'Review toolpaths', exact: true });
  await test.step('History: the same verified viewer uses only the current receipt and resets on receipt switch', async () => {
    await page.goto('/#/history');
    await expect(reviews).toHaveCount(2);
    await activate(reviews.nth(0));
    await openBlank();
    await fillEstimate();
    await info.attach('history-electricity-status', { body: await status.innerText(), contentType: 'text/plain' });
    expect(await readInputsStorage()).toEqual(storageBefore);

    await activate(reviews.nth(1));
    await expect(layer(1)).toBeVisible();
    await activate(summary);
    await expect(status).toHaveText('Unavailable: the saved slice has no usable time estimate.');
    await expect(watts).toHaveCount(0);
    await expect(rate).toHaveCount(0);
    await activate(reviews.nth(0));
    await openBlank();
  });

  await test.step('History: the unchanged digest gate also withholds the meter', async () => {
    // Still the same valid JSON when parsed, but different bytes under the timed receipt's saved digest.
    await page.route(previewUrl, route => route.fulfill({ contentType: 'application/json', body: `${saved.body}\n` }), { times: 1 });
    await page.reload();
    await activate(reviews.nth(0));
    await expect(page.getByRole('alert')).toContainText('The saved toolpath preview does not match this slice');
    await expect(summary).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Review printer and AMS' })).toBeDisabled();
  });

  expect(slices).toEqual([{ expectedRevision: revision, plate: projectPlate, profileId: profile.id, engine: profile.engine,
    variant: profile.variant, profileHash: profile.profileHash, options: { acknowledgeGeometryOnly: false } }]);
  expect(writes, 'Electricity review makes no write requests after setup').toEqual([]);
});
