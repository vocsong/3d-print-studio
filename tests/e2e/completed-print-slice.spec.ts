import { createHash } from 'node:crypto';
import type { Page, Request, Route } from '@playwright/test';
import { API, expect, test, type SeededSlice } from './support/studio';
import { previewBytes, previewFixture } from './support/toolpath';

const id = (n: number) => n.toString(16).padStart(32, '0');
const sha256 = (bytes: string | Buffer) => createHash('sha256').update(bytes).digest('hex');
const printerId = id(1);
const completed = 'COMPLETED_REPORTED' as const;
const timestamp = '2026-01-01T00:00:00Z';
const saved = previewBytes();
const otherPreview = previewBytes({ ...previewFixture, legend: ['Travel', 'Inner wall', 'Sparse infill'] });

function receipt(n: number, revision = 1, preview = saved, printer = printerId) {
  const artifactSha256 = sha256(`synthetic archive ${n}`);
  const engine = { id: 'bambu', version: 'e2e-synthetic', variant: 'e2e-synthetic' };
  const slice: SeededSlice = {
    id: id(n + 100), projectId: id(2), revision, assetId: id(n + 200), previewAssetId: id(n + 300), artifactSha256,
    projectPlate: '1', plate: 1, filename: `synthetic-r${revision}.gcode.3mf`, internalPath: 'Metadata/plate_1.gcode',
    scope: 'local-slice-review', sliceFingerprint: sha256(`slice ${n}`),
    provenance: { schemaVersion: 1, synthetic: true, artifactSha256, previewSha256: preview.sha256 },
    engine, profile: { id: 'fixture-preset', label: 'Synthetic preset', engine: engine.id, variant: engine.variant,
      material: 'PLA', nozzleMm: 0.4, plateType: 'textured_plate', layerHeightMm: 0.2, profileHash: sha256('fixture preset') },
    filaments: ['PLA', 'PETG'].map((material, index) => ({ projectFilamentId: `slot-${index + 1}`, material, index, used: true, color: '#d8ddd9' })),
    summary: { plate: 1, layerCount: previewFixture.layers.length, segmentCount: previewFixture.segmentCount,
      envelopeMm: [256, 256, 256], boundsMm: { min: [118, 118, 0.2], max: [172, 118, 0.4] },
      estimatedSeconds: 120, estimatedGrams: 2, usedFilaments: [1, 2],
      filaments: [{ filamentId: 1, material: 'PLA' }, { filamentId: 2, material: 'PETG' }] },
    diagnostics: {},
  };
  return { printerId: printer, jobId: id(n), attemptId: id(n + 400), intentId: id(n + 500),
    intentFingerprint: sha256(`intent ${n}`), observedExecution: completed, slice };
}

type Target = Pick<ReturnType<typeof receipt>, 'printerId' | 'jobId'>;
const bookmark = (target: Target) => `/#/printer/${target.printerId}/history/${target.jobId}`;
const receiptPath = (target: Target) => `/printers/${target.printerId}/history/${target.jobId}/slice`;
const previewPath = (slice: SeededSlice) => `/assets/${slice.previewAssetId}`;
const main = (page: Page) => page.getByRole('main');
const plot = (page: Page) => main(page).getByRole('img', { name: /^XY toolpaths/ });
const revisionChip = (page: Page, revision: number, plate = '1') => main(page).getByText(`PLATE ${plate} · R${revision}`, { exact: true });

type Reply = (route: Route) => Promise<void>;
const json = (value: unknown, status = 200): Reply => route => route.fulfill({ json: value, status });
const bytes = (body: string): Reply => route => route.fulfill({ contentType: 'application/json', body });

async function interceptApi(page: Page, origin: string, reads: Map<string, Reply>) {
  const blocked: string[] = [];
  // An authenticated shell without a login, credentials or owner data. Backend tests exercise actual HTTP authorization and integrity.
  reads.set('/auth/session', json({ authenticated: true, setupRequired: false, canSetup: false }));
  reads.set('/events', route => route.fulfill({ status: 204 }));
  await page.route(url => url.origin === origin && (url.pathname === API || url.pathname.startsWith(`${API}/`)), route => {
    const { pathname, search } = new URL(route.request().url());
    const method = route.request().method();
    const reply = reads.get(pathname.slice(API.length) + search);
    if (method === 'GET' && reply) return reply(route);
    blocked.push(`${method} ${pathname}${search}`);
    return route.abort('blockedbyclient');
  });
  return { blocked, read: (path: string) => page.waitForResponse(`${origin}${API}${path}`, { timeout: 12_000 }) };
}

async function expectReadOnly(page: Page) {
  const action = /\b(?:preflight|remap|mapping|queue|print again|reprint|start)\b|^(?:Print|Review printer and AMS)$/i;
  await expect(main(page).getByRole('button', { name: action, includeHidden: true })).toHaveCount(0);
  await expect(main(page).getByRole('link', { name: action, includeHidden: true })).toHaveCount(0);
  await expect(main(page).getByRole('region', { name: /^(Printer observation|Local print history|Print queue|Queued print preflight|Sliced file review|Job controls)$/i })).toHaveCount(0);
}

async function expectPreview(page: Page, slice: SeededSlice, feature: string) {
  await expect(main(page).getByRole('heading', { name: 'Printed slice', exact: true })).toBeVisible();
  await expect(main(page).getByRole('heading', { name: 'Toolpath preview', exact: true })).toBeVisible();
  await expect(revisionChip(page, slice.revision, slice.projectPlate)).toBeVisible();
  await expect(plot(page)).toHaveAccessibleName(/^XY toolpaths, layer 1,/);
  await expect(plot(page)).toBeVisible();
  await expect(main(page).getByRole('checkbox', { name: feature, exact: true })).toBeChecked();
  await expectReadOnly(page);
}

test('C07: Local print history links only eligible rows and reloads the exact saved R1 read-only', async ({ page, studio }) => {
  const original = receipt(10);
  const row = { jobId: original.jobId, attemptId: original.attemptId, external: false, observedExecution: completed,
    matchedCompletion: true, firstSeenAt: timestamp, updatedAt: timestamp, userResult: null };
  // One row can look completed while still linked to an attempt that never matched completion.
  const ineligible = [{ ...row, jobId: id(11), external: true }, { ...row, jobId: id(12), attemptId: null },
    { ...row, jobId: id(13), observedExecution: 'FAILED' }, { ...row, jobId: id(14), matchedCompletion: false }];
  const unavailable = { ...row, printerId, jobId: id(15), attemptId: id(415) };
  const printer = { id: printerId, name: 'Offline history fixture', adapter: 'simulator', transportOwned: false, configurationRevision: 1,
    identity: { model: 'Synthetic printer', firmware: null, serial: 'fixture', verified: false, modelEvidence: 'simulator' },
    status: { connection: 'DISCONNECTED', observedAt: null, fresh: false, execution: 'UNKNOWN', progress: null, remainingMinutes: null,
      job: null, temperatures: { bedC: null, nozzleC: null }, freeBytes: null, health: { control: 'unknown', transfer: 'unknown', camera: 'unknown' }, issue: null },
    capabilities: { adapterVersion: 'fixture', features: {} }, inventory: { revision: 0, complete: false, trays: [] },
    readiness: { revision: 0, nozzleMm: null, nozzleSource: null, plateType: null, plateSource: null, spools: [] }, maintenance: null, restoreHold: null,
  };
  const device = `/printers/${printerId}`;
  const consoleReads = new Map<string, Reply>([
    ['/capabilities', json({ mode: 'development', simulator: true })], ['/printers', json({ items: [printer] })], [device, json(printer)],
    [`${device}/queue`, json({ version: 1, autoStart: false, holdReasons: [], items: [] })],
    [`${device}/history?limit=50`, json({ items: [...ineligible, unavailable, row], attempts: [], actions: [] })],
  ]);
  const reads = new Map(consoleReads);
  const api = await interceptApi(page, studio.origin, reads);
  await page.goto('/#/printer');

  const history = main(page).getByRole('region', { name: 'Local print history', exact: true });
  const jobRow = (jobId: string) => history.getByRole('article').filter({ has: page.getByText(jobId, { exact: true }) });
  const linkName = { name: 'Review printed slice', exact: true };
  await expect(history.getByRole('link', linkName)).toHaveCount(2);
  for (const { jobId } of ineligible) {
    await expect(jobRow(jobId)).toBeVisible();
    await expect(jobRow(jobId).getByRole('link', linkName)).toHaveCount(0);
  }
  const link = jobRow(original.jobId).getByRole('link', linkName);
  await expect(link).toHaveAttribute('href', bookmark(original).slice(1));
  expect(api.blocked, 'History does not read a receipt or preview before selection').toEqual([]);

  const reviewOnly = (reply: Reply): Reply => route => {
    // Once review starts, no printer, queue, ledger, current project or recents request is allowed.
    for (const path of consoleReads.keys()) reads.delete(path);
    return reply(route);
  };
  const unavailableMessage = 'No verified saved slice matches this completed print.';
  await test.step('an eligible history row cannot override the API refusal', async () => {
    const unavailableRead = receiptPath(unavailable);
    reads.set(unavailableRead, reviewOnly(json({ code: 'COMPLETED_SLICE_UNAVAILABLE', message: unavailableMessage }, 409)));
    const unavailableLink = jobRow(unavailable.jobId).getByRole('link', linkName);
    await expect(unavailableLink).toHaveAttribute('href', bookmark(unavailable).slice(1));
    const [detail] = await Promise.all([api.read(unavailableRead), unavailableLink.click()]);
    expect(detail.status()).toBe(409);
    await expect(main(page).getByRole('alert')).toContainText(unavailableMessage);
    await expect(plot(page)).toHaveCount(0);
    await expectReadOnly(page);
    reads.delete(unavailableRead);
  });
  for (const [path, reply] of consoleReads) reads.set(path, reply);
  await page.goBack();

  reads.set(receiptPath(original), reviewOnly(json(original)));
  const previewBody = Buffer.from(saved.body);
  expect(sha256(previewBody)).toBe(original.slice.provenance.previewSha256);
  reads.set(previewPath(original.slice), route => route.fulfill({ contentType: 'application/json', body: previewBody }));
  const open = async (navigate: () => Promise<unknown>) => {
    const [detail, preview] = await Promise.all([api.read(receiptPath(original)), api.read(previewPath(original.slice)), navigate()]);
    expect(detail.request().method()).toBe('GET');
    expect(detail.status()).toBe(200);
    expect(preview.status()).toBe(200);
    await expect(page).toHaveURL(studio.origin + bookmark(original));
    await expectPreview(page, original.slice, 'Outer wall');
  };
  await open(() => link.click());
  await main(page).getByRole('button', { name: 'Last layer', exact: true }).click();
  await expect(plot(page)).toHaveAccessibleName(/^XY toolpaths, layer 2,/);
  await open(() => page.reload());
  expect(api.blocked, 'Only exact receipt and preview GETs (plus shell bootstrap) on the review route').toEqual([]);
});

test('C07: direct printed-slice review ignores a late receipt and rejects mismatches', async ({ page, studio }) => {
  const original = receipt(10);
  const other = receipt(20, 2, otherPreview, id(3));
  const reads = new Map<string, Reply>([[receiptPath(other), json(other)], [previewPath(other.slice), bytes(otherPreview.body)]]);
  const api = await interceptApi(page, studio.origin, reads);
  let release!: () => void;
  let delivered!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  const finished = new Promise<void>(resolve => { delivered = resolve; });
  reads.set(receiptPath(original), async route => {
    try {
      await hold;
      await route.fulfill({ json: original }).catch(() => undefined); // navigation may abort the old GET
    } finally { delivered(); }
  });
  // Set only the hash so this tests supersession in the same running app, not a document reload.
  const switchTo = (target: Target) => page.evaluate(hash => { location.hash = hash; }, bookmark(target).slice(1));
  let oldRequest: Request;
  try {
    [oldRequest] = await Promise.all([
      page.waitForRequest(`${studio.origin}${API}${receiptPath(original)}`, { timeout: 12_000 }), page.goto(bookmark(original)),
    ]);
    expect(oldRequest.method()).toBe('GET');
    await expect(plot(page)).toHaveCount(0);
    const [detail] = await Promise.all([api.read(receiptPath(other)), switchTo(other)]);
    expect(detail.status()).toBe(200);
    await expectPreview(page, other.slice, 'Inner wall');
  } finally { release(); }
  await finished;
  await (await oldRequest.response())?.finished();
  await expectPreview(page, other.slice, 'Inner wall');
  await expect(revisionChip(page, 1)).toHaveCount(0);
  expect(api.blocked, 'The late R1 receipt never requests its preview').toEqual([]);

  reads.delete(receiptPath(original));
  reads.delete(receiptPath(other));
  reads.delete(previewPath(other.slice));
  const badScope = receipt(21), badJob = receipt(22), badPrinter = receipt(23), legacy = receipt(24);
  const alert = main(page).getByRole('alert');
  const expectWithheld = async () => {
    await expect(plot(page)).toHaveCount(0);
    await expect(main(page).getByRole('slider', { name: 'Layer', exact: true })).toHaveCount(0);
    await expect(revisionChip(page, 2)).toHaveCount(0);
    await expectReadOnly(page);
  };
  for (const [name, target, reply] of [
    ['wrong slice scope', badScope, { ...badScope, slice: { ...badScope.slice, scope: 'foreign-slice-review' } }],
    ['wrong job ID', badJob, { ...badJob, jobId: other.jobId }],
    ['wrong printer ID', badPrinter, { ...badPrinter, printerId: other.printerId }],
    ['legacy slice without a preview digest', legacy, { ...legacy, slice: { ...legacy.slice, provenance: undefined } }],
  ] as const) {
    await test.step(name, async () => {
      const path = receiptPath(target);
      reads.set(path, json(reply));
      const [detail] = await Promise.all([api.read(path), switchTo(target)]);
      expect(detail.status()).toBe(200);
      await expect(alert).toContainText('Saved slice details did not match this completed print.');
      await expectWithheld();
      reads.delete(path);
    });
  }
  await test.step('changed preview bytes under an otherwise valid receipt', async () => {
    const corrupt = receipt(25);
    const changed = saved.body.replace('[118,118,0.2,138,118,', '[118,118,0.2,137,118,');
    expect(changed).not.toBe(saved.body);
    expect(changed).toHaveLength(saved.body.length); // the shape is unchanged; only the digest differs
    reads.set(receiptPath(corrupt), json(corrupt));
    const path = previewPath(corrupt.slice);
    const previewBody = Buffer.from(changed);
    expect(sha256(previewBody)).not.toBe(corrupt.slice.provenance.previewSha256);
    reads.set(path, route => route.fulfill({ contentType: 'application/json', body: previewBody }));
    const [response] = await Promise.all([api.read(path), switchTo(corrupt)]);
    expect(response.status()).toBe(200);
    await expect(alert).toContainText('The saved toolpath preview does not match this slice.');
    await expectWithheld();
  });
  await test.step('malformed history link does not mount the printer console', async () => {
    await page.evaluate(({ printer, job }) => { location.hash = `#/printer/${printer}//history/${job}`; },
      { printer: original.printerId, job: original.jobId });
    await expect(main(page).getByText('This printed slice link is invalid.', { exact: true })).toBeVisible();
    await expectReadOnly(page);
  });
  await test.step('local plate label is not a URL segment', async () => {
    const target = receipt(27);
    const dotPlate = { ...target, slice: { ...target.slice, projectPlate: '..' } };
    reads.set(receiptPath(dotPlate), json(dotPlate));
    reads.set(previewPath(dotPlate.slice), bytes(saved.body));
    const [response] = await Promise.all([api.read(receiptPath(dotPlate)), switchTo(dotPlate)]);
    expect(response.status()).toBe(200);
    await expectPreview(page, dotPlate.slice, 'Outer wall');
  });
  expect(api.blocked, 'No asset load for unbound receipts, no fallback to recents and no writes').toEqual([]);
});
