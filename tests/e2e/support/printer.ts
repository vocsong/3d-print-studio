import { request, type Page, type Route, type TestInfo } from '@playwright/test';
import { API, expect, isRequest, owner, readJson, test } from './studio';
import { visualEvidence } from './ui';

export type FixturePrinter = { id: string; adapter: string; identity: { serial: string; model: string; firmware: string; verified: boolean } };
type Queue = { autoStart: boolean; version: number; holdReasons: string[]; items: Array<{ id: string }> };
type Maintenance = { id: string; state: string; hold: boolean; version: number; baseline: { serial: string; queueIntentIds: string[] } };
type Attempt = { id: string; commandOutcome: string; observedExecution: string | null; intentId: string };
type Ledger = { attempts: Attempt[]; items: Array<{ attemptId: string; external: boolean; observedExecution: string }> };

const region = (page: Page, name: string) => page.getByRole('region', { name, exact: true });
const devicePath = (printer: FixturePrinter): `/printers/${string}` => `/printers/${printer.id}`;

export async function setupSimulator(page: Page) {
  const name = '20 mm fixture simulator';
  const setup = region(page, 'Printer setup');
  await setup.getByRole('combobox', { name: 'Connection', exact: true }).selectOption('simulator');
  await setup.getByRole('textbox', { name: 'Printer label', exact: true }).fill(name);
  const created = page.waitForResponse(r => isRequest('/printers', 'POST')(r.request()));
  await setup.getByRole('button', { name: 'Add printer', exact: true }).click();
  const result = await created;
  expect(result.status()).toBe(201);
  expect(result.request().postDataJSON()).toEqual({ name, adapter: 'simulator' });
  const printer = await result.json() as FixturePrinter;
  expect(printer).toMatchObject({ adapter: 'simulator', identity: { model: 'P2S Simulator', firmware: 'sim-1', verified: true } });
  await expect(region(page, 'Printer observation').getByText('Identity verified', { exact: true })).toBeVisible();
  return printer;
}

export async function rehearseMaintenance(page: Page, printer: FixturePrinter, restart: () => Promise<void>, info: TestInfo, queuedIds: string[]) {
  const path = devicePath(printer);
  const queue = await readJson<Queue>(page, `${path}/queue`);
  expect(queue.autoStart).toBe(false);
  expect(queue.items.map(item => item.id)).toEqual(queuedIds);
  const panel = (view: Page) => region(view, 'Maintenance');
  const begin = page.waitForResponse(r => isRequest(`${path}/maintenance`, 'POST')(r.request()));
  await panel(page).getByRole('button', { name: 'Begin online maintenance' }).click();
  const started = await begin;
  expect(started.status()).toBe(200);
  const session = await started.json() as Maintenance;
  expect(session).toMatchObject({ state: 'AWAITING_CLOUD_SWITCH', hold: true,
    baseline: { serial: printer.identity.serial, queueIntentIds: queuedIds } });
  await expect(panel(page).getByText('Simulator rehearsal only.', { exact: false })).toBeVisible();
  await panel(page).getByRole('button', { name: 'Record simulated cloud switch' }).click();
  await expect(panel(page).getByRole('button', { name: 'Record simulated maintenance complete' })).toBeVisible();

  const browser = page.context();
  await page.close();
  await restart();
  const reopened = await browser.newPage();
  await reopened.goto('/#/printer');
  const wizard = panel(reopened);
  const held = region(reopened, 'Print queue').getByText('Maintenance hold', { exact: true });
  await expect(held).toBeVisible();
  const current = await readJson<FixturePrinter>(reopened, path);
  expect(current.identity.serial).toBe(printer.identity.serial);
  expect(current.identity.model).toBe(printer.identity.model);
  expect(await readJson<Maintenance>(reopened, `/maintenance/${session.id}`)).toMatchObject({ state: 'CLOUD_MAINTENANCE', hold: true, version: session.version + 1 });
  const heldQueue = await readJson<Queue>(reopened, `${path}/queue`);
  expect(heldQueue.holdReasons).toContain('PRINTER_MAINTENANCE_HOLD');
  expect(heldQueue.items.map(item => item.id)).toEqual(queuedIds);
  if (queuedIds.length) {
    await region(reopened, 'Print queue').getByRole('button', { name: 'Review', exact: true }).click();
    await expect(region(reopened, 'Queued print preflight').getByRole('button', { name: 'Run preflight' })).toBeDisabled();
  }
  const complete = wizard.getByRole('button', { name: 'Record simulated maintenance complete' });
  await visualEvidence(reopened, info, 'maintenance-hold-after-restart', [{ name: 'Resume held step', locator: complete, interactive: true }]);
  await complete.click();
  await wizard.getByRole('button', { name: 'Record simulated LAN return' }).click();
  const release = wizard.getByRole('button', { name: 'Release maintenance hold', exact: true });
  await expect(release).toHaveCount(0);
  await wizard.getByRole('button', { name: 'Verify fixture return' }).click();
  await expect(wizard.getByText('Return verified · firmware sim-1', { exact: false })).toBeVisible();
  await expect(held).toBeVisible();
  await release.click();
  await expect(wizard.getByText('Maintenance hold released.', { exact: false })).toBeVisible();
  await expect(held).toHaveCount(0);
  expect(await readJson<Maintenance>(reopened, `/maintenance/${session.id}`)).toMatchObject({ state: 'NORMAL', hold: false,
    verification: { passed: true, serial: printer.identity.serial } });
  expect(await readJson<Queue>(reopened, `${path}/queue`)).toMatchObject({ autoStart: false, version: queue.version,
    items: queuedIds.map(id => expect.objectContaining({ id })) });
  expect((await readJson<Ledger>(reopened, `${path}/history`)).attempts).toEqual([]);
  return reopened;
}

export async function simulatorPrint(page: Page, restart: () => Promise<void>, sliceId: string, info: TestInfo) {
  const printer = await setupSimulator(page);
  const sliceCard = region(page, 'Sliced file review');
  const tray = sliceCard.getByRole('combobox', { name: /^Filament 1 · PLA/ });
  const queueIt = sliceCard.getByRole('button', { name: 'Prepare & add to queue' });
  await expect(queueIt).toBeDisabled();
  await tray.selectOption({ label: 'AMS sim-ams · Tray tray-B · PLA' });
  const created = page.waitForResponse(r => isRequest('/print-intents', 'POST')(r.request()));
  await queueIt.click();
  const response = await created;
  expect(response.status()).toBe(201);
  const { id } = await response.json() as { id: string };
  expect(response.request().postDataJSON()).toMatchObject({ printerId: printer.id, sliceArtifactId: sliceId,
    mapping: [{ amsUnitId: 'sim-ams', trayId: 'tray-B', material: 'PLA' }] });

  const resumed = await rehearseMaintenance(page, printer, restart, info, [id]);
  await region(resumed, 'Print queue').getByRole('button', { name: 'Review', exact: true }).click();
  const review = region(resumed, 'Queued print preflight');
  await expect(review.getByText('Filament 1 · PLA → AMS sim-ams · Tray tray-B', { exact: true })).toBeVisible();
  await test.step('Reopen the exact native queue artifact after restart without remapping', async () => {
    const before = await readJson<Queue>(resumed, `${devicePath(printer)}/queue`);
    const saved = region(resumed, 'Saved queued slice');
    const readPath = `/print-intents/${id}/slice` as const;
    const [opened] = await Promise.all([resumed.waitForResponse(r => isRequest(readPath, 'GET')(r.request())),
      review.getByRole('button', { name: 'Review saved slice', exact: true }).click()]);
    expect(opened.status()).toBe(200);
    expect(await opened.json()).toMatchObject({ intentId: id, printerId: printer.id,
      slice: { id: sliceId, revision: 1, scope: 'local-slice-review', summary: { layerCount: 100 } } });
    await expect(saved.getByRole('img', { name: /^XY toolpaths, layer 1,/ })).toBeVisible();
    await expect(saved.getByRole('button', { name: 'Review current AMS mapping' })).toBeEnabled();
    await saved.getByRole('button', { name: 'Close saved slice' }).click();
    expect(await readJson<Queue>(resumed, `${devicePath(printer)}/queue`)).toEqual(before);
    expect((await readJson<Ledger>(resumed, `${devicePath(printer)}/history`)).attempts).toEqual([]);
  });
  const preflight = review.getByRole('button', { name: 'Run preflight' });
  const start = review.getByRole('button', { name: 'Start simulated print' });
  await expect(preflight).toBeDisabled();
  await expect(start).toBeDisabled();
  await review.getByRole('checkbox', { name: /build plate is clear/ }).check();
  await expect(preflight).toBeDisabled();
  await review.getByRole('checkbox', { name: /mapped trays and materials/ }).check();
  await expect(start).toBeDisabled();
  const checked = resumed.waitForResponse(r => isRequest(`/print-intents/${id}/preflight`, 'POST')(r.request()));
  await preflight.click();
  const preflightResult = await checked;
  expect(preflightResult.status()).toBe(200);
  expect(await preflightResult.json()).toMatchObject({ ready: true, findings: [] });
  await expect(review.getByText('Ready for explicit start', { exact: false })).toBeVisible();
  await visualEvidence(resumed, info, 'simulator-preflight', [{ name: 'Start simulated print', locator: start, interactive: true }]);

  const submitPath = `${API}/print-intents/${id}/submit`;
  const isSubmit = isRequest(`/print-intents/${id}/submit`, 'POST');
  const origin = new URL(resumed.url()).origin;
  const at = (path: string) => (url: URL) => url.origin === origin && url.pathname === path;
  const receipts: { status: number; attempt: Attempt; body: string; key: string }[] = [];
  let submissions = 0;
  let ledgerHidden = false;
  resumed.on('request', request => { if (isSubmit(request)) ++submissions; });
  await resumed.route(at(`${API}${devicePath(printer)}/history`), async route => {
    if (ledgerHidden) await route.abort('connectionreset');
    else await route.fallback();
  });
  await resumed.route(at(submitPath), async route => {
    if (!isSubmit(route.request())) return route.fallback();
    // The loopback simulator really accepts the request. Only the browser's HTTP receipt is lost.
    ledgerHidden = true;
    try {
      const response = await route.fetch({ maxRedirects: 0, maxRetries: 0, timeout: 5_000 });
      receipts.push({ status: response.status(), attempt: await response.json() as Attempt,
        body: route.request().postData()!, key: route.request().headers()['idempotency-key'] });
    } finally {
      await route.abort('connectionreset');
    }
  }, { times: 1 });
  const receiptDropped = resumed.waitForEvent('requestfailed', { predicate: isSubmit });
  await start.dblclick();
  await receiptDropped;
  expect(receipts).toHaveLength(1);
  const [{ status, attempt, body, key }] = receipts;
  expect(status).toBe(202);
  expect(attempt.id).toBeTruthy();
  expect(key).toBeTruthy();
  const receipt = region(resumed, 'Request receipt');
  const receiptKey = `studio.printer-receipt.v1.${printer.id}`;
  await expect(receipt.getByRole('heading', { name: 'Request receipt not confirmed' })).toBeVisible();
  await resumed.reload();
  await expect(receipt.getByRole('heading', { name: 'Request receipt not confirmed' })).toBeVisible();
  const stored = await resumed.evaluate(key => JSON.parse(localStorage.getItem(key) || 'null'), receiptKey);
  expect(stored).toEqual({ kind: 'start', key, intentId: id, waitUntil: expect.any(Number) });
  expect(submissions).toBe(1);
  ledgerHidden = false;
  await receipt.getByRole('button', { name: 'Refresh ledger' }).click();
  await expect(receipt).toHaveCount(0);
  expect(submissions).toBe(1);

  // Send deliberate test-only duplicate requests to check server deduplication separately.
  const retries = await resumed.evaluate(async ({ path, body, key }) => Promise.all([1, 2].map(async () => {
    const reply = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json', 'Idempotency-Key': key }, body });
    return { status: reply.status, id: (await reply.json()).id };
  })), { path: submitPath, body, key });
  expect(submissions).toBe(3);
  expect(retries).toEqual([{ status: 202, id: attempt.id }, { status: 202, id: attempt.id }]);

  const ledger = region(resumed, 'Local print history');
  await expect(ledger.getByText('Matched local attempt', { exact: true })).toBeVisible();
  await expect(region(resumed, 'Printer observation').getByText('Printing', { exact: true })).toBeVisible();
  const history = await readJson<Ledger>(resumed, `${devicePath(printer)}/history`);
  expect(history.attempts).toMatchObject([{ id: attempt.id, intentId: id, commandOutcome: 'ACKNOWLEDGED', observedExecution: 'PRINTING' }]);
  expect(history.items).toMatchObject([{ attemptId: attempt.id, external: false, observedExecution: 'PRINTING' }]);
  await resumed.reload();
  await expect(region(resumed, 'Local print history').getByText('Matched local attempt', { exact: true })).toBeVisible();
  expect((await readJson<Ledger>(resumed, `${devicePath(printer)}/history`)).attempts.map(item => item.id)).toEqual([attempt.id]);

  await test.step('T16/T31: reject Stop after a same-job execution change', async () => {
    expect(origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
    const path = devicePath(printer);
    const historyPath = `${path}/history` as const;
    const actionPath = `${path}/job-actions` as const;
    const readDevice = () => readJson<FixturePrinter & { status: { job: { id: string } | null } }>(resumed, path);
    const readLedger = () => readJson<Ledger & { actions: Array<{ id: string }> }>(resumed, historyPath);
    const initial = await readDevice();
    const jobId = initial.status.job?.id;
    expect(jobId).toBeTruthy();
    const target = (execution: string) => ({ id: printer.id, adapter: 'simulator', identity: { serial: printer.identity.serial, verified: true },
      status: { fresh: true, execution, job: { id: jobId, attemptId: attempt.id, execution, confidence: 'verified' } } });
    expect(initial).toMatchObject(target('PRINTING'));
    expect((await readLedger()).actions).toEqual([]);

    const observation = region(resumed, 'Printer observation');
    const controls = region(resumed, 'Job controls');
    const stop = controls.getByRole('button', { name: 'Stop', exact: true });
    const confirmation = controls.locator('.printer-confirm');
    const requestStop = controls.getByRole('button', { name: 'Request stop', exact: true });
    const isControl = isRequest(actionPath, 'POST');
    let controlPosts = 0;
    resumed.on('request', request => { if (isControl(request)) ++controlPosts; });
    async function reviewStop(execution: 'Printing' | 'Paused') {
      await stop.click();
      await expect(confirmation).toContainText('Stop this job?');
      await expect(confirmation).toContainText(`${jobId} · ${execution}`);
    }
    async function confirmStop(expectedExecution: 'PRINTING' | 'PAUSED') {
      const [response] = await Promise.all([
        resumed.waitForResponse(r => isControl(r.request())), requestStop.click(),
      ]);
      expect(response.request().postDataJSON()).toEqual({ action: 'stop', jobId, expectedExecution });
      return response;
    }

    // Keep only the tab's cached control inputs: queue/history can briefly report an in-flight Pause.
    // Neither the browser's control POST nor the independent client's requests are intercepted.
    const reads = new Set([path, `${path}/queue`, historyPath].map(p => API + p));
    const isControlRead = (url: URL) => url.origin === origin && reads.has(url.pathname);
    let releaseReads!: () => void;
    const held = new Promise<void>(resolve => { releaseReads = resolve; });
    const holdRead = async (route: Route) => {
      if (route.request().method() === 'GET') await held;
      await route.fallback();
    };
    const fixture = await request.newContext({ baseURL: origin, extraHTTPHeaders: { Origin: origin }, maxRedirects: 0, timeout: 5_000 });
    let pauseId: string;
    try {
      await expect(await fixture.post(`${API}/auth/login`, { data: owner })).toBeOK();
      await expect(stop).toBeEnabled();
      await resumed.route(isControlRead, holdRead);
      await reviewStop('Printing');
      const pause = { action: 'pause', jobId, expectedExecution: 'PRINTING' };
      const paused = await fixture.post(API + actionPath, { data: pause, headers: { 'Idempotency-Key': crypto.randomUUID() } });
      expect(paused.status(), await paused.text()).toBe(202);
      pauseId = (await paused.json() as { id: string }).id;
      expect(pauseId).toBeTruthy();
      const pauseAction = { id: pauseId, ...pause, commandOutcome: 'ACKNOWLEDGED', observedEffect: 'PAUSED' };
      await expect.poll(readLedger, { timeout: 5_000, message: 'The independent Pause settled before stale Stop admission' })
        .toMatchObject({ actions: [pauseAction] });
      expect(await readDevice()).toMatchObject(target('PAUSED'));
      await expect(confirmation).toContainText(`${jobId} · Printing`);
      expect(controlPosts).toBe(0);

      const refused = await confirmStop('PRINTING');
      expect(refused.status()).toBe(409);
      expect(await refused.json()).toMatchObject({ code: 'PRINTER_TARGET_CHANGED' });
      expect(controlPosts).toBe(1);
      expect((await readLedger()).actions).toMatchObject([pauseAction]);
      expect(await readDevice()).toMatchObject(target('PAUSED'));
    } finally {
      releaseReads();
      await Promise.all([resumed.unroute(isControlRead, holdRead), fixture.dispose()]);
    }

    await expect(resumed.getByRole('alert').filter({ hasText: 'PRINTER_TARGET_CHANGED' })).toBeVisible();
    await expect(receipt).toHaveCount(0);
    expect(await resumed.evaluate(key => localStorage.getItem(key), receiptKey)).toBeNull();
    await expect(observation.getByText('Paused', { exact: true })).toBeVisible();
    await expect(observation.getByText('Identity verified', { exact: true })).toBeVisible();
    await expect(requestStop).toHaveCount(0);
    await reviewStop('Paused');
    expect(controlPosts).toBe(1);
    const stopped = await confirmStop('PAUSED');
    expect(stopped.status(), await stopped.text()).toBe(202);
    const { id: stopId } = await stopped.json() as { id: string };
    expect(stopId).toBeTruthy();
    expect(stopId).not.toBe(pauseId);
    await expect.poll(readLedger).toMatchObject({
      actions: [{ id: stopId, action: 'stop', jobId, expectedExecution: 'PAUSED', commandOutcome: 'ACKNOWLEDGED', observedEffect: 'CANCELLED' }, { id: pauseId }],
      attempts: [{ id: attempt.id, intentId: id, observedExecution: 'CANCELLED' }],
      items: [{ jobId, attemptId: attempt.id, external: false, observedExecution: 'CANCELLED' }],
    });
    await expect(observation.getByText('Cancelled', { exact: true })).toBeVisible();
    await expect(receipt).toHaveCount(0);
    expect(controlPosts).toBe(2);
    expect(submissions).toBe(3);
  });
}
