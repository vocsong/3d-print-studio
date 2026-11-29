import { createHash } from 'node:crypto';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { libraryImport, visualEvidence } from './support/ui';
import { simulatorPrint } from './support/printer';
import type { Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };

const variant = 'bambu-win-x64-02.09.01.70';
const profile = 'bambu-p2s-04-pla-standard';
type Capabilities = { simulator: boolean; slicers: { engines: Array<{
  id: string; activeVariant: string | null; profileIds: string[]; variants: Array<{ variant: string; reason?: string }>;
}> } };
type NativeSlice = {
  id: string; previewAssetId: string; assetId: string; artifactSha256: string;
  engine: { id: string; variant: string; version: string }; profile: { id: string; material: string; nozzleMm: number; layerHeightMm: number };
  summary: { layerCount: number; segmentCount: number; estimatedSeconds: number; estimatedGrams: number };
  diagnostics: { classifier: string; exitCode: number; visibleWindow: boolean; warnings: string[] };
};
type SliceJob = { id: string; state: string; result?: NativeSlice; error?: { code: string; message: string } };

async function waitForSlice(page: Page, id: string) {
  let job: SliceJob | undefined;
  await expect.poll(async () => {
    job = await readJson<SliceJob>(page, `/jobs/${id}`);
    return job.state;
  }, { timeout: 160_000, intervals: [250, 750, 1_500, 2_000], message: 'Native slice reaches a durable terminal state' })
    .not.toMatch(/^(queued|running)$/);
  expect(job!.state, `Native worker result: ${job!.error?.code ?? ''} ${job!.error?.message ?? ''}`).toBe('completed');
  expect(job!.result).toBeDefined();
  return job!.result!;
}

test('T08/T13/T26/T27: pinned native toolpaths survive tab closure and start once in simulator', async ({ page, context, studio }, info) => {
  test.setTimeout(240_000);
  await bootstrap(page, studio);
  const capabilities = await readJson<Capabilities>(page, '/capabilities');
  expect(capabilities.simulator, 'Must run only with the local simulator enabled').toBe(true);
  const adapter = capabilities.slicers.engines.find(engine => engine.id === 'bambu');
  test.skip(adapter?.activeVariant !== variant || !adapter.profileIds.includes(profile),
    `Requires verified ${variant} and ${profile}. ${adapter?.variants.find(v => v.variant === variant)?.reason ?? 'Pinned profile is not active on this host.'}`);

  const project = await libraryImport(page, 'Native cube 20 mm');
  type PreparationProfile = components['schemas']['PreparationProfile'];
  const approved = (await readJson<PreparationProfile[]>(page, '/profiles')).find(p => p.id === profile)!;
  expect(approved.processReview).toEqual({ firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null });
  // Simulate the tab having reviewed an older hash for the same preset name. The POST and its 409 are real.
  const staleHash = (approved.profileHash[0] === 'a' ? 'b' : 'a').repeat(64);
  const endpoint = `/projects/${project}/slices` as const;
  let posts = 0;
  await page.route(`${studio.origin}${API}/profiles`, async route => {
    const response = await route.fetch();
    const profiles = await response.json() as PreparationProfile[];
    await route.fulfill({ response, json: profiles.map(p => p.id === profile && !posts
      ? { ...p, profileHash: staleHash, processReview: { ...p.processReview, wallLoops: 3 } } : p) });
  });
  await page.route(`${studio.origin}${API}${endpoint}`, async route => {
    if (route.request().method() === 'POST') posts++;
    await route.continue();
  });
  await page.getByRole('button', { name: 'Prepare plate' }).click();
  await expect(page.getByRole('heading', { name: 'Prepare plate' })).toBeVisible();
  await page.getByRole('combobox', { name: 'Effective profile', exact: true }).selectOption(profile);
  const preservation = page.getByRole('checkbox', { name: /^I reviewed the preservation report/ });
  const submit = page.getByRole('button', { name: 'Slice plate', exact: true });
  await page.getByText('Review effective settings', { exact: true }).click();
  await expect(page.getByText('3 perimeters', { exact: true })).toBeVisible();
  await preservation.check();
  const nextSlice = () => page.waitForResponse(r => isRequest(endpoint, 'POST')(r.request()));
  const refusedResponse = nextSlice();
  await submit.click();
  const refused = await refusedResponse;
  expect(refused.status()).toBe(409);
  expect(await refused.json()).toMatchObject({ code: 'SLICE_PROFILE_CHANGED' });
  expect(refused.request().postDataJSON()).toMatchObject({ profileId: profile, variant, profileHash: staleHash });
  await expect(page.getByText('2 perimeters', { exact: true })).toBeVisible();
  await expect(page.getByText('15%', { exact: true })).toBeVisible();
  await expect(page.getByText('Not specified in the verified preset', { exact: true })).toBeVisible();
  await page.getByText('Advanced preset values', { exact: true }).click();
  await expect(page.getByText('220 °C first layer · 220 °C later layers', { exact: true })).toBeVisible();
  await expect(page.getByText('200–500 mm/s', { exact: true })).toBeVisible();
  await expect(preservation).not.toBeChecked();
  await expect(page.getByRole('alert')).toContainText('SLICE_PROFILE_CHANGED');
  expect(posts).toBe(1);
  expect((await readJson<Array<{ kind: string }>>(page, '/jobs')).filter(job => job.kind === 'slice')).toEqual([]);

  await preservation.check();
  const queuedResponse = nextSlice();
  await submit.click();
  const queued = await queuedResponse;
  expect(queued.status(), await queued.text()).toBe(202);
  expect(queued.request().postDataJSON()).toMatchObject({ profileId: profile, engine: 'bambu', variant,
    profileHash: approved.profileHash, expectedRevision: 1, plate: '1', options: { acknowledgeGeometryOnly: true } });
  expect(posts).toBe(2);
  const { id } = await queued.json() as SliceJob;
  await page.close();
  const reopened = await context.newPage();
  // No Studio tab is needed for the worker to finish: polling uses the shared local session, before loading the SPA.
  const slice = await waitForSlice(reopened, id);
  expect(slice.engine).toMatchObject({ id: 'bambu', variant, version: '02.09.01.70' });
  expect(slice.profile).toMatchObject({ id: profile, material: 'PLA', nozzleMm: 0.4, layerHeightMm: 0.2 });
  expect(slice.profile).not.toHaveProperty('advancedReview');
  expect(slice.summary).toMatchObject({ layerCount: 100, usedFilaments: [1], objectCount: 1,
    boundsMm: { min: [118, 118, 0], max: [138, 138, 20] } });
  expect(slice.summary.estimatedSeconds).toBeGreaterThan(0);
  expect(slice.summary.estimatedGrams).toBeGreaterThan(0);
  expect(slice.summary.segmentCount).toBeGreaterThan(100);
  const archive = await reopened.request.get(`${API}/assets/${slice.assetId}`);
  await expect(archive).toBeOK();
  expect(createHash('sha256').update(await archive.body()).digest('hex')).toBe(slice.artifactSha256);

  await reopened.goto('/#/history');
  await expect(reopened.getByRole('heading', { name: 'History' })).toBeVisible();
  const diagnosticsRegion = reopened.getByRole('region', { name: 'Saved slicer diagnostics', exact: true });
  await expect(diagnosticsRegion).toHaveCount(0);
  const [detail, preview] = await Promise.all([
    reopened.waitForResponse(r => isRequest(`/jobs/${id}`, 'GET')(r.request())),
    reopened.waitForResponse(r => isRequest(`/assets/${slice.previewAssetId}`, 'GET')(r.request())),
    reopened.getByRole('button', { name: 'Review toolpaths' }).click(),
  ]);
  expect(preview.status()).toBe(200);
  expect(slice).toHaveProperty('provenance.previewSha256', createHash('sha256').update(await preview.body()).digest('hex'));
  const nativePaths = await preview.json() as NativePreview;
  expect(nativePaths).toMatchObject({ dialect: 'bambu-p2s-gcode-v1', depositionMoveCount: expect.any(Number) });
  const first = reopened.getByRole('img', { name: /^XY toolpaths, layer 1,/ });
  await expect(first).toBeVisible();
  const slider = reopened.getByRole('slider', { name: 'Layer', exact: true });
  await expect(slider).toHaveAttribute('max', '100');
  await test.step('§9.6: compare adjacent layers in the native saved preview', async () => {
    await slider.press('ArrowRight');
    await expect(slider).toHaveValue('2');
    const review = reopened.getByRole('region', { name: 'Layer gap check', exact: true });
    await review.getByRole('button', { name: 'Compare with previous layer', exact: true }).click();
    await expect(review.getByRole('status')).toHaveText('No gap confirmed by this check.');
    await expect(review.getByText(/does not determine physical islands or support needs/)).toBeVisible();
  });
  await test.step('§12.5: verify feature-layer readback against the native cube preview', async () => {
    await reopened.getByText('Engine-reported feature layers', { exact: true }).click();
    for (const role of ['Bridge', 'Overhang wall']) {
      const number = nativePaths.legend.indexOf(role);
      const hits = nativePaths.layers.filter(layer => layer.segments.some(row => row[6] === number && row[7] !== null));
      const region = reopened.getByRole('region', { name: role, exact: true });
      if (hits.length) {
        await expect(region.getByText(new RegExp(`^${hits.length} marked layers? in `))).toBeVisible();
        await region.getByRole('button', { name: /^Jump to / }).first().press('Enter');
        await expect(slider).toHaveValue(String(hits[0].index + 1));
      } else {
        await expect(region.getByText('No matching deposition recorded.', { exact: true })).toBeVisible();
      }
    }
  });
  await slider.press('End');
  await expect(reopened.getByRole('img', { name: /^XY toolpaths, layer 100,/ })).toBeVisible();
  await reopened.getByRole('button', { name: 'First layer' }).click();
  await expect(first).toBeVisible();
  // Check that the canvas is actually drawing paths, not just showing a blank labelled image.
  await expect.poll(() => first.evaluate((canvas: HTMLCanvasElement) => {
    const ctx = canvas.getContext('2d')!;
    const box = ctx.getImageData(Math.floor(canvas.width / 2) - 30, Math.floor(canvas.height / 2) - 30, 60, 60).data;
    for (let i = 0; i < box.length; i += 4) if (Math.max(box[i], box[i + 1], box[i + 2]) >= 140 && box[i + 3] > 200) return true;
    return false;
  }), { message: 'Visible toolpath pixels in the centre of the synthetic plate' }).toBe(true);
  await test.step('Read classified slicer diagnostics from the verified saved slice', async () => {
    expect(detail.status()).toBe(200);
    const saved = await detail.json() as SliceJob;
    expect(saved).toMatchObject({ id, kind: 'slice', state: 'completed',
      result: { id, assetId: slice.assetId, previewAssetId: slice.previewAssetId } });
    const diagnostics = saved.result!.diagnostics;
    expect(diagnostics).toEqual(slice.diagnostics);
    expect(diagnostics).toEqual({ classifier: 'bambu-win-diagnostics-v1', exitCode: 0, visibleWindow: false, warnings: expect.any(Array) });

    const warningMessages = new Map([
      ['profile_default_color', 'No input filament colours reported; profile default used.'],
      ['unused_support_default', 'The slicer reported organic as the default tree support style.'],
      ['shutdown_tool_sentinel', 'The slicer reported a tool marker in the saved shutdown routine.'],
    ]);
    const { warnings } = diagnostics;
    // The producer saves sorted, unique codes, but any subset (including empty) is valid.
    expect(warnings).toEqual([...warningMessages.keys()].sort().filter(code => warnings.includes(code)));
    await expect(diagnosticsRegion).toBeVisible();
    const items = diagnosticsRegion.getByRole('listitem');
    const empty = diagnosticsRegion.getByText('No classified warnings recorded.', { exact: true });
    if (warnings.length) {
      await expect(items).toHaveText(warnings.map(code => warningMessages.get(code)!));
      await expect(empty).toHaveCount(0);
    } else {
      await expect(items).toHaveCount(0);
      await expect(empty).toBeVisible();
    }
    await expect(diagnosticsRegion.getByText('Saved diagnostics unavailable.', { exact: true })).toHaveCount(0);
    const history = reopened.getByRole('main');
    await expect(history).not.toContainText(/\[(?:warning|error)\]|cli mode, Current BambuStudio Version|no filament colors found in projects|tree support default to organic support|Invalid T command|T65535/);
    await expect(history).not.toContainText(/bambu-win-diagnostics-v1|cli_mode|profile_default_color|unused_support_default|shutdown_tool_sentinel/);
    await info.attach('native-slice-diagnostics', { body: JSON.stringify(diagnostics), contentType: 'application/json' });
  });
  const reviewPrinter = reopened.getByRole('button', { name: 'Review printer and AMS' });
  await visualEvidence(reopened, info, 'native-slice-review', [
    { name: 'Sliced toolpath canvas', locator: first },
    { name: 'Review printer and AMS', locator: reviewPrinter, interactive: true },
  ]);
  await reviewPrinter.click();
  // The simulator journey uses this exact native artifact.
  await simulatorPrint(reopened, studio.restart, id, info);
});

// The pinned Bambu preview uses a nullable filament ID to distinguish deposition from travel.
type PreviewSegment = [number, number, number, number, number, number, number, number | null, number | null];
type PreviewLayer = { index: number; z: number; segments: PreviewSegment[] };
type NativePreview = { dialect: string; segmentCount: number; depositionMoveCount: number; legend: string[]; layers: PreviewLayer[] };

const depositedObjectIds = (layer: PreviewLayer) => new Set(layer.segments.flatMap(segment =>
  segment[7] !== null && segment[8] !== null ? [segment[8]] : []));

test.describe('§12.5 native toolpath preview', () => {
  test.skip(() => process.env.STUDIO_E2E_NATIVE_OBJECT_FILTERS !== '1', 'Set STUDIO_E2E_NATIVE_OBJECT_FILTERS=1 to run the native object filter regression.');

  test('keeps artifact-wide object filters when the selected object has no paths on the layer', async ({ page, studio }) => {
    test.setTimeout(240_000);
    await bootstrap(page, studio);
    const capabilities = await readJson<Capabilities>(page, '/capabilities');
    const adapter = capabilities.slicers.engines.find(engine => engine.id === 'bambu');
    test.skip(adapter?.activeVariant !== variant || !adapter.profileIds.includes(profile),
      `Requires verified ${variant} and ${profile}. ${adapter?.variants.find(v => v.variant === variant)?.reason ?? 'Pinned profile is not active on this host.'}`);

    type Project = components['schemas']['Project'];
    type EditCommand = components['schemas']['EditCommand'];
    type Job = components['schemas']['Job'];
    const projectId = await libraryImport(page, 'Native object filters');
    const path = `/projects/${projectId}` as const;
    const headers = { Origin: studio.origin };
    async function editPlacement(project: Project, selected: Project['scene']['objects'][number],
      operation: 'duplicate' | 'scale', parameters: EditCommand['parameters']) {
      const expectedRevision = project.currentRevision;
      const data: EditCommand = { commandId: crypto.randomUUID(), projectId, expectedRevision, source: 'user', operation,
        selections: [{ kind: 'object', objectId: selected.objectId, geometryRevision: selected.geometryRevision, elementIds: [] }], parameters };
      const queued = await page.request.post(`${API}${path}/operations/preview`, { headers, data });
      expect(queued.status(), await queued.text()).toBe(202);
      let job = await queued.json() as Job;
      await expect.poll(async () => {
        job = await readJson<Job>(page, `/jobs/${job.id}`);
        return job.state;
      }, { timeout: 35_000, message: `${operation} preview reaches a terminal state` }).not.toMatch(/^(queued|running)$/);
      expect(job.state, `${operation} worker result: ${job.error?.code ?? ''} ${job.error?.message ?? ''}`).toBe('completed');
      expect(job.result).toMatchObject({ baseRevision: expectedRevision, stale: false, previewId: expect.any(String) });
      const applied = await page.request.post(`${API}${path}/operations/apply`, {
        headers, data: { previewId: job.result!.previewId, expectedRevision },
      });
      await expect(applied).toBeOK();
      const saved = await applied.json() as Project;
      expect(saved.currentRevision).toBe(expectedRevision + 1);
      return saved;
    }

    const imported = await readJson<Project>(page, path);
    const [original] = imported.scene.objects;
    const [plate] = imported.scene.plates;
    const duplicated = await editPlacement(imported, original, 'duplicate', { offset: [30, 0, 0] });
    const clone = duplicated.scene.objects.find(object => object.objectId !== original.objectId)!;
    expect(clone).toBeDefined();
    const placed = await editPlacement(duplicated, clone, 'scale', { factors: [1, 1, 0.5], pivot: [0, 0, 0] });
    expect(placed.scene.plates).toMatchObject([{ id: plate.id, objectIds: [original.objectId, clone.objectId] }]);
    expect(placed.scene.objects.find(object => object.objectId === original.objectId)).toMatchObject({ bounds: [[118, 118, 0], [138, 138, 20]] });
    expect(placed.scene.objects.find(object => object.objectId === clone.objectId)).toMatchObject({ bounds: [[148, 118, 0], [168, 138, 10]] });

    const approved = (await readJson<components['schemas']['PreparationProfile'][]>(page, '/profiles')).find(item => item.id === profile)!;
    expect(approved).toMatchObject({ engine: 'bambu', variant });
    const data: components['schemas']['SliceRequest'] = { profileId: profile, engine: 'bambu', variant,
      profileHash: approved.profileHash, expectedRevision: placed.currentRevision, plate: plate.id, options: { acknowledgeGeometryOnly: true } };
    const queued = await page.request.post(`${API}${path}/slices`, { headers, data });
    expect(queued.status(), await queued.text()).toBe(202);
    const slice = await waitForSlice(page, (await queued.json() as SliceJob).id);
    expect(slice).toMatchObject({ projectId, revision: placed.currentRevision, projectPlate: plate.id, scope: 'local-slice-review',
      engine: { id: 'bambu', variant, version: '02.09.01.70', runner: 'windows-appcontainer-v1' },
      profile: { id: profile, profileHash: approved.profileHash }, summary: { objectCount: 2 } });
    const archive = await page.request.get(`${API}/assets/${slice.assetId}`);
    await expect(archive).toBeOK();
    expect(createHash('sha256').update(await archive.body()).digest('hex')).toBe(slice.artifactSha256);

    await page.goto('/#/history');
    const asset = page.waitForResponse(r => isRequest(`/assets/${slice.previewAssetId}`, 'GET')(r.request()));
    await page.getByRole('button', { name: 'Review toolpaths', exact: true }).click();
    const preview = await asset;
    expect(preview.status()).toBe(200);
    expect(slice).toHaveProperty('provenance.previewSha256', createHash('sha256').update(await preview.body()).digest('hex'));
    const paths = await preview.json() as NativePreview;
    expect(paths.dialect).toBe('bambu-p2s-gcode-v1');
    expect(paths.segmentCount).toBe(slice.summary.segmentCount);
    expect(paths.depositionMoveCount).toBeGreaterThan(0);
    expect(paths.layers).toHaveLength(slice.summary.layerCount);
    const first = paths.layers[0], last = paths.layers.at(-1)!;
    expect(first.z).toBeLessThan(10);
    expect(last.z).toBeGreaterThan(10);
    const firstIds = depositedObjectIds(first), lastIds = depositedObjectIds(last);
    expect(firstIds.size).toBe(2);
    expect(lastIds.size).toBe(1);
    const shortIds = [...firstIds].filter(id => !lastIds.has(id));
    expect(shortIds, 'Exactly one engine-local ID deposits on the first but not the final layer').toHaveLength(1);
    const [id] = shortIds;

    const object = page.getByRole('combobox', { name: 'Object', exact: true });
    const slider = page.getByRole('slider', { name: 'Layer', exact: true });
    const empty = page.getByText('No paths match these filters on this layer.', { exact: true });
    const plot = page.getByRole('img', { name: /^XY toolpaths, layer / });
    const pathPixels = async () => {
      if (!await plot.isVisible()) return 0;
      return plot.evaluate((canvas: HTMLCanvasElement) => {
        if (!canvas.width || !canvas.height) return 0;
        const pixels = canvas.getContext('2d')!.getImageData(0, 0, canvas.width, canvas.height).data;
        let count = 0;
        // As above, deposition is brighter than the plate background, its grid and travel.
        for (let i = 0; i < pixels.length; i += 4) {
          if (pixels[i + 3] > 200 && Math.max(pixels[i], pixels[i + 1], pixels[i + 2]) >= 140) count++;
        }
        return count;
      });
    };
    await expect(slider).toHaveValue('1');
    await expect(slider).toHaveAttribute('max', String(last.index + 1));
    await expect(object).toHaveValue('');
    await expect.poll(pathPixels, { message: 'All shows deposited paths on the first layer' }).toBeGreaterThan(0);
    const allFirstPixels = await pathPixels();
    const onlyShortOnFirst = async () => {
      const count = await pathPixels();
      return count > 0 && count < allFirstPixels;
    };
    await object.selectOption(String(id));
    await expect(object).toHaveValue(String(id));
    await expect.poll(onlyShortOnFirst, { message: 'Object filter draws a nonempty subset on the first layer' }).toBe(true);

    await slider.press('End');
    await expect(slider).toHaveValue(String(last.index + 1));
    await expect(object, 'Final layer keeps the short object selected, not All').toHaveValue(String(id));
    await expect(empty).toBeVisible();
    await expect.poll(pathPixels, { message: 'No deposited paths are drawn for the short object on the final layer' }).toBe(0);

    await object.selectOption('');
    await expect(object).toHaveValue('');
    await expect(empty).toBeHidden();
    await expect.poll(pathPixels, { message: 'All restores the taller object’s paths on the final layer' }).toBeGreaterThan(0);

    // The absent ID is still selectable on the final layer; it becomes visible again on the first.
    await object.selectOption(String(id));
    await expect(object).toHaveValue(String(id));
    await slider.press('Home');
    await expect(slider).toHaveValue('1');
    await expect(object).toHaveValue(String(id));
    await expect(empty).toBeHidden();
    await expect.poll(onlyShortOnFirst, { message: 'Returning to the first layer restores only the selected object’s paths' }).toBe(true);
  });
});

test.describe('Native wall calibration', () => {
  test.use({ wallCalibration: true });
  test.skip(() => process.env.STUDIO_E2E_NATIVE_WALL_CALIBRATION !== '1',
    'Set STUDIO_E2E_NATIVE_WALL_CALIBRATION=1 to run the fixture-only native wall calibration regression.');

  test('rejects stale wall calibration and slices the reissued profile only after explicit review', async ({ page, context, studio }) => {
    test.setTimeout(240_000);
    const blocked: string[] = [];
    const printerOrProvider = new RegExp(`^${API}/(?:printers|print-intents|attempts|job-actions|maintenance|ai|generations|sources|discovery|bookmarks|projects/[^/]+/ai)(?:/|$)`);
    await context.route(url => url.origin === studio.origin && printerOrProvider.test(url.pathname), async route => {
      const request = route.request();
      blocked.push(`${request.method()} ${new URL(request.url()).pathname}`);
      await route.abort('blockedbyclient');
    });
    await bootstrap(page, studio);

    type PreparationProfile = components['schemas']['PreparationProfile'];
    type SliceRequest = components['schemas']['SliceRequest'];
    const calibrationId = 'fixture-only-pla-wall-calibration';
    const label = 'Fixture PLA wall calibration';
    const calibrationReceipt = 'fixture/calibration-receipt';
    const calibration = async () => {
      const row = (await readJson<PreparationProfile[]>(page, '/profiles')).find(item => item.id === calibrationId);
      expect(row, `Requires the guarded wall calibration fixture and pinned ${variant} installation`).toMatchObject({
        id: calibrationId, label, engine: 'bambu', variant, material: 'PLA', nozzleMm: 0.4, layerHeightMm: 0.2,
        processReview: { wallLoops: 3 },
      });
      expect(row!.profileHash).toMatch(/^[a-f0-9]{64}$/);
      expect(row!.sourceHashes[calibrationReceipt]).toMatch(/^[a-f0-9]{64}$/);
      return row!;
    };
    const initial = await calibration();
    const projectId = await libraryImport(page, 'Native wall calibration cube');
    await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Prepare plate', exact: true })).toBeVisible();
    const selector = page.getByRole('combobox', { name: 'Effective profile', exact: true });
    await selector.selectOption({ value: calibrationId, label });
    await expect(selector).toHaveValue(calibrationId);
    const settings = page.getByText('Review effective settings', { exact: true });
    await settings.click();
    const review = settings.locator('..');
    await expect(review.getByText('3 perimeters', { exact: true })).toBeVisible();
    await expect(review.locator('input, select, textarea, [contenteditable]')).toHaveCount(0);
    const preservation = page.getByRole('checkbox', { name: /^I reviewed the preservation report/ });
    const submit = page.getByRole('button', { name: 'Slice plate', exact: true });
    await preservation.check();

    const endpoint = `/projects/${projectId}/slices` as const;
    const isSlice = isRequest(endpoint, 'POST');
    const requestFor = (profileHash: string): SliceRequest => ({
      profileId: calibrationId, engine: 'bambu', variant, profileHash, expectedRevision: 1, plate: '1',
      options: { acknowledgeGeometryOnly: true },
    });
    let release!: (forward: boolean) => void;
    const held = new Promise<boolean>(resolve => { release = resolve; });
    let explicitRetry = false;
    const posts: SliceRequest[] = [];
    await page.route(`${studio.origin}${API}${endpoint}`, async route => {
      if (!isSlice(route.request())) return route.fallback();
      const attempt = posts.push(route.request().postDataJSON());
      if (attempt === 1 ? await held : attempt === 2 && explicitRetry) return route.fallback();
      return route.abort('blockedbyclient');
    });
    const nextSlice = () => page.waitForResponse(response => isSlice(response.request()));
    const [refused, reissued] = await Promise.all([
      nextSlice(),
      (async () => {
        let forward = false;
        try {
          const [request] = await Promise.all([page.waitForRequest(isSlice), submit.click()]);
          expect(request.postDataJSON(), 'Browser submitted the initially reviewed profile').toEqual(requestFor(initial.profileHash));
          // Change the backend while the actual browser POST is held, without rewriting the POST or any GET.
          await studio.setWallCalibration('reissued');
          const current = await calibration();
          expect(current.effectiveHashes).toEqual(initial.effectiveHashes);
          const receipt = current.sourceHashes[calibrationReceipt];
          expect(receipt).not.toBe(initial.sourceHashes[calibrationReceipt]);
          expect(current.sourceHashes).toEqual({ ...initial.sourceHashes, [calibrationReceipt]: receipt });
          expect(current.profileHash).not.toBe(initial.profileHash);
          forward = true;
          return current;
        } finally {
          release(forward);
        }
      })(),
    ]);
    expect(refused.status()).toBe(409);
    expect(await refused.json()).toMatchObject({ code: 'SLICE_PROFILE_CHANGED' });
    await expect(page.getByRole('alert')).toContainText('SLICE_PROFILE_CHANGED');
    await expect(preservation).not.toBeChecked();
    await expect(review.getByText('3 perimeters', { exact: true })).toBeVisible();
    const sliceJobs = async () => (await readJson<components['schemas']['Job'][]>(page, '/jobs')).filter(job => job.kind === 'slice');
    expect(await sliceJobs()).toEqual([]);
    expect(posts).toEqual([requestFor(initial.profileHash)]);

    await preservation.check();
    explicitRetry = true;
    const [queued] = await Promise.all([nextSlice(), submit.click()]);
    expect(queued.status(), await queued.text()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual(requestFor(reissued.profileHash));
    const { id } = await queued.json() as SliceJob;
    const slice = await waitForSlice(page, id);
    const engine = { id: 'bambu', variant, version: '02.09.01.70', runner: 'windows-appcontainer-v1' };
    const binding = { id: calibrationId, label, engine: 'bambu', variant, profileHash: reissued.profileHash };
    expect(slice).toMatchObject({ id, projectId, revision: 1, projectPlate: '1', scope: 'local-slice-review',
      engine, profile: binding, diagnostics: { exitCode: 0, visibleWindow: false },
      provenance: { schemaVersion: 1, engine, profile: binding, artifactSha256: slice.artifactSha256 },
      summary: { layerCount: 100, objectCount: 1, usedFilaments: [1], boundsMm: { min: [118, 118, 0], max: [138, 138, 20] } },
    });
    for (const field of ['profile', 'provenance.profile']) {
      expect(slice).toHaveProperty(`${field}.sourceHashes`, reissued.sourceHashes);
      expect(slice).toHaveProperty(`${field}.effectiveHashes`, reissued.effectiveHashes);
    }
    const archive = await page.request.get(`${API}/assets/${slice.assetId}`);
    await expect(archive).toBeOK();
    expect(createHash('sha256').update(await archive.body()).digest('hex')).toBe(slice.artifactSha256);

    await page.goto('/#/history');
    await expect(page.getByRole('heading', { name: 'History', exact: true })).toBeVisible();
    const [preview] = await Promise.all([
      page.waitForResponse(response => isRequest(`/assets/${slice.previewAssetId}`, 'GET')(response.request())),
      page.getByRole('button', { name: 'Review toolpaths', exact: true }).click(),
    ]);
    expect(preview.status()).toBe(200);
    expect(slice).toHaveProperty('provenance.previewSha256', createHash('sha256').update(await preview.body()).digest('hex'));
    const paths = await preview.json() as NativePreview;
    expect(paths.dialect).toBe('bambu-p2s-gcode-v1');
    expect(paths.segmentCount).toBe(slice.summary.segmentCount);
    expect(paths.depositionMoveCount).toBeGreaterThan(0);
    expect(paths.layers).toHaveLength(100);
    await expect(page.getByRole('img', { name: /^XY toolpaths, layer 1,/ })).toBeVisible();
    await expect(page.getByRole('slider', { name: 'Layer', exact: true })).toHaveAttribute('max', '100');

    // Sample the two centre cuts in an interior layer. Half-open crossings avoid counting split segments twice.
    const middle = paths.layers[49];
    expect(middle.z).toBeCloseTo(10, 2);
    const centre = 128;
    const objectIds = new Set<number | null>();
    for (const [axis, axisEnd, other, otherEnd] of [[0, 3, 1, 4], [1, 4, 0, 3]] as const) {
      const sides: Array<Array<{ role: string; offset: number }>> = [[], []];
      for (const row of middle.segments) {
        const role = paths.legend[row[6]];
        if (row[7] !== 1 || (role !== 'Outer wall' && role !== 'Inner wall')) continue;
        const start = row[other], end = row[otherEnd];
        if (!(Math.min(start, end) <= centre && centre < Math.max(start, end))) continue;
        const offset = Math.abs(row[axis] - centre);
        expect(row[axisEnd]).toBe(row[axis]);
        expect(offset).toBeGreaterThan(0);
        expect(offset).toBeLessThan(10);
        objectIds.add(row[8]);
        sides[Number(row[axis] > centre)].push({ role, offset });
      }
      for (const tracks of sides) {
        tracks.sort((a, b) => b.offset - a.offset);
        expect(tracks.map(track => track.role), 'Three deposited wall tracks on each side of both centre cuts')
          .toEqual(['Outer wall', 'Inner wall', 'Inner wall']);
        expect(tracks[0].offset - tracks[1].offset).toBeGreaterThan(0.01);
        expect(tracks[1].offset - tracks[2].offset).toBeGreaterThan(0.01);
      }
    }
    expect([...objectIds]).toEqual([expect.any(Number)]);
    expect((await sliceJobs()).map(job => job.id)).toEqual([id]);
    expect(posts).toEqual([requestFor(initial.profileHash), requestFor(reissued.profileHash)]);
    expect(blocked, 'No printer, print-intent, or provider requests').toEqual([]);
  });
});
