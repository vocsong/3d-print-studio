import { join } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { navigate } from './support/ui';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type Revision = components['schemas']['RevisionEntry'];

// Analytic extrema of the radius-20, height-35 +Z cylinder based at (4, -3, 8),
// not bounds computed from the imported tessellation.
const bounds = [[-16, -23, 8], [24, 17, 43]];
const dimensions = [40, 40, 35];
const close = (n: number) => expect.closeTo(n, 4);
const coordinate = (n: number) => new RegExp(`(?<![\\d.−-])${String(n).replace('-', '[-−]')}(?!\\d|\\.\\d)`);

test('Measure reports placed B-rep bounds and withholds them after moving the solid', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const writes: string[] = [];
  page.on('request', request => {
    const { origin, pathname } = new URL(request.url());
    const method = request.method();
    if (origin === studio.origin && pathname.startsWith(`${API}/`) && !['GET', 'HEAD', 'OPTIONS'].includes(method)) {
      writes.push(`${method} ${pathname}`);
    }
  });

  const title = 'Solid bounds cylinder';
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Import model', exact: true }).click();
  const form = main.locator('form.upload');
  await form.getByLabel('Choose a model file').setInputFiles(join(__dirname, '../fixtures/solid-bounds-cylinder.step'));
  await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(main.getByRole('heading', { name: title, exact: true })).toBeVisible();
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const preview = isRequest(`${path}/operations/preview`, 'POST');
  const initial = await readJson<Project>(page, path);
  const history = await readJson<Revision[]>(page, `${path}/history`);
  expect(initial.scene.objects).toHaveLength(1);
  const [object] = initial.scene.objects;
  const [plate] = initial.scene.plates;
  const { objectId, geometryRevision, solidRevision, matrix } = object;
  expect(plate.objectIds).toEqual([objectId]);
  expect(object.kind).toBe('imported_solid');
  expect(geometryRevision).toMatch(/^[0-9a-f]{64}$/);
  expect(solidRevision).toMatch(/^[0-9a-f]{64}$/);
  const selections = [{ objectId, geometryRevision, kind: 'object', elementIds: [] }];

  await page.getByRole('button', { name: 'Measure', exact: true }).click();
  const measureBy = page.getByRole('combobox', { name: 'Measure by', exact: true });
  await measureBy.selectOption({ label: 'Solid bounds (B-rep)' });
  await expect(measureBy).toHaveValue('brepBounds');
  await page.getByRole('checkbox', { name: `Add ${object.name} to selection`, exact: true }).check();
  const [queued] = await Promise.all([
    page.waitForResponse(r => preview(r.request())),
    page.getByRole('button', { name: 'Measure selection', exact: true }).click(),
  ]);
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toEqual({
    commandId: expect.any(String), projectId, expectedRevision: initial.currentRevision, operation: 'measure', source: 'user',
    parameters: { mode: 'brepBounds', solidRevision }, selections,
  });
  const { id } = await queued.json() as Job;
  const receiptPath = `/jobs/${id}` as const;
  const result = page.getByRole('region', { name: 'Solid bounds result', exact: true });
  const applyEdit = page.getByRole('button', { name: 'Apply edit', exact: true });
  const dimensionText = /\b40\s*×\s*40\s*×\s*35\b/;
  async function expectReport() {
    await expect(result).toBeVisible({ timeout: 30_000 });
    await expect(result.getByText('B-rep · placed XYZ · mm (OCCT tolerance)', { exact: true })).toBeVisible();
    await expect(result.getByText(dimensionText)).toBeVisible();
    for (const n of bounds.flat()) await expect(result.getByText(coordinate(n)).first()).toBeVisible();
    await expect(applyEdit).toHaveCount(0);
    await expect(page.getByText('EDIT PREVIEW', { exact: true })).toHaveCount(0);
  }
  await expectReport();
  const finished = await readJson<Job>(page, receiptPath);
  expect(finished).toMatchObject({ kind: 'edit', state: 'completed', result: {
    previewId: id, projectId, baseRevision: initial.currentRevision, appliedRevision: null, stale: false,
  } });
  const measurements = finished.result?.measurements;
  expect(measurements).toEqual({ mode: 'brepBounds', method: 'occt-brep-optimal-v1', objects: [{
    objectId, plate: plate.id, geometryRevision, solidRevision, matrix, surface: 'brep', family: 'capped-cylinder',
    bounds: bounds.map(endpoint => endpoint.map(close)), dimensions: dimensions.map(close),
  }] });

  async function openSavedMeasurement() {
    await navigate(page, 'History');
    const link = page.getByRole('link', { name: 'Review measurement', exact: true });
    await expect(link).toHaveAttribute('href', `#/workspace/${projectId}/preview/${id}`);
    await link.click();
  }
  await openSavedMeasurement();
  await expectReport();
  await page.reload();
  await expectReport();
  expect(await readJson<Project>(page, path)).toEqual(initial);
  expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(history);

  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await page.getByRole('button', { name: 'Place', exact: true }).click();
  const offset = [50, 0, 0];
  await page.getByRole('group', { name: 'Offset (mm)', exact: true }).getByRole('spinbutton', { name: 'X', exact: true }).fill(String(offset[0]));
  const [move] = await Promise.all([
    page.waitForResponse(r => preview(r.request())),
    page.getByRole('button', { name: 'Preview edit', exact: true }).click(),
  ]);
  expect(move.status()).toBe(202);
  expect(move.request().postDataJSON()).toMatchObject({ operation: 'move', expectedRevision: initial.currentRevision, parameters: { offset }, selections });
  const moveJob = await move.json() as Job;
  await expect(applyEdit).toBeEnabled({ timeout: 30_000 });
  const [applied] = await Promise.all([
    page.waitForResponse(r => isRequest(`${path}/operations/apply`, 'POST')(r.request())),
    applyEdit.click(),
  ]);
  expect(applied.status()).toBe(200);
  expect(applied.request().postDataJSON()).toEqual({ previewId: moveJob.id, expectedRevision: initial.currentRevision });
  const moved = await applied.json() as Project;
  expect(moved.currentRevision).toBe(initial.currentRevision + 1);
  expect(moved.scene.objects).toEqual([expect.objectContaining({ objectId, geometryRevision, solidRevision })]);
  expect(moved.scene.objects[0].matrix).not.toEqual(matrix);

  await openSavedMeasurement();
  await expect(page.getByText(/This measurement used an older revision/)).toBeVisible();
  await expect(result).toHaveCount(0);
  await expect(applyEdit).toHaveCount(0);
  // Also withhold numbers from the generic Findings fallback (even if collapsed).
  const report = page.locator('.preview-review');
  await expect(report.getByText(dimensionText)).toHaveCount(0);
  await expect(report.getByText(/"bounds"\s*:/)).toHaveCount(0);
  const stale = await readJson<Job>(page, receiptPath);
  expect(stale.result?.stale).toBe(true);
  expect(stale.result?.measurements).toEqual(measurements);

  // Even small positive spans must not round to zero in a B-rep report.
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await page.getByRole('button', { name: 'Place', exact: true }).click();
  await page.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('scale');
  const factors = page.getByRole('group', { name: 'Factors', exact: true });
  for (const axis of ['X', 'Y', 'Z']) await factors.getByRole('spinbutton', { name: axis, exact: true }).fill('0.0001');
  await page.getByRole('button', { name: 'Preview edit', exact: true }).click();
  await expect(applyEdit).toBeEnabled({ timeout: 30_000 });
  const [scaled] = await Promise.all([
    page.waitForResponse(r => isRequest(`${path}/operations/apply`, 'POST')(r.request())),
    applyEdit.click(),
  ]);
  expect(scaled.status()).toBe(200);
  const scaledProject = await scaled.json() as Project;
  await page.getByRole('button', { name: 'Measure', exact: true }).click();
  await measureBy.selectOption('brepBounds');
  await page.getByRole('button', { name: 'Measure selection', exact: true }).click();
  await expect(result.getByText('0.004 × 0.004 × 0.0035 mm', { exact: true })).toBeVisible({ timeout: 30_000 });
  expect(await readJson<Project>(page, path)).toEqual(scaledProject);
  expect(writes).toEqual([
    `POST ${API}/imports`, `POST ${API}${path}/operations/preview`,
    `POST ${API}${path}/operations/preview`, `POST ${API}${path}/operations/apply`,
    `POST ${API}${path}/operations/preview`, `POST ${API}${path}/operations/apply`,
    `POST ${API}${path}/operations/preview`,
  ]);
});
