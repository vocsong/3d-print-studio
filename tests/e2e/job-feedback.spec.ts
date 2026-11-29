import type { Request } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { routeHistoryJobs } from './support/history';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { libraryImport, navigate } from './support/ui';

type Job = components['schemas']['Job'];
const queueTime = Date.parse('2025-01-01T00:00:00.000Z');
const at = (seconds: number) => new Date(queueTime + seconds * 1_000).toISOString();
const running: Job = {
  id: 'feedback-local-import', kind: 'import', state: 'running', attempts: 1,
  createdAt: at(0), updatedAt: at(20), cancelRequested: false, result: null, error: null,
};
const cancelExplanation = 'Cancel asks Studio to stop this local job. It won’t stop printer or remote activity. If the job has already finished, its outcome won’t change.';
const elapsedLabel = 'Elapsed since queued:';

test('a running job keeps counting through Cancelling and freezes at the stored finish', async ({ page, studio }) => {
  await bootstrap(page, studio);
  await page.clock.setFixedTime(at(65));
  let job = running;
  // Control only the browser's job snapshots and cancel response to avoid racing the real worker.
  await routeHistoryJobs(page, studio.origin, () => [job]);
  const cancelPath = `/jobs/${job.id}/cancel` as const;
  await page.route(studio.origin + API + cancelPath, route => {
    if (!isRequest(cancelPath, 'POST')(route.request())) return route.fallback();
    job = { ...job, cancelRequested: true, updatedAt: at(68) };
    return route.fulfill({ json: job });
  });
  const writes: Request[] = [];
  page.on('request', request => { if (['POST', 'PATCH', 'PUT', 'DELETE'].includes(request.method())) writes.push(request); });

  await navigate(page, 'History');
  const row = page.locator('.history-job');
  const status = row.getByRole('status');
  const cancel = row.getByRole('button', { name: 'Cancel', exact: true });
  const elapsed = row.getByText(/^Elapsed since queued:/);
  await expect(status.getByText('running', { exact: true })).toBeVisible();
  await expect(cancel).toBeEnabled();
  await expect(row).toContainText(`${elapsedLabel} 1m 5s`); // Includes the 20 s before the running snapshot.
  await expect(row.getByText(cancelExplanation, { exact: true })).toBeVisible();
  await expect(cancel).toHaveAccessibleDescription(cancelExplanation);
  await expect(status.getByText(/^Elapsed since queued:/)).toHaveCount(0);
  await page.clock.setFixedTime(at(68));
  await expect(elapsed).toHaveText(`${elapsedLabel} 1m 8s`);
  await expect(status).toHaveText('running import');

  const response = page.waitForResponse(response => isRequest(cancelPath, 'POST')(response.request()));
  await cancel.click();
  expect((await response).status()).toBe(200);
  await expect(status).toHaveText('Cancelling import');
  await expect(cancel).toBeDisabled();
  await page.clock.setFixedTime(at(74));
  await expect(elapsed).toHaveText(`${elapsedLabel} 1m 14s`);

  job = { ...job, state: 'cancelled', updatedAt: at(72) };
  await expect(status).toHaveText('cancelled import');
  await expect(cancel).toHaveCount(0);
  await expect(elapsed).toHaveText(`${elapsedLabel} 1m 12s`);
  await page.clock.setFixedTime(at(3600));
  await page.reload();
  await expect(status).toHaveText('cancelled import');
  await expect(elapsed).toHaveText(`${elapsedLabel} 1m 12s`);
  expect(writes.map(request => [request.method(), request.url(), request.postData()])).toEqual([
    ['POST', studio.origin + API + cancelPath, null],
  ]);
});

test('malformed or skewed timestamps keep job feedback readable', async ({ page, studio }) => {
  await bootstrap(page, studio);
  await page.clock.setFixedTime(at(5));
  const cases = [
    { job: { ...running, id: 'bad-created', createdAt: 'invalid' }, elapsed: 'Unavailable' },
    { job: { ...running, id: 'bad-updated', kind: 'edit', state: 'failed', updatedAt: 'invalid',
      error: { code: 'WORKER_FAILED', message: 'Check local diagnostics.', retryable: false } }, elapsed: 'Unavailable' },
    { job: { ...running, id: 'client-skew', kind: 'export', state: 'queued', attempts: 0,
      createdAt: at(8), updatedAt: at(8) }, elapsed: '0s' },
    { job: { ...running, id: 'stored-skew', kind: 'backup', state: 'completed', updatedAt: at(-1) }, elapsed: '0s' },
  ] satisfies { job: Job; elapsed: string }[];
  await routeHistoryJobs(page, studio.origin, () => cases.map(({ job }) => job));
  await navigate(page, 'History');

  const rows = page.locator('.history-job');
  await expect(rows).toHaveCount(cases.length);
  for (const [index, { job, elapsed }] of cases.entries()) {
    const row = rows.nth(index);
    await expect(row.getByRole('status').getByText(job.state, { exact: true })).toBeVisible();
    await expect(row.getByText(`${elapsedLabel} ${elapsed}`, { exact: true })).toBeVisible();
  }
  await expect(rows.nth(0).getByText('—', { exact: true })).toBeVisible();
  await expect(rows.nth(1).getByText('Check local diagnostics.')).toBeVisible();
});

test('a real offline cube import shows its durable elapsed time and recoverable result', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const projectId = await libraryImport(page, 'Job feedback cube');
  const jobs = await readJson<Job[]>(page, '/jobs');
  expect(jobs).toHaveLength(1);
  const [job] = jobs;
  expect(job).toMatchObject({ kind: 'import', state: 'completed', cancelRequested: false, result: { projectId } });
  const finishedAt = Date.parse(job.updatedAt);
  const seconds = Math.floor((finishedAt - Date.parse(job.createdAt)) / 1_000);
  // The cube already completed within libraryImport's 35 s wait; this duration uses seconds only.
  expect(seconds).toBeGreaterThanOrEqual(0);
  expect(seconds).toBeLessThan(60);
  await page.clock.setFixedTime(finishedAt + 3_600_000);
  await navigate(page, 'History');
  const row = page.locator('.history-job');
  await expect(row.getByRole('status').getByText('completed', { exact: true })).toBeVisible();
  await expect(row.getByText(`${elapsedLabel} ${seconds}s`, { exact: true })).toBeVisible();
  await expect(row.getByRole('button', { name: 'Open project', exact: true })).toBeEnabled();
  await expect(row.getByRole('button', { name: 'Cancel', exact: true })).toHaveCount(0);
});
