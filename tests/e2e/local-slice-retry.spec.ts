import type { Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, readJson, test } from './support/studio';
import { libraryImport, navigate } from './support/ui';

type Job = components['schemas']['Job'];
type Profile = components['schemas']['PreparationProfile'];
type Project = components['schemas']['Project'];
type SliceRequest = components['schemas']['SliceRequest'];
const diskFull = 'INSUFFICIENT_DISK';
const syntheticFailure = 'FIXTURE_SLICE_FAILED';

test.use({ localSliceRetry: true });

async function failedSlice(page: Page, id: string, code: string, retryable: boolean) {
  const path = `/jobs/${id}` as const;
  await expect.poll(() => readJson<Job>(page, path)).toMatchObject({
    id, kind: 'slice', state: 'failed', attempts: 1, cancelRequested: false, result: null, error: { code, retryable },
  });
  const job = await readJson<Job>(page, path);
  expect(job.sliceRetryId ?? null).toBeNull();
  return job;
}

async function prepareDiskFailure(page: Page, origin: string) {
  const projectId = await libraryImport(page, 'Local slice retry fixture');
  const projectPath = `/projects/${projectId}` as const;
  const project = await readJson<Project>(page, projectPath);
  const profiles = await readJson<Profile[]>(page, '/profiles');
  expect(profiles).toMatchObject([{ id: 'fixture-retry-pla', engine: 'e2e-synthetic', approvedFor: 'local-slice-review' }]);
  const [profile] = profiles;
  const data: SliceRequest = { expectedRevision: project.currentRevision, plate: project.scene.plates[0].id,
    profileId: profile.id, profileHash: profile.profileHash, engine: profile.engine, variant: profile.variant, options: {} };
  const queued = await page.request.post(`${API}${projectPath}/slices`, { headers: { Origin: origin }, data });
  expect(queued.status()).toBe(202);
  const failed = await failedSlice(page, (await queued.json() as Job).id, diskFull, true);
  return { project, projectPath, failed };
}

test('§17.1: History recovers a committed local slice retry after a lost reply without replay', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const { project, projectPath, failed } = await prepareDiskFailure(page, studio.origin);
  const before = await readJson<Job[]>(page, '/jobs');
  const sourceUrl = `${studio.origin}${API}/jobs/${failed.id}`;
  const retryUrl = `${sourceUrl}/retry-slice`;
  const writes: string[] = [];
  const forwarded: Array<{ status: number; job: Job }> = [];
  let allowRetry = false;
  await context.route(url => url.origin === studio.origin && url.pathname.startsWith(`${API}/`), async route => {
    const request = route.request();
    const method = request.method();
    if (['GET', 'HEAD', 'OPTIONS'].includes(method)) return route.fallback();
    writes.push(`${method} ${new URL(request.url()).pathname}`);
    if (!allowRetry || method !== 'POST' || request.url() !== retryUrl) return route.abort('blockedbyclient');
    allowRetry = false;
    try {
      // Let SQLite commit the real retry. Drop only the reply to this browser.
      const response = await route.fetch({ maxRetries: 0, maxRedirects: 0 });
      forwarded.push({ status: response.status(), job: await response.json() });
    } finally { await route.abort('connectionreset'); }
  });

  await navigate(page, 'History');
  const rowWith = (code: string) => page.locator('.history-job').filter({ has: page.getByText(code, { exact: true }) });
  const failedRow = rowWith(diskFull);
  const retry = failedRow.getByRole('button', { name: 'Retry local slice', exact: true });
  await expect(failedRow).toBeVisible();
  await expect(retry).toBeVisible();
  await expect(failedRow.getByText(/won’t start a print/)).toBeVisible();
  expect(writes).toEqual([]);

  allowRetry = true;
  const [lost, receipt] = await Promise.all([
    page.waitForEvent('requestfailed', { predicate: request => request.method() === 'POST' && request.url() === retryUrl }),
    page.waitForResponse(response => forwarded.length === 1 && response.request().method() === 'GET' && response.url() === sourceUrl),
    retry.click(),
  ]);
  expect(lost.failure()?.errorText).toBe('net::ERR_CONNECTION_RESET');
  expect(forwarded.map(response => response.status)).toEqual([202]);
  const retryId = forwarded[0].job.id;
  expect(retryId).toMatch(/^[a-f0-9]{32}$/);
  expect(retryId).not.toBe(failed.id);
  const linkedAction = 'Free space on Studio’s state volume and review the existing retry in History. Do not submit another retry for this failure.';
  const linked = { ...failed, sliceRetryId: retryId, error: { ...failed.error!, nextAction: linkedAction } };
  expect(receipt.status()).toBe(200);
  expect(await receipt.json()).toEqual(linked);
  const retried = await failedSlice(page, retryId, syntheticFailure, false);

  async function expectRecordedHistory() {
    await expect(failedRow.getByText(/^Local retry recorded\./)).toBeVisible();
    await expect(failedRow.getByText(`Next step: ${linkedAction}`, { exact: true })).toBeVisible();
    await expect(rowWith(syntheticFailure)).toBeVisible();
    await expect(page.getByRole('button', { name: 'Retry local slice', exact: true })).toHaveCount(0);
    expect(writes).toEqual([`POST ${API}/jobs/${failed.id}/retry-slice`]);
  }
  await expectRecordedHistory();
  await page.reload();
  await expectRecordedHistory();
  await studio.restart();
  await page.reload();
  await expectRecordedHistory();

  const after = await readJson<Job[]>(page, '/jobs');
  expect(after).toHaveLength(before.length + 1);
  expect(after).toEqual(expect.arrayContaining([...before.map(job => job.id === failed.id ? linked : job), retried]));
  expect(await readJson<Project>(page, projectPath)).toEqual(project);
  expect(await readJson(page, '/printers')).toEqual({ items: [] });
});

test('§17.1: ambiguous proxy reply stays read-only across navigation and fresh History supersedes the receipt', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const { failed } = await prepareDiskFailure(page, studio.origin);
  const sourceUrl = `${studio.origin}${API}/jobs/${failed.id}`;
  const retryUrl = `${sourceUrl}/retry-slice`;
  const historyUrl = `${studio.origin}${API}/jobs?view=history`;
  const writes: string[] = [];
  let committed: string | undefined;
  let revealExact = false;
  let maskHistory = true;
  let exactReads = 0;
  await context.route(url => url.origin === studio.origin && url.pathname.startsWith(`${API}/`), async route => {
    const req = route.request();
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method())) {
      writes.push(`${req.method()} ${new URL(req.url()).pathname}`);
      if (req.url() !== retryUrl || writes.length !== 1) return route.abort('blockedbyclient');
      const real = await route.fetch({ maxRetries: 0, maxRedirects: 0 });
      expect(real.status()).toBe(202);
      committed = (await real.json() as Job).id;
      return route.fulfill({ status: 408, body: 'A proxy lost the result.' });
    }
    if (req.url() === sourceUrl) {
      exactReads++;
      if (committed && !revealExact) return route.abort('connectionreset');
      if (committed) maskHistory = false;
    }
    if (req.url() === historyUrl && maskHistory) {
      const live = await route.fetch({ maxRetries: 0, maxRedirects: 0 });
      const jobs = await live.json() as Job[];
      // Delay the new linkage in polling only. The persisted server state is unchanged.
      return route.fulfill({ response: live, json: jobs.map(row => row.id === failed.id ? { ...row, sliceRetryId: null } : row) });
    }
    return route.fallback();
  });

  await navigate(page, 'History');
  const row = page.locator('.history-job').filter({ has: page.getByText(diskFull, { exact: true }) });
  const retry = row.getByRole('button', { name: 'Retry local slice', exact: true });
  const check = row.getByRole('button', { name: 'Check retry receipt', exact: true });
  await retry.click();
  await expect(check).toBeEnabled();
  expect(committed).toMatch(/^[a-f0-9]{32}$/);
  expect(exactReads).toBe(2); // Before the POST and after the non-Studio 408.
  await navigate(page, 'Library');
  // Let the Library route render and close the phone drawer before reopening it.
  await expect(page.getByRole('heading', { name: 'Model library', exact: true })).toBeVisible();
  await navigate(page, 'History');
  await expect(check).toBeEnabled();
  await expect(retry).toHaveCount(0);
  revealExact = true;
  await check.click();
  const recorded = row.getByText(/^Local retry recorded\./);
  await expect(recorded).toBeVisible();
  expect(exactReads).toBe(3); // Manual check reads the committed link without another POST.

  // Model an authoritative History refresh without the link (e.g. a restored pre-retry snapshot).
  // A previous local notice must not override it, and the next explicit click still reads the job first.
  maskHistory = true;
  await expect(retry).toBeEnabled();
  await expect(recorded).toHaveCount(0);
  await retry.click();
  await expect(recorded).toBeVisible();
  expect(exactReads).toBe(4);
  expect(writes).toEqual([`POST ${API}/jobs/${failed.id}/retry-slice`]);
});
