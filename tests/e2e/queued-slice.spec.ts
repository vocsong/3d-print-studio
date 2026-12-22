import { createHash } from 'node:crypto';
import type { Route } from '@playwright/test';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { setupSimulator } from './support/printer';
import { libraryImport, navigate, visualEvidence } from './support/ui';

type Intent = { id: string; fingerprint: string; retryOf: string | null; prepared: {
  projectRevision: number; sliceArtifactId: string; assetId: string; artifactSha256: string;
  mapping: Array<{ inventoryRevision: number; amsUnitId: string; trayId: string; material: string }>;
} };
type Queue = { version: number; items: Intent[]; autoStart: boolean };
type Device = { readiness: { revision: number }; inventory: { revision: number; trays: unknown[]; complete: boolean } };
const acknowledge = { plateClear: true, materialsChecked: true };
const hash = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');

test('T12: reopen the exact queued slice after AMS revision drift without another slice or approval', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Queued review fixture');
  const { original, decoy } = await studio.seedQueuedSlices(project);
  expect(original.revision).toBe(1);
  expect(decoy.revision).toBe(2);
  const projectPath = `/projects/${project}` as const;
  expect(await readJson(page, projectPath)).toMatchObject({ currentRevision: 2 });
  const history = await readJson<Array<{ id: string }>>(page, '/jobs?view=history');
  expect(history).toHaveLength(100);
  expect(history.some(job => job.id === original.id)).toBe(false);
  await navigate(page, 'Printer');
  const printer = await setupSimulator(page);
  const devicePath = `/printers/${printer.id}` as const;
  const queuePath = `${devicePath}/queue` as const;
  const printHistory = `${devicePath}/history` as const;
  const oldDevice = await readJson<Device>(page, devicePath);
  const create = '/print-intents';
  const origin = { Origin: studio.origin };
  const trayB = { amsUnitId: 'sim-ams', trayId: 'tray-B', material: 'PLA' };
  async function enqueue(sliceId: string): Promise<Intent> {
    const response = await page.request.post(API + create, { headers: origin, data: { printerId: printer.id, sliceArtifactId: sliceId,
      mapping: [{ ...trayB, projectFilamentId: 'fixture-pla', inventoryRevision: oldDevice.inventory.revision }] } });
    expect(response.status()).toBe(201);
    return response.json();
  }
  const old = await enqueue(original.id);
  const other = await enqueue(decoy.id);
  const oldPath = `${create}/${old.id}` as const;
  const originalRead = `${oldPath}/slice` as const;
  const otherRead = `${create}/${other.id}/slice` as const;
  const readAsset = (id: string) => `${API}/assets/${id}`;
  const queue = page.getByRole('region', { name: 'Print queue', exact: true });
  const review = page.getByRole('region', { name: 'Queued print preflight', exact: true });
  const saved = page.getByRole('region', { name: 'Saved queued slice', exact: true });
  const choose = (revision: number) => queue.getByRole('listitem').filter({ hasText: `revision ${revision}` })
    .getByRole('button', { name: 'Review', exact: true }).click();
  const open = review.getByRole('button', { name: 'Review saved slice', exact: true });
  const close = saved.getByRole('button', { name: 'Close saved slice', exact: true });
  const plot = saved.getByRole('img', { name: /^XY toolpaths/ });
  const next = saved.getByRole('button', { name: 'Review current AMS mapping', exact: true });
  const run = review.getByRole('button', { name: 'Run preflight', exact: true });
  const start = review.getByRole('button', { name: 'Start simulated print', exact: true });
  const plate = review.getByRole('checkbox', { name: /build plate is clear/ });
  const materials = review.getByRole('checkbox', { name: /mapped trays and materials/ });
  await choose(1);
  await plate.check(); await materials.check(); await run.click();
  await expect(start).toBeEnabled();

  // A real manual-facts update increments the revision without changing the compatible observed tray.
  // The backend companion tests independently change the actual simulator spool key.
  const changed = await page.request.put(`${API}${devicePath}/readiness`, { headers: origin, data: { physicallyChecked: true,
    expectedRevision: oldDevice.readiness.revision, inventoryRevision: oldDevice.inventory.revision,
    spools: [{ ...trayB, remainingGramsEstimate: 245 }] } });
  await expect(changed).toBeOK();
  const current = await changed.json() as Device;
  expect(current.inventory).toEqual({ ...oldDevice.inventory, revision: oldDevice.inventory.revision + 1 });
  const stale = await page.request.post(`${API}${oldPath}/preflight`, { headers: origin, data: acknowledge });
  await expect(stale).toBeOK();
  expect(await stale.json()).toMatchObject({ ready: false, intentFingerprint: old.fingerprint, preflightToken: null,
    findings: [{ code: 'INVENTORY_CHANGED' }] });
  await page.getByRole('button', { name: 'Refresh status', exact: true }).click();
  await expect(review.getByText('The AMS revision changed.', { exact: false })).toBeVisible();
  await expect(start).toBeDisabled();
  await expect(plate).not.toBeChecked();
  await page.reload();
  await choose(1);
  await expect(start).toBeDisabled();
  const before = await readJson<Queue>(page, queuePath);
  expect(before.items.map(row => row.id)).toEqual([old.id, other.id]);
  const reads: string[] = [], writes: string[] = [], blocked: string[] = [];
  let allow = '';
  let holdCreation: ((route: Route) => Promise<void>) | undefined;
  page.on('request', req => {
    const { origin: requestOrigin, pathname } = new URL(req.url());
    if (requestOrigin === studio.origin && req.method() === 'GET' && pathname.startsWith(`${API}/`)
      && (pathname.startsWith(`${API}/assets/`) || pathname.startsWith(`${API}/jobs`) || pathname.endsWith('/slice'))) reads.push(pathname);
  });
  await page.route(`${studio.origin}${API}/**`, route => {
    const req = route.request(), path = new URL(req.url()).pathname;
    if (req.method() === 'GET') return route.fallback();
    const request = `${req.method()} ${path}`;
    writes.push(request);
    if (allow === request) {
      allow = '';
      return holdCreation && path === `${API}${create}` ? holdCreation(route) : route.fallback();
    }
    blocked.push(request);
    return route.abort('blockedbyclient');
  });

  // A well-formed but wrong slice under the original envelope never supplies a preview asset.
  await page.route(`${studio.origin}${API}${originalRead}`, async route => {
    const response = await route.fetch({ maxRetries: 0 });
    await route.fulfill({ response, json: { ...await response.json(), slice: decoy } });
  });
  await open.click();
  await expect(saved.getByRole('alert')).toHaveText('The saved slice did not match this queued intent.');
  await expect(plot).toHaveCount(0);
  await expect(next).toHaveCount(0);
  expect([...new Set(reads)]).toEqual([`${API}${originalRead}`]);
  await close.click();
  await page.unroute(`${studio.origin}${API}${originalRead}`);

  // Switching while a valid response is held prevents the old preview from filling the new panel.
  let release!: () => void;
  let delivered!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  const finished = new Promise<void>(resolve => { delivered = resolve; });
  await page.route(`${studio.origin}${API}${originalRead}`, async route => {
    try {
      const response = await route.fetch({ maxRetries: 0 });
      await hold;
      await route.fulfill({ response }).catch(() => undefined); // the read may already be aborted
    } finally { delivered(); }
  });
  try {
    await Promise.all([page.waitForRequest(isRequest(originalRead, 'GET')), open.click()]);
    await expect(saved.getByText('Opening the exact saved slice…')).toBeVisible();
    await choose(2);
    await expect(saved).toHaveCount(0);
    await Promise.all([page.waitForResponse(r => isRequest(otherRead, 'GET')(r.request())), open.click()]);
    await expect(plot).toBeVisible();
  } finally { release(); }
  await finished;
  await expect(saved.getByText('PLATE 1 · R2', { exact: true })).toBeVisible();
  expect(reads).not.toContain(readAsset(original.previewAssetId));
  await page.unroute(`${studio.origin}${API}${originalRead}`);

  // Corrupt only preview delivery, not the receipt or the actual saved artifact.
  await page.route(`${studio.origin}${readAsset(original.previewAssetId)}`, async route => {
    const response = await route.fetch({ maxRetries: 0 });
    const body = await response.text();
    const changedBytes = body.replace('[40,40,0.2,', '[41,40,0.2,');
    expect(changedBytes).not.toBe(body);
    expect(changedBytes.length).toBe(body.length);
    await route.fulfill({ response, body: changedBytes });
  });
  await choose(1); await open.click();
  await expect(saved.getByRole('alert')).toContainText('The saved toolpath preview does not match this slice.');
  await expect(plot).toHaveCount(0);
  await expect(next).toBeDisabled();
  await expect(saved.getByRole('region', { name: 'Sliced file review' })).toHaveCount(0);
  await close.click();
  await page.unroute(`${studio.origin}${readAsset(original.previewAssetId)}`);

  // Hash the real server response before forwarding it unchanged. Chromium can render the
  // preview while Playwright's later Network.getResponseBody call no longer has its bytes.
  let previewHash: string | undefined;
  await page.route(`${studio.origin}${readAsset(original.previewAssetId)}`, async route => {
    const response = await route.fetch({ maxRetries: 0 });
    previewHash = hash(await response.body());
    await route.fulfill({ response });
  }, { times: 1 });
  await open.click();
  await expect(plot).toBeVisible();
  expect(previewHash).toBe(original.provenance.previewSha256);
  await expect(saved.getByText('PLATE 1 · R1', { exact: true })).toBeVisible();
  await expect(saved.getByRole('link', { name: 'Download sliced archive' })).toHaveAttribute('href', readAsset(original.assetId));
  await visualEvidence(page, info, 'queued-slice-review', [{ name: 'Exact saved slice', locator: plot },
    { name: 'Review current AMS mapping', locator: next, interactive: true }]);
  await next.click();
  const mapped = saved.getByRole('region', { name: 'Sliced file review' });
  const tray = mapped.getByRole('combobox', { name: /^Filament 1 · PLA/ });
  const queueIt = mapped.getByRole('button', { name: 'Prepare & add to queue' });
  await expect(tray).toHaveValue('');
  await expect(queueIt).toBeDisabled();
  await expect(mapped.getByText(original.artifactSha256, { exact: true })).toBeVisible();
  expect(writes).toEqual([]);
  expect(await readJson(page, queuePath)).toEqual(before);
  expect(await readJson(page, oldPath)).toEqual(old);
  expect(await readJson(page, printHistory)).toMatchObject({ attempts: [], actions: [], items: [] });
  expect(reads.some(path => path.startsWith(`${API}/jobs`))).toBe(false);

  // Hold one real successful enqueue reply and select a different intent before it reaches the tab.
  let sent!: () => void;
  let deliverCreation!: () => void;
  const durable = new Promise<void>(resolve => { sent = resolve; });
  const reply = new Promise<void>(resolve => { deliverCreation = resolve; });
  holdCreation = async route => {
    const response = await route.fetch({ maxRetries: 0 });
    sent();
    await reply;
    await route.fulfill({ response });
  };
  await tray.selectOption({ label: 'AMS sim-ams · Tray tray-B · PLA' });
  allow = `POST ${API}${create}`;
  const pendingCreation = page.waitForResponse(r => isRequest(create, 'POST')(r.request()));
  const decoyReview = queue.getByRole('listitem').filter({ hasText: 'revision 2' }).getByRole('button', { name: 'Review', exact: true });
  try {
    await queueIt.click();
    await durable;
    await decoyReview.click();
    await expect(saved).toHaveCount(0);
  } finally { deliverCreation(); }
  const created = await pendingCreation;
  expect(created.status()).toBe(201);
  expect(created.request().postDataJSON()).toEqual({ printerId: printer.id, sliceArtifactId: original.id,
    mapping: [{ ...trayB, projectFilamentId: 'fixture-pla', inventoryRevision: current.inventory.revision }], options: { useAms: true },
    fromQueueReview: { intentId: old.id, intentFingerprint: old.fingerprint, previewAssetId: original.previewAssetId,
      previewSha256: original.provenance.previewSha256 } });
  const fresh = await created.json() as Intent;
  expect(fresh.id).not.toBe(old.id);
  expect(fresh.fingerprint).not.toBe(old.fingerprint);
  expect(fresh).toMatchObject({ retryOf: null, prepared: { projectRevision: 1, sliceArtifactId: original.id,
    assetId: original.assetId, artifactSha256: original.artifactSha256 } });
  const freshRow = queue.getByRole('listitem').filter({ hasText: '3. Plate 1 · revision 1' });
  await expect(freshRow).toBeVisible();
  await expect(decoyReview).toHaveAttribute('aria-pressed', 'true');
  await freshRow.getByRole('button', { name: 'Review', exact: true }).click();
  await expect(plate).not.toBeChecked(); await expect(materials).not.toBeChecked();
  await expect(run).toBeDisabled(); await expect(start).toBeDisabled();
  await plate.check(); await materials.check();
  const preflightPath = `/print-intents/${fresh.id}/preflight` as const;
  allow = `POST ${API}${preflightPath}`;
  const [checked] = await Promise.all([page.waitForResponse(r => isRequest(preflightPath, 'POST')(r.request())), run.click()]);
  expect(await checked.json()).toMatchObject({ ready: true, intentFingerprint: fresh.fingerprint, findings: [] });
  await expect(start).toBeEnabled(); // deliberately never click Start
  expect(writes).toEqual([`POST ${API}${create}`, `POST ${API}${preflightPath}`]);
  expect(blocked).toEqual([]);
  const after = await readJson<Queue>(page, queuePath);
  expect(after.items).toEqual([...before.items, fresh]);
  expect(after.version).toBe(before.version + 1);
  expect(after.autoStart).toBe(false);
  expect(await readJson(page, printHistory)).toMatchObject({ attempts: [], actions: [], items: [] });
  expect(await readJson(page, '/jobs?view=history')).toEqual(history);
  expect(await readJson(page, projectPath)).toMatchObject({ currentRevision: 2 });
});
