import type { Request } from '@playwright/test';
import { historyJobsPath } from './support/history';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { libraryImport, navigate, previewEdit } from './support/ui';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];

test('§§4.5/17.1: reopen the exact saved edit and recover a lost Apply reply without replay', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const title = 'Recoverable edit fixture';
  const projectId = await libraryImport(page, title);
  const path = `/projects/${projectId}` as const;
  const base = await readJson<Project>(page, path);
  const pendingApply = page.getByRole('button', { name: 'Apply edit', exact: true });
  const dismiss = page.getByRole('button', { name: 'Dismiss', exact: true });
  const start = page.getByRole('button', { name: 'Preview edit', exact: true });
  const xFactor = page.getByRole('group', { name: 'Factors' }).getByRole('spinbutton', { name: 'X', exact: true });
  const previewMode = page.getByText('EDIT PREVIEW', { exact: true });
  const changes = page.getByText('20 × 20 × 20 → 30 × 20 × 20 mm', { exact: true });
  const older = page.getByText('This preview used an older revision. Nothing was applied.', { exact: true });

  await page.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('scale');
  await xFactor.fill('1.5');
  const first = await previewEdit(page, start, 1, 'user');
  await dismiss.click();
  await xFactor.fill('2');
  const second = await previewEdit(page, start, 1, 'user');
  expect(first).not.toBe(second);
  const otherResponse = await page.request.post(`${studio.origin}${API}/projects`, {
    headers: { Origin: studio.origin }, data: { title: 'Different project fixture' },
  });
  expect(otherResponse.status()).toBe(201);
  const other = await otherResponse.json() as Project;
  const ids = (jobs: Job[]) => jobs.map(({ id }) => id).sort();
  const jobs = await readJson<Job[]>(page, '/jobs');
  expect(jobs.filter(j => j.kind === 'edit').map(j => [j.state, j.attempts])).toEqual([['completed', 1], ['completed', 1]]);

  const writes: Array<[string, string]> = [];
  page.on('request', request => {
    const { origin, pathname } = new URL(request.url());
    if (origin === studio.origin && pathname.startsWith(`${API}/`) && !['GET', 'HEAD', 'OPTIONS'].includes(request.method())) {
      writes.push([request.method(), pathname]);
    }
  });
  const draftPath = (id: string) => `#/workspace/${projectId}/preview/${id}`;
  const reviewLink = (id: string) => page.getByRole('link', { name: 'Review edit', exact: true })
    .and(page.locator(`[href="${draftPath(id)}"]`));
  async function openSaved(id: string) {
    await navigate(page, 'History');
    await reviewLink(id).click();
    await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible();
  }

  await page.reload();
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  await expect(pendingApply).toHaveCount(0);
  await test.step('History lists edits without scenes and reads only the chosen draft', async () => {
    const reads: string[] = [];
    const track = (request: Request) => {
      const { origin, pathname } = new URL(request.url());
      if (origin === studio.origin && request.method() === 'GET' && pathname.startsWith(`${API}/jobs/`)) reads.push(request.url());
    };
    page.on('request', track);
    try {
      const [list] = await Promise.all([
        page.waitForResponse(response => isRequest('/jobs', 'GET')(response.request())),
        navigate(page, 'History'),
      ]);
      expect(list.url()).toBe(studio.origin + API + historyJobsPath);
      expect(list.ok()).toBe(true);
      const summaries = await list.json() as Job[];
      for (const id of [first, second]) {
        expect(summaries.find(job => job.id === id)?.result).toEqual({
          projectId, previewId: id, baseRevision: 1, appliedRevision: null, stale: false, measurement: false,
        });
        await expect(reviewLink(id)).toBeVisible();
      }
      expect(reads).toEqual([]);
      await reviewLink(first).click();
      await expect(changes).toBeVisible();
      expect(reads).toEqual([`${studio.origin}${API}/jobs/${first}`]);
    } finally {
      page.off('request', track);
    }
  });
  await expect(previewMode).toBeVisible();
  await expect(pendingApply).toBeEnabled();
  await page.reload();
  await expect(changes).toBeVisible();
  await expect(pendingApply).toBeEnabled();
  expect(await readJson<Project>(page, path)).toEqual(base);
  expect(ids(await readJson<Job[]>(page, '/jobs'))).toEqual(ids(jobs));
  expect(writes).toEqual([]);

  // Hold a response for a different draft on this same project. Switching
  // away must disable its UI and the late response may not replace the draft.
  const heldUrl = `${studio.origin}${API}/jobs/${second}`;
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  await page.route(heldUrl, async route => {
    await hold;
    await route.fulfill({ json: jobs.find(job => job.id === second) });
  }, { times: 1 });
  try {
    await Promise.all([page.waitForRequest(heldUrl), page.goto(`/${draftPath(second)}`)]);
    await expect(pendingApply).toHaveCount(0);
    await expect(previewMode).toHaveCount(0);
    await page.goto(`/${draftPath(first)}`);
  } finally { release(); }
  await expect(changes).toBeVisible();
  await expect(pendingApply).toBeEnabled();
  await expect(page.getByText('20 × 20 × 20 → 40 × 20 × 20 mm', { exact: true })).toHaveCount(0);

  const anotherTab = await context.newPage();
  await anotherTab.goto(`/${draftPath(second)}`);
  const otherApply = anotherTab.getByRole('button', { name: 'Apply edit', exact: true });
  await expect(otherApply).toBeEnabled();
  const applyUrl = `${studio.origin}${API}${path}/operations/apply`;
  const forwarded: number[] = [];
  await page.route(applyUrl, async route => {
    // The actual service receives exactly this Apply; lose only its browser response.
    expect(isRequest(`${path}/operations/apply`, 'POST')(route.request())).toBe(true);
    expect(route.request().postDataJSON()).toEqual({ previewId: first, expectedRevision: 1 });
    try { forwarded.push((await route.fetch()).status()); }
    finally { await route.abort('connectionreset'); }
  });
  await pendingApply.click();
  await expect(page.getByText('This preview was applied as revision 2.', { exact: true })).toBeVisible();
  expect(forwarded).toEqual([200]);
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  await expect(page.getByText('30 × 20 × 20', { exact: true })).toBeVisible();
  await expect(previewMode).toHaveCount(0);
  await expect(anotherTab.getByText('This preview used an older revision. Nothing was applied.', { exact: true })).toBeVisible();
  await expect(otherApply).toBeDisabled();
  await anotherTab.close();

  await openSaved(first);
  await expect(page.getByText('This preview was applied as revision 2.', { exact: true })).toBeVisible();
  await expect(pendingApply).toBeDisabled();
  await expect(previewMode).toHaveCount(0);
  await dismiss.click();
  await expect(pendingApply).toHaveCount(0);
  await openSaved(second);
  await expect(older).toBeVisible();
  await expect(pendingApply).toBeDisabled();
  await expect(previewMode).toHaveCount(0);

  await page.goto(`/#/workspace/${other.id}/preview/${first}`);
  await expect(page.getByText('This saved preview is not available for this project.', { exact: true })).toBeVisible();
  await expect(pendingApply).toHaveCount(0);
  await expect(previewMode).toHaveCount(0);
  await page.goto(`/${draftPath(first)}/extra`);
  await expect(page.getByText('This saved preview link is invalid.', { exact: true })).toBeVisible();
  await expect(pendingApply).toHaveCount(0);
  expect(await readJson<Project>(page, `/projects/${other.id}`)).toEqual(other);
  const revisions = await readJson<Array<{number: number; operation: {previewId?: string}}>>(page, `${path}/history`);
  expect(revisions.map(entry => [entry.number, entry.operation.previewId])).toEqual([[2, first], [1, undefined]]);
  expect(ids(await readJson<Job[]>(page, '/jobs'))).toEqual(ids(jobs));
  expect(writes).toEqual([['POST', `${API}${path}/operations/apply`]]);
});
