import type { Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { compactSlice, historyJobsPath, routeHistoryJobs, routeJobDetails } from './support/history';
import { API, bootstrap, expect, isRequest, test } from './support/studio';
import { previewBytes, previewFixture } from './support/toolpath';

type Job = components['schemas']['Job'];
const saved = previewBytes();
const compareLabel = 'Compare with previous layer';
const gapCheckName = 'Layer gap check';

function completed(id: string, previewSha256: string) {
  return { id, kind: 'slice', state: 'completed', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:01:00Z',
    attempts: 1, cancelRequested: false, error: null,
    result: { id, projectId: 'fixture-project', revision: 1, projectPlate: id, plate: 1,
      assetId: `archive-${id}`, previewAssetId: `paths-${id}`, artifactSha256: 'b'.repeat(64), filename: 'fixture.gcode.3mf',
      profile: { id: 'fixture-preset', label: 'Fixture CLI preset', profileHash: 'a'.repeat(64), engine: 'bambu', variant: 'fixture' },
      engine: { id: 'bambu', version: 'fixture', variant: 'fixture' }, provenance: { previewSha256 },
      filaments: [{ projectFilamentId: 'slot-1', material: 'PLA', used: true, index: 0 },
        { projectFilamentId: 'slot-2', material: 'PETG', used: true, index: 1 }],
      summary: { layerCount: previewFixture.layers.length, envelopeMm: [256, 256, 256], estimatedSeconds: 3599, estimatedGrams: 2,
        filaments: [{ filamentId: 1, material: 'PLA' }, { filamentId: 2, material: 'PETG' }] } },
  } satisfies Job;
}

async function blockWrites(page: Page, origin: string) {
  const writes: string[] = [];
  // The fixtures have no real slice or print to submit.
  await page.route(`${origin}${API}/**`, route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    return route.abort('blockedbyclient');
  });
  return writes;
}

test('compact History lazily verifies the selected slice detail and preview', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const writes = await blockWrites(page, studio.origin);
  const changed = saved.body.replace('[118,118,0.2,138,118,', '[118,118,0.2,132,118,');
  expect(changed).not.toBe(saved.body);
  expect(changed.length).toBe(saved.body.length);
  const unsupported = previewBytes({ ...previewFixture, schemaVersion: 99 });
  const valid = completed('valid', saved.sha256);
  const altered = completed('changed', saved.sha256);
  const unknown = completed('unknown-format', unsupported.sha256);
  const interrupted = completed('interrupted', saved.sha256);
  const invalid: Array<[string, Partial<Job>]> = [
    ['wrong-job', { id: valid.id }],
    ['wrong-receipt', { result: { id: valid.result.id } }],
    ['wrong-kind', { kind: 'edit' }],
    ['unfinished', { state: 'running' }],
    ['wrong-preview', { result: { previewAssetId: valid.result.previewAssetId } }],
    ['wrong-archive', { result: { assetId: valid.result.assetId } }],
    ['missing-fields', { result: { summary: null } }],
  ];
  const detailUrl = (id: string) => `${studio.origin}${API}/jobs/${id}`;
  const rejected = invalid.map(([id, changes]) => {
    const job = completed(id, saved.sha256);
    return { job, detail: { ...job, ...changes, result: { ...job.result, ...changes.result } } };
  });
  const history = [altered, valid, unknown, interrupted, ...rejected.map(({ job }) => job)];
  const detailReads: string[] = [];
  const assetReads: string[] = [];
  page.on('request', request => {
    const { origin, pathname } = new URL(request.url());
    if (origin !== studio.origin || request.method() !== 'GET') return;
    if (pathname.startsWith(`${API}/jobs/`)) detailReads.push(request.url());
    if (pathname.startsWith(`${API}/assets/`)) assetReads.push(pathname);
  });
  await routeHistoryJobs(page, studio.origin, () => history.map(compactSlice));
  await routeJobDetails(page, studio.origin, [valid, altered, unknown]);
  for (const { job, detail } of rejected) {
    await page.route(detailUrl(job.id), route => route.request().method() === 'GET'
      ? route.fulfill({ json: detail }) : route.fallback());
  }
  let cutConnection!: () => void;
  const holdDetail = new Promise<void>(resolve => { cutConnection = resolve; });
  await page.route(detailUrl(interrupted.id), async route => {
    await holdDetail;
    await route.abort('connectionreset');
  });
  await page.route(`${studio.origin}${API}/assets/paths-valid`, route => route.fulfill({ contentType: 'application/json', body: saved.body }));
  await page.route(`${studio.origin}${API}/assets/paths-changed`, route => route.fulfill({ contentType: 'application/json', body: changed }));
  await page.route(`${studio.origin}${API}/assets/paths-unknown-format`, route => route.fulfill({ contentType: 'application/json', body: unsupported.body }));
  const [list] = await Promise.all([page.waitForRequest(isRequest('/jobs', 'GET')), page.goto('/#/history')]);
  expect(list.url(), 'History requests the compact list rather than the default jobs view').toBe(studio.origin + API + historyJobsPath);

  const reviews = page.getByRole('button', { name: 'Review toolpaths', exact: true });
  const select = (id: string) => reviews.nth(history.findIndex(job => job.id === id)).click();
  const proceed = page.getByRole('button', { name: 'Review printer and AMS' });
  const canvas = page.getByRole('img', { name: /^XY toolpaths/ });
  const compare = page.getByRole('button', { name: compareLabel, exact: true });
  const region = page.getByRole('region', { name: gapCheckName, exact: true });
  const alert = page.getByRole('alert');
  const expectNoViewer = async () => {
    await expect(canvas).toHaveCount(0);
    await expect(proceed).toHaveCount(0);
  };
  await expect(reviews).toHaveCount(history.length);
  await expect(reviews.nth(1)).toBeVisible();
  await expectNoViewer();
  expect(detailReads, 'No job detail is prefetched').toEqual([]);
  expect(assetReads, 'No assets are prefetched').toEqual([]);

  await select(valid.id); // A different row is listed first.
  await expect(canvas).toBeVisible();
  await expect(compare).toBeVisible();
  await expect(proceed).toBeEnabled();
  expect(detailReads).toEqual([detailUrl(valid.id)]);

  try {
    await Promise.all([page.waitForRequest(detailUrl(interrupted.id)), select(interrupted.id)]);
    await expect(page.getByText('Opening the saved slice…', { exact: true })).toBeVisible();
    await expectNoViewer();
  } finally {
    cutConnection();
  }
  await expect(alert).toBeVisible();
  await expectNoViewer();
  for (const { job } of rejected) {
    await test.step(`Refuse ${job.id} before fetching its toolpaths`, async () => {
      const [response] = await Promise.all([page.waitForResponse(detailUrl(job.id)), select(job.id)]);
      expect(response.ok()).toBe(true);
      await expect(alert).toHaveText('Saved slice details did not match this history entry.');
      await expectNoViewer();
    });
  }

  for (const [id, message] of [
    [altered.id, 'The saved toolpath preview does not match this slice'],
    [unknown.id, 'The saved toolpath preview format could not be verified'],
  ]) {
    await select(id);
    await expect(alert).toContainText(message);
    await expect(canvas).toHaveCount(0);
    await expect(compare).toHaveCount(0);
    await expect(region).toHaveCount(0);
    await expect(proceed).toBeDisabled();
  }
  expect(detailReads, 'Only exact selected job details, with no substitute or retry').toEqual(
    [valid, interrupted, ...rejected.map(({ job }) => job), altered, unknown].map(job => detailUrl(job.id)));
  expect(assetReads, 'Only matched, completed slice details may load assets').toEqual(
    [valid, altered, unknown].map(job => `${API}/assets/${job.result.previewAssetId}`));
  expect(writes, 'Review makes no API writes').toEqual([]);
});

test('artifact-wide object and filament filters exclude travel attribution and explain empty layers', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const writes = await blockWrites(page, studio.origin);
  const job = completed('valid', saved.sha256);
  await routeHistoryJobs(page, studio.origin, () => [compactSlice(job)]);
  await routeJobDetails(page, studio.origin, [job]);
  await page.route(`${studio.origin}${API}/assets/paths-valid`, route => route.fulfill({ contentType: 'application/json', body: saved.body }));
  await page.goto('/#/history');
  await page.getByRole('button', { name: 'Review toolpaths', exact: true }).click();
  const object = page.getByRole('combobox', { name: 'Object', exact: true });
  const filament = page.getByRole('combobox', { name: 'Filament', exact: true });
  const travel = page.getByRole('checkbox', { name: 'Travel', exact: true });
  const slider = page.getByRole('slider', { name: 'Layer', exact: true });
  const empty = page.getByText('No paths match these filters on this layer.', { exact: true });
  await expect(object.getByRole('option')).toHaveCount(3);
  await expect(object.getByRole('option', { name: /901/ })).toHaveCount(0);
  await expect(filament.getByRole('option', { name: 'Filament 1 · PLA', exact: true })).toHaveCount(1);
  await expect(page.getByText('Showing 2 of 3 segments on this layer.', { exact: true })).toBeVisible();
  await expect(page.getByText('1 h', { exact: true })).toBeVisible();
  const price = page.getByRole('spinbutton', { name: 'Filament cost (SGD/kg)', exact: true });
  await price.fill('-1');
  await expect(page.getByText(/Estimated material cost:/)).toHaveCount(0);
  await price.fill('20');
  await expect(page.getByText(/Estimated material cost: .*0\.04$/)).toBeVisible();
  await travel.check();
  await expect(page.getByText('Showing 3 of 3 segments on this layer.', { exact: true })).toBeVisible();
  await object.selectOption('101');
  await filament.selectOption('1');
  await expect(page.getByText('Showing 1 of 3 segments on this layer.', { exact: true })).toBeVisible();
  await expect(page.getByText('Travel is hidden while filtering by object or filament.', { exact: true })).toBeVisible();
  await slider.press('End');
  await expect(object).toHaveValue('101');
  await expect(filament).toHaveValue('1');
  await expect(empty).toBeVisible();
  await expect(page.getByText(/Estimated material cost: .*0\.04$/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Review printer and AMS' })).toBeEnabled();
  await page.getByRole('button', { name: 'First layer', exact: true }).click();
  await expect(page.getByText('Showing 1 of 3 segments on this layer.', { exact: true })).toBeVisible();
  await expect(object).toHaveValue('101');
  await filament.selectOption('');
  await object.selectOption('');
  await expect(page.getByText('Showing 3 of 3 segments on this layer.', { exact: true })).toBeVisible();
  expect(writes).toEqual([]);
});

function gapPreview(withGap: boolean) {
  // The bridge crosses synthetic support midspan. Only prior travel overlaps the distant deposit.
  return previewBytes({
    ...previewFixture,
    legend: ['Travel', 'Outer wall', 'Support', 'Bridge'], segmentCount: 7, depositionMoveCount: 5,
    layers: [
      { index: 0, z: 0.2, height: 0.2, segments: [
        [10, 10, 0.2, 20, 10, 0.2, 1, 1, 101],
        [30, 10, 0.2, 30, 14, 0.2, 2, 1, null],
        [40, 40, 0.2, 45, 40, 0.2, 0, null, 901],
      ] },
      { index: 1, z: 0.4, height: 0.2, segments: [
        [11, 10, 0.4, 19, 10, 0.4, 1, 2, 102],
        [18, 12, 0.4, 32, 12, 0.4, 3, 2, 102],
        withGap ? [40, 40, 0.4, 45, 40, 0.4, 1, 1, null] : [12, 10, 0.4, 17, 10, 0.4, 1, 1, null],
        [70, 70, 0.4, 75, 70, 0.4, 0, null, 102],
      ] },
    ],
  });
}

test('verified toolpaths compare the previous layer locally', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const gap = gapPreview(true);
  const noGap = gapPreview(false);
  const jobs = [completed('gap', gap.sha256), completed('no-gap', noGap.sha256)];
  const writes = await blockWrites(page, studio.origin);
  await routeHistoryJobs(page, studio.origin, () => jobs.map(compactSlice));
  await routeJobDetails(page, studio.origin, jobs);
  await page.route(`${studio.origin}${API}/assets/paths-gap`, route => route.fulfill({ contentType: 'application/json', body: gap.body }));
  await page.route(`${studio.origin}${API}/assets/paths-no-gap`, route => route.fulfill({ contentType: 'application/json', body: noGap.body }));
  await page.goto('/#/history');

  const reviews = page.getByRole('button', { name: 'Review toolpaths', exact: true });
  const compare = page.getByRole('button', { name: compareLabel, exact: true });
  const region = page.getByRole('region', { name: gapCheckName, exact: true });
  const result = region.getByRole('status');
  const slider = page.getByRole('slider', { name: 'Layer', exact: true });
  const firstLayer = page.getByRole('img', { name: /^XY toolpaths, layer 1,/ });
  const secondLayer = page.getByRole('img', { name: /^XY toolpaths, layer 2,/ });
  await expect(reviews).toHaveCount(2);
  await reviews.nth(0).click();
  await expect(firstLayer).toBeVisible();
  await expect(compare).toBeVisible({ timeout: 2500 });
  await expect(result).toBeEmpty();
  await compare.click();
  await expect(result).toHaveText('No previous recorded layer.');
  await slider.press('End');
  await expect(secondLayer).toBeVisible();
  await expect(result).toBeEmpty();

  const support = page.getByRole('checkbox', { name: 'Support', exact: true });
  const bridge = page.getByRole('checkbox', { name: 'Bridge', exact: true });
  const travel = page.getByRole('checkbox', { name: 'Travel', exact: true });
  const object = page.getByRole('combobox', { name: 'Object', exact: true });
  const filament = page.getByRole('combobox', { name: 'Filament', exact: true });
  await support.uncheck();
  await bridge.uncheck();
  await travel.check();
  await object.selectOption('102');
  await filament.selectOption('2');
  const filteredPaths = page.getByText('Showing 1 of 4 segments on this layer.', { exact: true });
  await expect(filteredPaths).toBeVisible();
  await page.getByRole('spinbutton', { name: 'Filament cost (SGD/kg)', exact: true }).fill('20');
  const estimates = [page.getByText('1 h', { exact: true }), page.getByText('2 g', { exact: true }),
    page.getByText(/Estimated material cost: .*0\.04$/)];
  for (const estimate of estimates) await expect(estimate).toBeVisible();

  const confirmed = '1 of 3 deposited preview segments confirmed more than 1 mm away in XY from every deposited path on the previous layer.';
  await compare.click();
  await expect(result).toContainText(confirmed);
  await expect(result.getByText('Example segment: (40, 40) → (45, 40) mm.', { exact: true })).toBeVisible();
  await expect(region.getByText('It can miss gaps and does not determine physical islands or support needs.')).toBeVisible();
  await expect(filteredPaths).toBeVisible();
  await expect(support).not.toBeChecked();
  await expect(bridge).not.toBeChecked();
  await expect(travel).toBeChecked();
  await expect(object).toHaveValue('102');
  await expect(filament).toHaveValue('2');
  for (const estimate of estimates) await expect(estimate).toBeVisible();
  await expect(page.getByRole('button', { name: 'Review printer and AMS' })).toBeEnabled();

  await slider.press('Home');
  await expect(firstLayer).toBeVisible();
  await expect(result).toBeEmpty();
  await slider.press('End');
  await expect(secondLayer).toBeVisible();
  await expect(result).toBeEmpty();
  await compare.click();
  await expect(result).toContainText(confirmed);

  await reviews.nth(1).click();
  await expect(firstLayer).toBeVisible();
  await expect(result).toBeEmpty();
  await slider.press('End');
  await expect(secondLayer).toBeVisible();
  await expect(result).toBeEmpty();
  await travel.check();
  await expect(page.getByText('Showing 4 of 4 segments on this layer.', { exact: true })).toBeVisible();
  await compare.click();
  await expect(result).toHaveText('No gap confirmed by this check.');
  expect(writes, 'Comparing saved layers makes no job, print, or other API writes').toEqual([]);
});
