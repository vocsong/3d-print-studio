import type { BrowserContext, Locator, Page } from '@playwright/test';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import type { GenerationFeedbackStage } from './support/studio';
import { navigate } from './support/ui';

const jobsPath = '/generations';
const ledgerTitle = 'Generation jobs and retained files';
const closeExplanation = 'Closing this page does not cancel a generation job. Studio does not offer a cancel action here.';
const approvedAt = '2025-01-01T00:00:00Z';
const finishedAt = '2025-01-01T00:00:55Z';
const at = (seconds: number) => new Date(Date.parse(approvedAt) + seconds * 1_000);
const labels = { running: 'Waiting for Meshy', collecting: 'Saving files locally', retained: 'Files retained' };
const snapshots = {
  running: { updatedAt: at(25).toISOString(), finishedAt: null, progress: 35, reservedCredits: 5, actualCredits: null },
  collecting: { updatedAt: at(65).toISOString(), finishedAt, progress: 100, reservedCredits: 5, actualCredits: 5 },
  retained: { updatedAt: at(125).toISOString(), finishedAt, progress: 100, reservedCredits: 0, actualCredits: 5 },
};

type Artifact = { role: string; assetId: string; sha256: string };
type Generation = {
  id: string; estimateId: string; remoteTaskId: string; state: string; approvedAt: string; updatedAt: string;
  finishedAt: string | null; progress: number | null; artifacts: Artifact[];
};
type Ledger = { generations: Generation[] };

async function blockBrowserWrites(context: BrowserContext, origin: string) {
  const writes: string[] = [];
  await context.route(`${origin}${API}/**`, route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    return route.abort('blockedbyclient');
  });
  return writes;
}

const ledger = (page: Page) => page.getByRole('region', { name: ledgerTitle, exact: true });
const generate = (page: Page) => page.getByRole('button', { name: 'Generate', exact: true }).click();
const elapsedText = (article: Locator) => article.getByText(/^Elapsed since approval:/);
const importGeometry = (article: Locator) => article.getByRole('button', { name: 'Validate and import geometry', exact: true });

async function nextSavedSnapshot(page: Page, state: GenerationFeedbackStage) {
  const response = await page.waitForResponse(async response => {
    if (!isRequest(jobsPath, 'GET')(response.request())) return false;
    if (!response.ok()) return true; // Fail on a real GET error instead of waiting out a timeout.
    const body = await response.json() as Ledger;
    // A read already in flight at fixture commit may still return the preceding state.
    return body.generations.some(job => job.state === state);
  }, { timeout: 12_000 });
  expect(response.status()).toBe(200);
  const { generations } = await response.json() as Ledger;
  expect(generations).toHaveLength(1);
  const [job] = generations;
  expect(job).toMatchObject({ provider: 'meshy', state, approvedAt, ...snapshots[state] });
  return job;
}

async function enterSavedGeneration(page: Page, stage: GenerationFeedbackStage) {
  const [job] = await Promise.all([nextSavedSnapshot(page, stage), generate(page)]);
  return job;
}

async function expectReadback(page: Page, job: Generation, stage: GenerationFeedbackStage, elapsed: string) {
  const section = ledger(page);
  await expect(section.getByRole('heading', { name: ledgerTitle, exact: true, level: 2 })).toBeVisible();
  const article = section.getByRole('article');
  await expect(article).toHaveCount(1);
  const status = article.getByRole('status');
  await expect(status).toBeVisible();
  await expect(status).toHaveText(labels[stage]);
  const lastSaved = await page.evaluate(time => new Intl.DateTimeFormat('en-SG', {
    timeZone: 'Asia/Singapore', dateStyle: 'medium', timeStyle: 'short',
  }).format(new Date(time)), job.updatedAt);
  await expect(article.getByText(/^Last saved update:/)).toHaveText(`Last saved update: ${lastSaved} · Saved progress: ${job.progress}%`);
  await expect(elapsedText(article)).toHaveText(`Elapsed since approval: ${elapsed}`);
  expect(await elapsedText(article).evaluate(el => el.closest('[aria-live], [role~="status"], [role~="alert"], [role~="log"]') === null),
    'The ticking elapsed text is outside every live status region').toBe(true);
  await expect(page.getByText(closeExplanation, { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: /\bcancel\b/i })).toHaveCount(0);
  await expect(page.getByRole('link', { name: /\bcancel\b/i })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'Credit approval', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Approve and submit paid task', exact: true })).toHaveCount(0);
  for (const asset of job.artifacts) {
    const download = article.getByRole('link', { name: asset.role, exact: true });
    await expect(download).toBeVisible();
    await expect(download).toHaveAttribute('href', `${API}/assets/${asset.assetId}`);
    await expect(download).toHaveAttribute('download', '');
  }
  if (stage === 'retained') await expect(importGeometry(article)).toBeEnabled();
  else await expect(importGeometry(article)).toHaveCount(0);
}

test('saved Meshy status counts through local collection and reopens at the durable terminal time', async ({ page, context, request, studio }) => {
  // Browser routes only refuse writes. Every generation GET in this journey reaches the real backend.
  const writes = await blockBrowserWrites(context, studio.origin);
  await bootstrap(page, studio);
  expect(await readJson(page, '/ai/generation')).toMatchObject({ enabled: false, keyConfigured: false });
  await studio.seedGenerationFeedback('running');
  expect((await request.get(studio.origin + API + jobsPath, { maxRedirects: 0 })).status()).toBe(401);

  await page.clock.setFixedTime(at(43));
  await navigate(page, 'Discover');
  const running = await enterSavedGeneration(page, 'running');
  const { id, estimateId, remoteTaskId } = running;
  expect(id).toBeTruthy();
  expect(running.artifacts).toEqual([]);
  const detail = `/generations/${id}` as const;
  expect(await readJson(page, detail)).toEqual(running);
  await expectReadback(page, running, 'running', '43s');
  await page.clock.setFixedTime(at(48));
  await expect(elapsedText(ledger(page).getByRole('article'))).toHaveText('Elapsed since approval: 48s');
  expect(await nextSavedSnapshot(page, 'running')).toEqual(running);

  await page.clock.setFixedTime(at(75));
  await studio.seedGenerationFeedback('collecting');
  const collecting = await nextSavedSnapshot(page, 'collecting');
  expect(collecting).toMatchObject({ id, estimateId, remoteTaskId });
  expect(collecting.artifacts).toEqual([{ role: 'model', assetId: expect.any(String), sha256: expect.stringMatching(/^[a-f0-9]{64}$/) }]);
  expect(await readJson(page, detail)).toEqual(collecting);
  await expectReadback(page, collecting, 'collecting', '1m 15s'); // The provider already finished at 55s.
  await page.clock.setFixedTime(at(95));
  await expect(elapsedText(ledger(page).getByRole('article'))).toHaveText('Elapsed since approval: 1m 35s');
  await page.close();

  const reopened = await context.newPage();
  await reopened.clock.setFixedTime(at(95));
  await reopened.goto(studio.origin);
  await expect(reopened.getByRole('heading', { name: 'Model library', exact: true })).toBeVisible();
  await navigate(reopened, 'Discover');
  expect(await enterSavedGeneration(reopened, 'collecting')).toEqual(collecting);
  await expectReadback(reopened, collecting, 'collecting', '1m 35s');

  await reopened.clock.setFixedTime(at(180));
  await studio.seedGenerationFeedback('retained');
  const retained = await nextSavedSnapshot(reopened, 'retained');
  expect(retained).toMatchObject({ id, estimateId, remoteTaskId });
  expect(retained.artifacts).toEqual([
    collecting.artifacts[0], { role: 'thumbnail', assetId: expect.any(String), sha256: expect.stringMatching(/^[a-f0-9]{64}$/) },
  ]);
  expect(await readJson(reopened, detail)).toEqual(retained);
  await expectReadback(reopened, retained, 'retained', '2m 5s'); // Local updatedAt, not provider finishedAt or browser now.
  await reopened.clock.setFixedTime(at(3_600));
  expect(await nextSavedSnapshot(reopened, 'retained')).toEqual(retained);
  await expectReadback(reopened, retained, 'retained', '2m 5s');

  await reopened.reload();
  expect(await enterSavedGeneration(reopened, 'retained')).toEqual(retained);
  await expectReadback(reopened, retained, 'retained', '2m 5s');
  expect(await readJson(reopened, detail)).toEqual(retained);
  expect(writes, 'Viewing durable status never tries an approval, import, cancel, or other API write').toEqual([]);
});
