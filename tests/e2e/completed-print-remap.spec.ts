import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import type { Locator, Page, Route } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { cube } from './support/cube';
import type { FixturePrinter } from './support/printer';
import { API, expect, owner, readJson, test, type Studio } from './support/studio';

type Job = components['schemas']['Job'];
type Mapping = components['schemas']['Mapping'];
type Intent = { id: string; fingerprint: string; queuePosition: number | null; retryOf: string | null; prepared: {
  projectRevision: number; sliceArtifactId: string; assetId: string; artifactSha256: string; mapping: Mapping[];
} };
type Queue = { version: number; autoStart: boolean; items: Intent[] };
type Device = FixturePrinter & { status: { connection: string; fresh: boolean; execution: string; job: unknown };
  inventory: { revision: number; complete: boolean } };
type Enqueue = { printerId: string; sliceArtifactId: string; mapping: Mapping[]; options: { useAms: true };
  fromCompletedReview: { jobId: string; attemptId: string; intentId: string; intentFingerprint: string;
    previewAssetId: string; previewSha256: string } };

const completed = 'COMPLETED_REPORTED';
const trayLabel = (tray: 'A' | 'B') => `AMS sim-ams · Tray tray-${tray} · PLA`;
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const main = (page: Page) => page.getByRole('main');
const plot = (page: Page) => main(page).getByRole('img', { name: /^XY toolpaths, layer 1,/ });
const reviewButton = (page: Page) => main(page).getByRole('button', { name: 'Review simulator tray mapping', exact: true });
const reprint = (page: Page) => main(page).getByRole('region', { name: 'Simulator reprint', exact: true });

async function seedReview(page: Page, studio: Studio) {
  expect(studio.origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
  const local = { headers: { Origin: studio.origin }, maxRedirects: 0 };
  // Arrange through the private fixture client. No printer console, provider or native slicer is involved.
  expect((await page.request.post(`${API}/auth/setup`, { ...local, data: owner })).status()).toBe(201);
  const uploaded = await page.request.post(`${API}/imports`, { ...local, multipart: { file: cube, title: 'Completed review fixture' } });
  expect(uploaded.status()).toBe(202);
  const { id } = await uploaded.json() as Job;
  let imported: Job | undefined;
  await expect.poll(async () => (imported = await readJson<Job>(page, `/jobs/${id}`)).state, { timeout: 35_000 }).toBe('completed');
  const projectId = imported?.result?.projectId;
  expect(projectId).toMatch(/^[a-f0-9]{32}$/);

  const configured = await page.request.post(`${API}/printers`, { ...local, data: { name: 'Completed review simulator', adapter: 'simulator' } });
  expect(configured.status()).toBe(201);
  const printer = await configured.json() as Device;
  expect(printer).toMatchObject({ adapter: 'simulator', identity: { model: 'P2S Simulator', firmware: 'sim-1', verified: true },
    status: { fresh: true, execution: 'IDLE', job: null }, inventory: { complete: true } });
  const { original, decoy, completion } = await studio.seedCompletedPrint(String(projectId), printer.id);
  expect([original.revision, decoy.revision]).toEqual([1, 2]);
  expect(decoy.artifactSha256).not.toBe(original.artifactSha256);
  expect(decoy.previewAssetId).not.toBe(original.previewAssetId);
  const device = `/printers/${printer.id}` as const;
  const ledger = `${device}/history` as const;
  const detail = `${ledger}/${completion.jobId}/slice` as const;
  const preview = `/assets/${original.previewAssetId}` as const;
  const queue = `${device}/queue` as const;
  const project = `/projects/${projectId}` as const;
  const recent = await readJson<Job[]>(page, '/jobs?view=history');
  expect(recent).toHaveLength(100);
  expect(recent.map(row => row.id)).toContain(decoy.id);
  expect(recent.map(row => row.id)).not.toContain(original.id);
  expect(await readJson(page, project)).toMatchObject({ currentRevision: 2 });
  const history = await readJson(page, ledger);
  expect(history).toMatchObject({ actions: [], items: [{ jobId: completion.jobId, attemptId: completion.attemptId,
    observedExecution: completed, external: false, matchedCompletion: true }], attempts: [{ id: completion.attemptId,
    intentId: completion.intentId, observedExecution: completed, resolution: { kind: 'matchingObservation', jobId: completion.jobId } }] });
  const queued = await readJson<Queue>(page, queue);
  expect(queued).toMatchObject({ autoStart: false, items: [] });
  return { printer, original, completion, device, ledger, detail, preview, queue, project, recent, history, queued,
    bookmark: `/#/printer/${printer.id}/history/${completion.jobId}` };
}

type Review = Awaited<ReturnType<typeof seedReview>>;

async function guardReview(page: Page, studio: Studio, saved: Review, previewReply: (route: Route) => Promise<void>, beforeDrop?: () => Promise<void>) {
  const blocked: string[] = [], writes: string[] = [], observations: string[] = [];
  const bootstrapReads = new Set([`${API}/auth/session`, `${API}/events`]);
  let observeOnce = false;
  let consoleAllowed = false;
  const consoleReads = new Set(['/capabilities', '/printers', saved.device, saved.queue, `${saved.ledger}?limit=50`].map(path => API + path));
  let enqueueOnce: { body: Enqueue; effect: 'forward' | 'inventory-conflict' | 'drop-reply' } | undefined;
  const dropped: Intent[] = [];
  // APIRequestContext does fixture setup/readback independently. Browser requests allow only these exact review paths.
  await page.context().route(url => url.origin === studio.origin, async route => {
    const request = route.request();
    const { pathname, search } = new URL(request.url());
    const method = request.method(), path = pathname + search;
    const signature = `${method} ${path}`;
    if (method === 'GET') {
      if ((pathname !== API && !pathname.startsWith(`${API}/`)) || bootstrapReads.has(pathname) || path === API + saved.detail
        || (consoleAllowed && consoleReads.has(path))) return route.fallback();
      if (path === API + saved.preview) return previewReply(route);
      if (pathname === API + saved.device) {
        observations.push(path);
        if (observeOnce && path === API + saved.device) {
          observeOnce = false;
          return route.fallback();
        }
      }
    } else {
      writes.push(signature);
      if (method === 'POST' && path === `${API}/print-intents` && enqueueOnce) {
        const { body, effect } = enqueueOnce;
        enqueueOnce = undefined;
        // Admit only an exact POST, never any preflight, submit, printer changes or retries.
        let submitted: unknown;
        try { submitted = request.postDataJSON(); } catch { /* refuse malformed bodies too */ }
        if (isDeepStrictEqual(submitted, body)) {
          if (effect === 'inventory-conflict') return route.fulfill({ status: 409, json: {
            code: 'INVENTORY_CHANGED', message: 'Refresh the inventory, review the trays and prepare a new intent.',
          } });
          if (effect === 'drop-reply') {
            const made = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
            expect(made.status()).toBe(201);
            dropped.push(await made.json() as Intent);
            await beforeDrop?.();
            return route.abort('connectionreset');
          }
          return route.fallback();
        }
      }
    }
    blocked.push(signature);
    return route.abort('blockedbyclient');
  });
  return { blocked, writes, observations, dropped, allowObservation: () => { observeOnce = true; }, allowConsole: () => { consoleAllowed = true; },
    allowEnqueue: (body: Enqueue, effect: 'forward' | 'inventory-conflict' | 'drop-reply' = 'forward') => { enqueueOnce = { body, effect }; } };
}

const response = (page: Page, studio: Studio, path: string, method = 'GET') => page.waitForResponse(
  reply => reply.url() === studio.origin + API + path && reply.request().method() === method, { timeout: 12_000 },
);

async function openReview(page: Page, studio: Studio, saved: Review) {
  const [detail] = await Promise.all([response(page, studio, saved.detail), page.goto(saved.bookmark)]);
  expect(detail.status()).toBe(200);
  const { slice, ...binding } = await detail.json();
  expect(binding).toMatchObject({ ...saved.completion, printerId: saved.printer.id, observedExecution: completed, simulatorRemapEnabled: true });
  expect(slice).toEqual(saved.original);
  await expect(main(page).getByRole('heading', { name: 'Toolpath preview', exact: true })).toBeVisible();
}

test('C07: queue the verified completed R1 only after explicit current simulator mapping', async ({ page, studio }) => {
  const saved = await seedReview(page, studio);
  let releasePreview!: () => void;
  const holdPreview = new Promise<void>(resolve => { releasePreview = resolve; });
  let deliveredHash: string | undefined;
  const guarded = await guardReview(page, studio, saved, async route => {
    await holdPreview;
    // Capture the real bytes at delivery, not from Chromium's later response-body lookup.
    const upstream = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
    deliveredHash = sha256(await upstream.body());
    await route.fulfill({ response: upstream });
  });
  const [preview] = await Promise.all([response(page, studio, saved.preview), (async () => {
    try {
      await openReview(page, studio, saved);
      await expect(reviewButton(page)).toBeVisible();
      await expect(reviewButton(page)).toBeDisabled();
      await expect(plot(page)).toHaveCount(0);
      await expect(reprint(page)).toHaveCount(0);
      expect(guarded.observations).toEqual([]);
    } finally { releasePreview(); }
  })()]);
  expect(preview.status()).toBe(200);
  expect(deliveredHash).toBe(saved.original.provenance.previewSha256);
  await expect(plot(page)).toBeVisible();
  await expect(main(page).getByText('PLATE 1 · R1', { exact: true })).toBeVisible();
  await expect(main(page).getByRole('checkbox', { name: 'Outer wall', exact: true })).toBeChecked();
  await expect(main(page).getByRole('link', { name: 'Download sliced archive', exact: true })).toHaveAttribute('href', `${API}/assets/${saved.original.assetId}`);
  await expect(reviewButton(page)).toBeEnabled();
  expect(guarded.observations, 'No inventory GET on initial render or preview verification').toEqual([]);

  const panel = reprint(page);
  const tray = panel.getByRole('combobox', { name: /^Filament 1 · PLA(?:\s|$)/ });
  const add = panel.getByRole('button', { name: 'Add saved slice to queue', exact: true });
  const observe = async (trigger: Locator) => {
    guarded.allowObservation();
    const [read] = await Promise.all([response(page, studio, saved.device), trigger.click()]);
    expect(read.status()).toBe(200);
    const device = await read.json() as Device;
    expect(device).toMatchObject({ id: saved.printer.id, adapter: 'simulator', identity: { serial: saved.printer.identity.serial, verified: true },
      status: { connection: 'READY', fresh: true, execution: 'IDLE', job: null }, inventory: { complete: true } });
    await expect(tray).toBeEnabled();
    await expect(tray).toHaveValue('');
    await expect(add).toBeDisabled();
    return device.inventory.revision;
  };
  await observe(reviewButton(page));
  expect((await tray.locator('option:enabled:not([value=""])').allTextContents()).sort()).toEqual([trayLabel('A'), trayLabel('B')]);
  await tray.selectOption({ label: trayLabel('B') });
  await expect(add).toBeEnabled();
  const inventoryRevision = await observe(panel.getByRole('button', { name: 'Refresh observed trays', exact: true }));
  expect(guarded.writes).toEqual([]);
  expect(await readJson(page, saved.queue)).toEqual(saved.queued);

  const mapping = [{ amsUnitId: 'sim-ams', trayId: 'tray-A', material: 'PLA', projectFilamentId: 'fixture-pla', inventoryRevision }];
  const body: Enqueue = { printerId: saved.printer.id, sliceArtifactId: saved.original.id, mapping, options: { useAms: true },
    fromCompletedReview: { ...saved.completion, previewAssetId: saved.original.previewAssetId, previewSha256: saved.original.provenance.previewSha256 } };
  const historicalPath = `/print-intents/${saved.completion.intentId}` as const;
  const historical = await readJson<Intent>(page, historicalPath);
  expect(historical).toMatchObject({ fingerprint: saved.completion.intentFingerprint, queuePosition: null,
    prepared: { projectRevision: 1, sliceArtifactId: saved.original.id, assetId: saved.original.assetId,
      artifactSha256: saved.original.artifactSha256, mapping: [{ trayId: 'tray-B' }] } });
  await tray.selectOption({ label: trayLabel('A') });
  await expect(add).toBeEnabled();
  guarded.allowEnqueue(body);
  const [created] = await Promise.all([response(page, studio, '/print-intents', 'POST'), add.click()]);
  expect(created.request().postDataJSON()).toEqual(body);
  expect(created.status()).toBe(201);
  const intent = await created.json() as Intent;
  expect(intent.id).not.toBe(historical.id);
  expect(intent.fingerprint).not.toBe(historical.fingerprint);
  expect(intent.retryOf).toBeNull();
  expect(intent.prepared).toEqual({ ...historical.prepared, mapping });

  await expect(main(page).getByText('Saved slice added to the simulator queue.', { exact: true })).toBeVisible();
  const openQueue = main(page).getByRole('link', { name: 'Open print queue', exact: true });
  await expect(openQueue).toBeVisible();
  await expect(openQueue).toHaveAttribute('href', /^#\/printer(?:$|[/?])/);
  await expect(main(page)).toContainText(/(?:new|fresh|separate)\s+preflight|preflight[^.]*\brequired\b/i);
  await expect(main(page).getByRole('button', { name: /\b(?:start|preflight|approve|approval|submit)\b/i, includeHidden: true })).toHaveCount(0);
  await expect(page).toHaveURL(studio.origin + saved.bookmark);
  expect(await readJson(page, saved.queue)).toEqual({ ...saved.queued, version: saved.queued.version + 1, items: [intent] });
  expect(await readJson(page, historicalPath)).toEqual(historical);
  expect(await readJson(page, saved.ledger)).toEqual(saved.history);
  expect(await readJson(page, '/jobs?view=history')).toEqual(saved.recent);
  expect(await readJson(page, saved.project)).toMatchObject({ currentRevision: 2 });
  expect(guarded.observations).toEqual([API + saved.device, API + saved.device]);
  expect(guarded.writes).toEqual([`POST ${API}/print-intents`]);
  expect(guarded.blocked, 'No other API reads or writes from the review tab').toEqual([]);

  // Opening the queue is a separate explicit action, and picks this simulator even with another configured.
  const other = await page.request.post(`${API}/printers`, { headers: { Origin: studio.origin }, maxRedirects: 0,
    data: { name: 'Other local simulator', adapter: 'simulator' } });
  expect(other.status()).toBe(201);
  expect((await other.json()).id).not.toBe(saved.printer.id);
  guarded.allowConsole();
  await main(page).getByRole('link', { name: 'Open print queue', exact: true }).click();
  await expect(main(page).getByRole('combobox', { name: 'Selected printer' })).toHaveValue(saved.printer.id);
  const queue = main(page).getByRole('region', { name: 'Print queue', exact: true });
  await expect(queue.getByRole('button', { name: 'Review', exact: true })).toHaveCount(1);
  expect(guarded.writes).toEqual([`POST ${API}/print-intents`]);
  expect(guarded.blocked).toEqual([]);
});

test('C07: simulator enqueue needs a new tray review after inventory conflict and does not replay a lost reply', async ({ page, studio }) => {
  const saved = await seedReview(page, studio);
  // Inject only a named resync event into the browser's real EventSource. No service restart or new external feed.
  await page.addInitScript(() => {
    const Native = window.EventSource;
    let latest: EventSource | undefined;
    window.EventSource = class extends Native {
      constructor(url: string | URL, options?: EventSourceInit) { super(url, options); latest = this; }
    };
    window.addEventListener('fixture-resync', () => latest?.dispatchEvent(new MessageEvent('resync_required')));
  });
  let releaseReply!: () => void;
  const holdReply = new Promise<void>(resolve => { releaseReply = resolve; });
  const guarded = await guardReview(page, studio, saved, route => route.fallback(), () => holdReply);
  await openReview(page, studio, saved);
  const panel = reprint(page);
  const add = panel.getByRole('button', { name: 'Add saved slice to queue', exact: true });
  const refresh = panel.getByRole('button', { name: 'Refresh observed trays', exact: true });
  const tray = panel.getByRole('combobox', { name: /^Filament 1 · PLA/ });
  async function review(trigger: Locator) {
    guarded.allowObservation();
    const [res] = await Promise.all([response(page, studio, saved.device), trigger.click()]);
    expect(res.status()).toBe(200);
    const body = await res.json() as Device;
    expect(body.id).toBe(saved.printer.id);
    await expect(tray).toHaveValue('');
    await expect(tray).toBeEnabled();
    await expect(add).toBeDisabled();
    await tray.selectOption({ label: trayLabel('A') });
    const mapping = [{ projectFilamentId: 'fixture-pla', material: 'PLA', amsUnitId: 'sim-ams', trayId: 'tray-A',
      inventoryRevision: body.inventory.revision }];
    return { printerId: saved.printer.id, sliceArtifactId: saved.original.id, mapping, options: { useAms: true },
      fromCompletedReview: { ...saved.completion, previewAssetId: saved.original.previewAssetId, previewSha256: saved.original.provenance.previewSha256 } } as const;
  }
  // A projected refusal exercises the browser response. The real spool swap is verified in the API fixture.
  guarded.allowEnqueue(await review(reviewButton(page)), 'inventory-conflict');
  const [conflict] = await Promise.all([response(page, studio, '/print-intents', 'POST'), add.click()]);
  expect(conflict.status()).toBe(409);
  await expect(panel.getByRole('alert')).toContainText('INVENTORY_CHANGED');
  await expect(tray).toBeDisabled();
  await expect(add).toBeDisabled();
  expect(await readJson(page, saved.queue)).toEqual(saved.queued);

  // Only the new explicit choice is forwarded. Drop the real 201 on its way back to the browser.
  guarded.allowEnqueue(await review(refresh), 'drop-reply');
  try {
    await add.click();
    await expect.poll(() => guarded.dropped.length).toBe(1);
    guarded.allowObservation(); // An in-flight panel inventory may also refresh on resync.
    const [read] = await Promise.all([response(page, studio, saved.detail), page.evaluate(() => window.dispatchEvent(new Event('fixture-resync')))]);
    expect(read.status()).toBe(200);
    await expect(plot(page)).toBeVisible();
    await expect(reviewButton(page)).toHaveCount(0); // The waiting POST still owns the guard after the form unmounts.
  } finally { releaseReply(); }
  await expect(panel.getByRole('alert')).toContainText('Queue receipt not confirmed.');
  await expect(add).toHaveCount(0);
  await expect(refresh).toHaveCount(0);
  await expect(panel.getByRole('link', { name: 'Open print queue' })).toBeVisible();
  expect(guarded.dropped).toHaveLength(1);
  expect(await readJson(page, saved.queue)).toEqual({ ...saved.queued, version: saved.queued.version + 1, items: guarded.dropped });
  expect(await readJson(page, saved.ledger)).toEqual(saved.history);
  await page.reload();
  await expect(reviewButton(page)).toBeEnabled();
  await expect(reprint(page)).toHaveCount(0);
  expect(guarded.writes).toEqual([`POST ${API}/print-intents`, `POST ${API}/print-intents`]);
  expect(guarded.observations.slice(0, 2)).toEqual([API + saved.device, API + saved.device]);
  expect(guarded.observations.slice(2).length).toBeLessThanOrEqual(1);
  expect(guarded.blocked).toEqual([]);
});

test('C07: corrupted preview bytes cannot open simulator remap or touch the inventory or queue', async ({ page, studio }) => {
  const saved = await seedReview(page, studio);
  const guarded = await guardReview(page, studio, saved, async route => {
    const original = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
    expect(sha256(await original.body())).toBe(saved.original.provenance.previewSha256);
    const body = await original.text();
    const changed = body.replace('[40,40,0.2,', '[41,40,0.2,');
    expect(changed).not.toBe(body);
    expect(changed).toHaveLength(body.length);
    const delivered = Buffer.from(changed);
    expect(sha256(delivered)).not.toBe(saved.original.provenance.previewSha256);
    await route.fulfill({ response: original, body: delivered });
  });
  const [preview] = await Promise.all([response(page, studio, saved.preview), openReview(page, studio, saved)]);
  expect(preview.status()).toBe(200);
  await expect(main(page).getByRole('alert')).toContainText('The saved toolpath preview does not match this slice.');
  await expect(plot(page)).toHaveCount(0);
  await expect(reviewButton(page)).toBeDisabled();
  await expect(reprint(page)).toHaveCount(0);
  expect(await readJson(page, saved.queue)).toEqual(saved.queued);
  expect(await readJson(page, saved.ledger)).toEqual(saved.history);
  expect(guarded.observations).toEqual([]);
  expect(guarded.writes).toEqual([]);
  expect(guarded.blocked).toEqual([]);
});
