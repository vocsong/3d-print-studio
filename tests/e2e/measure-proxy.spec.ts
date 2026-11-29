import { writeFile } from 'node:fs/promises';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type EditCommand = components['schemas']['EditCommand'];

const subdivisions = 201;
const triangleCount = 4 * subdivisions ** 2;

function denseTetrahedron() {
  // A closed STL with 20 mm bounds and empty space inside the top-view box.
  const vertices = [[118, 118, 0], [138, 118, 0], [118, 138, 0], [118, 118, 20]];
  const buffer = Buffer.alloc(84 + 50 * triangleCount);
  buffer.writeUInt32LE(triangleCount, 80);
  let offset = 84;
  for (const [a, b, c] of [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]].map(face => face.map(i => vertices[i]))) {
    const triangle = (...corners: [number, number][]) => {
      let byte = offset + 12; // The importer recomputes normals from the winding.
      for (const [u, v] of corners) a.forEach((n, axis) => {
        buffer.writeFloatLE(n + (u * (b[axis] - n) + v * (c[axis] - n)) / subdivisions, byte);
        byte += 4;
      });
      offset += 50;
    };
    for (let u = 0; u < subdivisions; u++) for (let v = 0; v < subdivisions - u; v++) {
      triangle([u, v], [u + 1, v], [u, v + 1]);
      if (u + v < subdivisions - 1) triangle([u + 1, v], [u + 1, v + 1], [u, v + 1]);
    }
  }
  return { name: 'synthetic-dense-tetrahedron.stl', mimeType: 'model/stl', buffer };
}

test.skip(({ isMobile }) => !isMobile, 'The bounding-box LOD requires a coarse pointer.');

test('§4.4 / §9.4: bounding-box taps select objects, not measurement points or faces', async ({ page, context, studio, hasTouch }, info) => {
  await bootstrap(page, studio);
  expect(hasTouch).toBe(true);
  expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true);

  const title = 'Measure the dense tetrahedron';
  await page.getByRole('button', { name: 'Import model', exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(denseTetrahedron());
  await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  const open = form.getByRole('button', { name: 'Open imported project', exact: true });
  await expect(open).toBeVisible({ timeout: 35_000 });
  const assets = new Set<string>();
  page.on('request', request => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith(`${API}/assets/`)) assets.add(pathname);
  });
  await open.click();
  await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible();
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const initial = await readJson<Project>(page, path);
  const [object] = initial.scene.objects;
  expect(initial.scene.objects).toHaveLength(1);
  expect(object.geometryReport).toMatchObject({ triangles: triangleCount });
  expect(triangleCount).toBeGreaterThan(160_000);
  expect(object.bounds).toEqual([[118, 118, 0], [138, 138, 20]]);
  await expect(page.getByText('20 × 20 × 20', { exact: true })).toBeVisible();
  await expect(page.getByText('REDUCED PREVIEW · BOUNDING BOXES', { exact: true })).toBeVisible();

  const canvas = page.getByLabel('Interactive 3D model view', { exact: true });
  const selected = page.getByRole('checkbox', { name: `Add ${object.name} to selection` });
  const submit = page.getByRole('button', { name: 'Measure selection', exact: true });
  const measureBy = page.getByRole('combobox', { name: 'Measure by', exact: true });
  const preview = isRequest(`${path}/operations/preview`, 'POST');
  let posts = 0;
  page.on('request', request => { if (preview(request)) posts++; });

  const top = page.getByRole('button', { name: 'Top view', exact: true });
  await page.getByRole('button', { name: 'Measure', exact: true }).tap();
  await top.tap();
  const size = await canvas.boundingBox();
  if (!size) throw new Error('No WebGL canvas');
  // Above/right of centre on the box, outside the tetrahedron's projected surface.
  const tapProxy = (dy: number) => canvas.tap({ position: { x: size.width / 2 + size.height / 9, y: size.height / 2 - dy } });
  await expect(selected).not.toBeChecked();
  await tapProxy(0);
  await expect(selected).toBeChecked();
  await selected.tap();
  await expect(selected).not.toBeChecked();
  await tapProxy(size.height / 9);
  await expect(selected).toBeChecked();
  expect(posts).toBe(0);
  const pointHelp = page.locator('.inspector .notice').filter({ hasText: /Click two points|surface points/i });
  // A full-page capture can reset Chromium's mobile emulation. Capture the
  // viewport and inspector separately so the rest of the run still sees touch LOD.
  await canvas.scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath('proxy-after-two-taps.png'), scale: 'css' });
  await page.getByRole('group', { name: 'Point distance (mm; optional)', exact: true }).scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath('proxy-point-entry.png'), scale: 'css' });
  expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true);
  await expect.soft(pointHelp).toHaveText("This preview shows bounding boxes only. Surface points can't be picked here. Enter XYZ coordinates below for point distance.", { timeout: 1_000 });

  async function measure() {
    const [response] = await Promise.all([page.waitForResponse(r => preview(r.request())), submit.tap()]);
    expect(response.status()).toBe(202);
    const queued = await response.json() as Job;
    await expect(page.getByText('MEASUREMENT REPORT', { exact: true })).toBeVisible({ timeout: 30_000 });
    const finished = await readJson<Job>(page, `/jobs/${queued.id}`);
    expect(finished.state).toBe('completed');
    await expect(page.getByRole('button', { name: 'Apply edit', exact: true })).toHaveCount(0);
    return { command: response.request().postDataJSON() as EditCommand, measurements: finished.result?.measurements };
  }

  const bounds = await measure();
  expect(bounds.command.selections).toEqual([{ objectId: object.objectId, geometryRevision: object.geometryRevision, kind: 'object', elementIds: [] }]);
  expect.soft(bounds.command.parameters).toEqual({});
  expect(bounds.measurements).toMatchObject({ objects: [{ dimensions: object.dimensions, bounds: object.bounds, surface: 'orderedMesh' }] });
  expect.soft(bounds.measurements).not.toHaveProperty('distanceMm');
  const dismiss = page.getByRole('button', { name: 'Dismiss', exact: true });
  await dismiss.tap();

  const points = [[120, 121, 1], [123, 125, 13]];
  for (const [i, values] of points.entries()) {
    const point = page.getByRole('group', { name: `Point ${i + 1}`, exact: true });
    for (const [axis, value] of values.entries()) {
      const input = point.getByRole('spinbutton', { name: ['X', 'Y', 'Z'][axis], exact: true });
      await expect(input).toHaveValue('0');
      await input.fill(String(value));
    }
  }
  const numeric = await measure();
  expect.soft(numeric.command.parameters).toEqual({ points });
  expect.soft(numeric.measurements).toMatchObject({ distanceMm: 13 });
  await expect.soft(page.getByText(/"distanceMm": 13\b/)).toBeVisible({ timeout: 1_000 });
  await writeFile(info.outputPath('measurement-evidence.json'), JSON.stringify({ triangleCount,
    bounds: { parameters: bounds.command.parameters, measurements: bounds.measurements },
    numeric: { parameters: numeric.command.parameters, measurements: numeric.measurements },
  }, null, 2));
  await dismiss.tap();

  await measureBy.selectOption('area');
  await selected.tap();
  await expect(selected).not.toBeChecked();
  await top.tap();
  await tapProxy(0);
  await expect(selected).toBeChecked();
  await expect(page.getByText('0 faces selected', { exact: true })).toBeVisible();
  await expect(submit).toBeDisabled();
  expect(posts).toBe(2);

  // The same proxy remains a valid drag handle in the Place tools.
  await page.getByRole('button', { name: 'Place', exact: true }).tap();
  const move = page.getByRole('button', { name: 'Move on plate', exact: true });
  await move.tap();
  await expect(move).toHaveAttribute('aria-pressed', 'true');
  await canvas.scrollIntoViewIfNeeded();
  const rect = await canvas.boundingBox();
  if (!rect) throw new Error('No WebGL canvas');
  const touch = await context.newCDPSession(page);
  const start = { x: rect.x + rect.width / 2 + rect.height / 9, y: rect.y + rect.height / 2 };
  const [moved] = await Promise.all([page.waitForResponse(r => preview(r.request())), (async () => {
    try {
      await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [start] });
      await touch.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...start, x: start.x + 24 }] });
      await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    } finally { await touch.detach(); }
  })()]);
  expect(moved.status()).toBe(202);
  const moveCommand = moved.request().postDataJSON();
  expect(moveCommand).toMatchObject({ operation: 'move', selections: bounds.command.selections });
  expect(moveCommand.parameters).toEqual({ offset: [expect.any(Number), 0, 0] });
  expect(moveCommand.parameters.offset[0]).toBeGreaterThan(0);
  await expect(page.getByText('REVIEW EXACT CHANGES', { exact: true })).toBeVisible();
  expect(posts).toBe(3);
  expect(assets.has(`${API}/assets/${encodeURIComponent(object.previewAssetId)}`)).toBe(false);
  expect(await readJson<Project>(page, path)).toEqual(initial);
});
