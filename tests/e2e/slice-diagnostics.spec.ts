import type { Locator, Request } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { compactSlice, historyJobsPath, routeHistoryJobs, routeJobDetails } from './support/history';
import { API, bootstrap, expect, isRequest, test } from './support/studio';
import { previewBytes, previewFixture } from './support/toolpath';

type Job = components['schemas']['Job'];
const engine = { id: 'bambu', version: '02.09.01.70', variant: 'bambu-win-x64-02.09.01.70',
  recipe: 'bambu-win-p2s-3mf-v1', runner: 'windows-appcontainer-v1' };
const run = { classifier: 'bambu-win-diagnostics-v1', exitCode: 0, visibleWindow: false };
const warningCode = 'profile_default_color';
const rawLog = '[warning] SYNTHETIC_SLICER_LOG_CANARY';
const classified = { ...run, stdout: rawLog, warnings: [warningCode, 'shutdown_tool_sentinel', 'unused_support_default'] };
const warningMessages = [
  'No input filament colours reported; profile default used.',
  'The slicer reported a tool marker in the saved shutdown routine.',
  'The slicer reported organic as the default tree support style.',
];
const empty = 'No classified warnings recorded.';
const unavailable = 'Saved diagnostics unavailable.';
const regionName = 'Saved slicer diagnostics';

const saved = previewBytes();
const previewWithDecoy = previewBytes({ ...previewFixture, diagnostics: classified, stdout: rawLog });
// The tampered body decodes to identical JSON, but its bytes do not match the receipt digest.
const tamperedBody = `${saved.body}\n`;

function completed(id: string, diagnostics?: unknown, receiptEngine = engine, previewSha256 = saved.sha256) {
  return { id, kind: 'slice', state: 'completed', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:01:00Z',
    attempts: 1, cancelRequested: false, error: null,
    result: { id, projectId: 'fixture-project', revision: 1, projectPlate: id, plate: 1,
      assetId: `archive-${id}`, previewAssetId: `paths-${id}`, artifactSha256: 'b'.repeat(64), filename: `${id}.gcode.3mf`,
      profile: { id: 'fixture-preset', label: 'Fixture CLI preset', profileHash: 'a'.repeat(64),
        engine: engine.id, variant: engine.variant },
      engine: receiptEngine, provenance: { previewSha256 },
      ...(diagnostics === undefined ? {} : { diagnostics }),
      filaments: [{ projectFilamentId: 'slot-1', material: 'PLA', used: true, index: 0 },
        { projectFilamentId: 'slot-2', material: 'PETG', used: true, index: 1 }],
      summary: { layerCount: previewFixture.layers.length, envelopeMm: [256, 256, 256], estimatedSeconds: 3599,
        estimatedGrams: 2, filaments: [{ filamentId: 1, material: 'PLA' }, { filamentId: 2, material: 'PETG' }] } },
  } satisfies Job;
}

function holdPreview() {
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  return { pending, release };
}

test('History shows only classified slicer diagnostics for the selected, byte-verified preview', async ({ page, studio, isMobile }) => {
  await bootstrap(page, studio);
  await expect(page.getByText('No projects found', { exact: true })).toBeVisible();

  const warned = completed('with-warning', classified);
  const clean = completed('valid-empty', { ...run, warnings: [] });
  const missing = completed('missing-root', undefined, engine, previewWithDecoy.sha256);
  // A matching classifier and warning in provenance or even a verified preview cannot replace result.diagnostics.
  const wrongSource = { ...missing, result: { ...missing.result,
    provenance: { ...missing.result.provenance, diagnostics: classified, stdout: rawLog } } };
  const outcomes = [
    { job: warned, message: warningMessages },
    { job: clean, message: empty },
    { job: completed('wrong-recipe', classified, { ...engine, recipe: 'unfamiliar-recipe' }), message: unavailable },
    { job: completed('wrong-runner', classified, { ...engine, runner: 'legacy' }), message: unavailable },
    { job: completed('wrong-classifier', { ...classified, classifier: 'bambu-win-diagnostics-v2' }), message: unavailable },
    { job: completed('unknown-code', { ...run, warnings: [warningCode, 'cli_mode'] }), message: unavailable },
    { job: completed('duplicate-codes', { ...run, warnings: [warningCode, warningCode] }), message: unavailable },
    { job: completed('raw-text', { ...run, warnings: [warningCode, rawLog], stdout: rawLog }), message: unavailable },
    { job: completed('nonzero-exit', { ...classified, exitCode: 1 }), message: unavailable },
    { job: completed('boolean-exit', { ...classified, exitCode: false }), message: unavailable },
    { job: completed('visible-window', { ...classified, visibleWindow: true }), message: unavailable },
    { job: wrongSource, message: unavailable },
    { job: completed('missing-list', run), message: unavailable },
    { job: completed('malformed-list', { ...run, warnings: warningCode }), message: unavailable },
  ];
  const tampered = completed('tampered-preview', classified);
  const details = [...outcomes.map(({ job }) => job), tampered];
  const compact = [tampered, ...details.slice(0, -1)].map(compactSlice);
  const gates = new Map([[warned.id, holdPreview()], [clean.id, holdPreview()]]);
  const apiUrl = (url: URL) => url.origin === studio.origin && (url.pathname === API || url.pathname.startsWith(`${API}/`));
  const requestKey = (request: Request) => {
    const { pathname, search } = new URL(request.url());
    return `${request.method()} ${pathname}${search}`;
  };
  const sessionReads = new Set([`GET ${API}/auth/session`, `GET ${API}/events`]);
  const listRead = `GET ${API}${historyJobsPath}`;
  const requests: string[] = [];
  page.on('request', request => {
    if (!apiUrl(new URL(request.url()))) return;
    const key = requestKey(request);
    if (!sessionReads.has(key) && key !== listRead) requests.push(key);
  });
  // Registered first so the specific fixture routes below take priority. No other API request reaches the service.
  await page.route(apiUrl, route => sessionReads.has(requestKey(route.request()))
    ? route.fallback() : route.abort('blockedbyclient'));
  await routeHistoryJobs(page, studio.origin, () => compact);
  await routeJobDetails(page, studio.origin, details);
  for (const { id, result } of details) {
    await page.route(`${studio.origin}${API}/assets/${result.previewAssetId}`, async route => {
      if (route.request().method() !== 'GET') return route.fallback();
      const gate = gates.get(id);
      if (gate) await gate.pending;
      const body = id === tampered.id ? tamperedBody : id === missing.id ? previewWithDecoy.body : saved.body;
      return route.fulfill({ contentType: 'application/json', body });
    });
  }

  const main = page.getByRole('main');
  const region = main.getByRole('region', { name: regionName, exact: true });
  const plot = main.getByRole('img', { name: /^XY toolpaths,/ });
  const proceed = main.getByRole('button', { name: 'Review printer and AMS' });
  const reviewButton = { name: 'Review toolpaths', exact: true };
  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  const selectReceipt = async (job: ReturnType<typeof completed>) => {
    // Anchor the button to its own job row, not an index that a History poll could change.
    const row = main.locator('.history-job').filter({ has: page.getByRole('link', { name: `Download ${job.result.filename}`, exact: true }) });
    await expect(row).toHaveCount(1);
    await Promise.all([page.waitForRequest(isRequest(`/assets/${job.result.previewAssetId}`, 'GET')),
      activate(row.getByRole('button', reviewButton))]);
    await expect(main.getByText(`PLATE ${job.result.projectPlate} · R${job.result.revision}`, { exact: true })).toBeVisible();
  };
  const expectDiagnostics = async (message?: string | string[]) => {
    if (Array.isArray(message)) {
      await expect(region.getByRole('listitem')).toHaveText(message);
    } else if (message) {
      await expect(region.getByText(message, { exact: true })).toBeVisible();
      await expect(region.getByRole('listitem')).toHaveCount(0);
    } else await expect(region).toHaveCount(0);
    if (!Array.isArray(message)) {
      for (const warning of warningMessages) await expect(main.getByText(warning, { exact: true })).toHaveCount(0);
    }
    await expect(main).not.toContainText(/SYNTHETIC_SLICER_LOG_CANARY|profile_default_color|shutdown_tool_sentinel|unused_support_default/);
  };

  const [list] = await Promise.all([page.waitForRequest(isRequest('/jobs', 'GET')), page.goto('/#/history')]);
  expect(list.url()).toBe(`${studio.origin}${API}${historyJobsPath}`);
  await expect(main.getByRole('button', reviewButton)).toHaveCount(compact.length);
  await expectDiagnostics();
  expect(requests, 'History does not prefetch job details or previews').toEqual([]);

  for (const { job, message } of outcomes) {
    await test.step(`Review ${job.id}`, async () => {
      const gate = gates.get(job.id);
      try {
        await selectReceipt(job);
        if (gate) {
          await expect(main.getByText('Verifying the saved toolpath preview…', { exact: true })).toBeVisible();
          await expect(plot).toHaveCount(0);
          await expectDiagnostics();
        }
      } finally {
        gate?.release();
      }
      await expect(plot).toBeVisible();
      await expect(proceed).toBeEnabled();
      await expectDiagnostics(message);
    });
  }

  await test.step('Reject changed bytes despite a valid warning receipt', async () => {
    await selectReceipt(tampered);
    await expect(main.getByRole('alert')).toContainText('The saved toolpath preview does not match this slice');
    await expect(plot).toHaveCount(0);
    await expect(proceed).toBeDisabled();
    await expectDiagnostics();
  });
  expect(requests, 'One detail and one preview GET per selection; no other API reads or mutations').toEqual(
    details.flatMap(({ id, result }) => [`GET ${API}/jobs/${id}`, `GET ${API}/assets/${result.previewAssetId}`]));
});
