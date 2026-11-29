import type { Locator, Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { historyJobsPath, routeHistoryJobs } from './support/history';
import { API, bootstrap, expect, readJson, test } from './support/studio';
import { navigate } from './support/ui';

type Job = components['schemas']['Job'];
const importsPath = `${API}/imports`;
const oneImport = [`POST ${importsPath}`];
const formatAction = 'Choose an editable STL, STEP, 3MF, or self-contained GLB/glTF file.';
const geometryAction = 'Inspect the original for incomplete or invalid geometry, then export a corrected copy.';
const fallbackAction = 'Review the current state and any saved receipt before taking another action. If the outcome is unclear, do not retry.';

async function submitImport(page: Page, studio: Parameters<typeof bootstrap>[1], file: { name: string; buffer: Buffer }) {
  const importUrl = studio.origin + importsPath;
  const writes: string[] = [];
  let allowUpload = false;
  await page.context().route(url => url.origin === studio.origin && url.pathname.startsWith(`${API}/`), route => {
    const request = route.request();
    const { pathname } = new URL(request.url());
    const method = request.method();
    if (['GET', 'HEAD', 'OPTIONS'].includes(method) || pathname.startsWith(`${API}/auth/`)) return route.fallback();
    writes.push(`${method} ${pathname}`);
    if (!allowUpload || method !== 'POST' || request.url() !== importUrl) return route.abort('blockedbyclient');
    // Send only the explicit upload, through the fixture's existing loopback guard.
    allowUpload = false;
    return route.fallback();
  });

  await bootstrap(page, studio);
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Import model', exact: true }).click();
  const form = main.locator('form.upload');
  // Set the actual file even when the chooser's advisory accept filter excludes it.
  await form.getByLabel('Choose a model file').setInputFiles({ ...file, mimeType: 'application/octet-stream' });
  const submit = form.getByRole('button', { name: 'Import model', exact: true });
  await expect(submit).toBeEnabled();
  expect(writes, 'Opening the form and selecting a file do not submit it').toEqual([]);
  allowUpload = true;
  const [response] = await Promise.all([
    page.waitForResponse(response => response.url() === importUrl && response.request().method() === 'POST'),
    submit.click(),
  ]);
  expect(response.request().postData()).toContain(`name="file"; filename="${file.name}"`);
  return { form, response, writes };
}

async function expectReadOnlyGuidance(scope: Locator, action: string) {
  await expect(scope.getByText(`Next step: ${action}`, { exact: true })).toBeVisible();
  await expect(scope.getByRole('button').or(scope.getByRole('link'))).toHaveCount(0);
}

test('§17.2: unsupported OBJ returns read-only format guidance and never queues a job', async ({ page, studio }) => {
  const { form, response, writes } = await submitImport(page, studio, {
    name: 'unsupported.obj', buffer: Buffer.from('v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n'),
  });
  expect(response.status()).toBe(415);
  expect(await response.json()).toMatchObject({ code: 'UNSUPPORTED_FORMAT', nextAction: formatAction });
  const notice = form.getByRole('alert');
  await expect(notice).toContainText('UNSUPPORTED_FORMAT');
  await expectReadOnlyGuidance(notice, formatAction);

  expect(await readJson(page, '/jobs'), 'The rejected upload creates no job').toEqual([]);
  expect(await readJson(page, '/projects'), 'The rejected upload creates no project').toEqual([]);
  expect(writes, 'Only the explicit upload is sent').toEqual(oneImport);
});

test('§17.2: an accepted invalid STL shows durable geometry guidance in History', async ({ page, studio }) => {
  const { response, writes } = await submitImport(page, studio, {
    name: 'collinear.stl',
    // Valid ASCII STL syntax, but the only facet has zero area.
    buffer: Buffer.from('solid collinear\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 2 0 0\nendloop\nendfacet\nendsolid collinear\n'),
  });
  expect(response.status()).toBe(202);
  const accepted = await response.json() as Job;
  expect(accepted).toMatchObject({ id: expect.stringMatching(/^[a-f0-9]{32}$/), kind: 'import', state: 'queued' });
  const jobPath = `/jobs/${accepted.id}` as const;
  await expect.poll(async () => (await readJson<Job>(page, jobPath)).state, { timeout: 35_000 }).toBe('failed');
  const failed = await readJson<Job>(page, jobPath);
  const expectedFailure = { id: accepted.id, kind: 'import', state: 'failed', attempts: 1, cancelRequested: false,
    result: null, error: { code: 'GEOMETRY_INVALID', nextAction: geometryAction } };
  expect(failed).toMatchObject(expectedFailure);

  const row = page.getByRole('main').locator('.history-job');
  async function expectHistoryRow(action: string) {
    await expect(row).toHaveCount(1);
    await expect(row.getByRole('status')).toHaveText('failed import');
    await expect(row).toContainText('GEOMETRY_INVALID');
    await expectReadOnlyGuidance(row, action);
  }
  await navigate(page, 'History');
  await expectHistoryRow(geometryAction);
  await page.reload();
  await expectHistoryRow(geometryAction);
  const history = await readJson<Job[]>(page, historyJobsPath);
  expect(history).toMatchObject([expectedFailure]);
  const [summary] = history;

  // Model an older browser response, omitting only guidance from the verified History row.
  const { nextAction: _omitted, ...legacyError } = summary.error!;
  await routeHistoryJobs(page, studio.origin, () => [{ ...summary, error: legacyError }]);
  await page.reload();
  await expectHistoryRow(fallbackAction);
  await expect(row.getByText(`Next step: ${geometryAction}`, { exact: true })).toHaveCount(0);

  expect(await readJson(page, jobPath), 'The exact saved receipt is unchanged').toEqual(failed);
  expect(await readJson(page, '/jobs'), 'Only the originally accepted job exists').toEqual([failed]);
  expect(await readJson(page, '/projects'), 'The failed import creates no project').toEqual([]);
  expect(writes, 'Only the explicit upload is sent; History, reload and fallback are read-only').toEqual(oneImport);
});
