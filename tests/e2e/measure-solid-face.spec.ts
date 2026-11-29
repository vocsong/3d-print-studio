import type { BrowserContext, Locator, Page, Route } from '@playwright/test';
import { join } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { navigate } from './support/ui';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type Revision = components['schemas']['RevisionEntry'];
type Face = { handle: string; ordinal: number; centroidMm: number[]; normal: number[]; innerLoops: number };

const capArea = 400 * Math.PI;
// Independent pinned ordered-STL cap probe (docs/progress.md), not another browser measurement.
const meshCapArea = 1_255.4656;
const method = 'occt-brep-planar-v1';
const forbiddenApi = /^\/(?:profiles|printers|print-intents|print-archive|attempts|job-actions|maintenance|ai|generations|sources|discovery|projects\/[^/]+\/(?:ai|slices|printability-reviews)|jobs\/[^/]+\/retry-slice)(?:\/|$)/;
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const combo = (page: Page, name: string) => page.getByRole('combobox', { name, exact: true });

async function oneShotPosts(context: BrowserContext, origin: string, isMobile: boolean) {
  const posts: string[] = [];
  const blocked: string[] = [];
  let allowedPost: { path: `/${string}`; deferReply?: (route: Route) => Promise<void> } | undefined;
  await context.route(`${origin}${API}/**`, route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.slice(API.length);
    if (request.method() === 'POST' && path === allowedPost?.path) {
      const { deferReply } = allowedPost;
      allowedPost = undefined;
      posts.push(path);
      return deferReply ? deferReply(route) : route.fallback();
    }
    if (!forbiddenApi.test(path) && ['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    blocked.push(`${request.method()} ${path}`);
    return route.abort('blockedbyclient');
  });

  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  async function submit(tab: Page, path: `/${string}`, trigger: Locator, status = 202, deferReply?: (route: Route) => Promise<void>) {
    const matches = isRequest(path, 'POST');
    allowedPost = { path, deferReply };
    try {
      const [response] = await Promise.all([tab.waitForResponse(r => matches(r.request())), activate(trigger)]);
      expect(response.status()).toBe(status);
      return response;
    } finally { allowedPost = undefined; }
  }
  return { posts, blocked, activate, submit };
}

async function importCylinder(page: Page, { activate, submit }: Awaited<ReturnType<typeof oneShotPosts>>, title: string) {
  await activate(page.getByRole('main').getByRole('button', { name: 'Import model', exact: true }));
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file').setInputFiles(join(__dirname, '../fixtures/solid-bounds-cylinder.step'));
  await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  const imported = await submit(page, '/imports', form.getByRole('button', { name: 'Import model', exact: true }));
  const { id: importId } = await imported.json() as Job;
  const open = form.getByRole('button', { name: 'Open imported project', exact: true });
  await expect(open).toBeVisible({ timeout: 35_000 });
  await activate(open);
  await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible();
  return { projectId: new URL(page.url()).hash.split('/').at(-1)!, importId };
}

// The same journey runs in desktop and emulated phone with the real local worker.
test('§9.2: lists native STEP faces and reviews one exact placed cap until the project moves', async ({ page, context, studio, isMobile }) => {
  const guard = await oneShotPosts(context, studio.origin, isMobile);
  const { posts, blocked, activate, submit } = guard;
  await bootstrap(page, studio);
  const { projectId, importId } = await importCylinder(page, guard, 'Measure one STEP cylinder cap');
  const path = `/projects/${projectId}` as const;
  const preview = `${path}/operations/preview` as const;
  const apply = `${path}/operations/apply` as const;
  const initial = await readJson<Project>(page, path);
  const history = await readJson<Revision[]>(page, `${path}/history`);
  const { currentRevision: revision, scene } = initial;
  expect(scene.objects).toHaveLength(1);
  const [object] = scene.objects;
  const [plate] = scene.plates;
  const { objectId, geometryRevision, solidRevision, matrix } = object;
  expect(plate.objectIds).toEqual([objectId]);
  expect(object.kind).toBe('imported_solid');
  expect(geometryRevision).toMatch(/^[0-9a-f]{64}$/);
  expect(solidRevision).toMatch(/^[0-9a-f]{64}$/);
  const selections = [{ kind: 'object', objectId, geometryRevision, elementIds: [] }];
  const selection = (tab: Page) => tab.getByRole('checkbox', { name: `Add ${object.name} to selection`, exact: true });
  const binding = { projectId, revision, objectId, plate: plate.id, geometryRevision, solidRevision, matrix,
    surface: 'brep', family: 'capped-cylinder' };
  const command = { commandId: expect.stringMatching(/\S/), projectId, expectedRevision: revision, source: 'user', selections };

  async function measure(trigger: Locator, parameters: Record<string, unknown>) {
    const queued = await submit(page, preview, trigger);
    expect(queued.request().postDataJSON()).toStrictEqual({ ...command, operation: 'measure', parameters });
    return (await queued.json() as Job).id;
  }
  async function completed(id: string, measurementMode: 'brepPlanarFaces' | 'brepFaceArea') {
    const job = await readJson<Job>(page, `/jobs/${id}`);
    expect(job).toMatchObject({ id, kind: 'edit', state: 'completed', result: {
      previewId: id, projectId, baseRevision: revision, measurementMode, appliedRevision: null, stale: false, changes: [], artifactIds: [],
    } });
    return job;
  }
  async function expectReadOnly() {
    await expect(button(page, 'Apply edit')).toHaveCount(0);
    await expect(page.getByText(/^(?:EDIT PREVIEW|REVIEW EXACT CHANGES|Findings)$/)).toHaveCount(0);
  }

  const list = button(page, 'List planar faces');
  const listResult = page.getByRole('region', { name: 'Native planar face list', exact: true });
  const picker = listResult.getByRole('combobox', { name: 'Native planar face', exact: true });
  const measureSelection = button(page, 'Measure selection');
  const result = page.getByRole('region', { name: 'Planar face area result', exact: true });
  const { inventory, face } = await test.step('Explicitly list the two planar caps; choose the cap at Z 43 mm', async () => {
    await activate(button(page, 'Measure'));
    await combo(page, 'Measure by').selectOption({ label: 'Planar face area (B-rep)' });
    await expect(selection(page)).not.toBeChecked();
    await expect(list).toBeDisabled();
    await expect(measureSelection).toBeDisabled();
    await expect(listResult).toHaveCount(0);
    await selection(page).check();
    await expect(list).toBeEnabled();
    await expect(measureSelection).toBeDisabled();
    expect(posts).toEqual(['/imports']);

    const id = await measure(list, { mode: 'brepPlanarFaces', solidRevision });
    await expect(listResult).toBeVisible({ timeout: 30_000 });
    await expect(picker).toHaveValue('');
    await expect(measureSelection).toBeDisabled();
    await expect(result).toHaveCount(0);
    await expectReadOnly();
    const inventory = await completed(id, 'brepPlanarFaces');
    const report = inventory.result?.measurements as { objects: [{ faces: Face[] }] };
    expect(report).toStrictEqual({ mode: 'brepPlanarFaces', method, objects: [{ ...binding, faces: expect.any(Array) }] });
    const faces = [...report.objects[0].faces].sort((a, b) => a.centroidMm[2] - b.centroidMm[2]);
    expect(faces).toHaveLength(2);
    expect(new Set(faces.map(f => f.ordinal)).size).toBe(2);
    await expect(picker.locator('option')).toHaveCount(3); // Blank plus both caps, no curved wall.
    for (const [index, face] of faces.entries()) {
      const [z, nz] = index === 0 ? [8, -1] : [43, 1];
      expect(Number.isSafeInteger(face.ordinal) && face.ordinal >= 0).toBe(true);
      expect(face).toStrictEqual({
        handle: expect.stringMatching(new RegExp(`^bf1:${face.ordinal}:[0-9a-f]{64}$`)), ordinal: face.ordinal,
        centroidMm: [4, -3, z].map(n => expect.closeTo(n, 4)), normal: [0, 0, nz].map(n => expect.closeTo(n, 6)), innerLoops: 0,
      });
      const label = new RegExp(`^Face ${face.ordinal + 1} · .*\\b${z}(?:\\.0+)?(?![\\d.])`);
      await expect(picker.getByRole('option', { name: label })).toHaveAttribute('value', face.handle);
    }
    const face = faces[1];
    await picker.selectOption(face.handle);
    await expect(picker).toHaveValue(face.handle);
    await expect(measureSelection).toBeEnabled();
    await expect(result).toHaveCount(0);
    expect(posts).toEqual(['/imports', preview]);
    expect(blocked).toEqual([]);
    return { inventory, face };
  });

  async function expectArea() {
    await expect(result).toBeVisible({ timeout: 30_000 });
    await expect(result.getByText('B-rep · placed planar face · mm² (OCCT tolerance)', { exact: true })).toBeVisible();
    await expect(result).toContainText(new RegExp(`\\bFace ${face.ordinal + 1}\\b`));
    const displayed = (await result.innerText()).match(/([-−]?\d[\d,]*(?:\.\d+)?)\s*mm²/)?.[1];
    expect(Number(displayed?.replaceAll(',', ''))).toBeCloseTo(capArea, 2);
    await expectReadOnly();
  }
  async function expectWithheld() {
    await expect(result).toHaveCount(0);
    await expect(listResult).toHaveCount(0);
    await expect(page.getByRole('region', { name: 'Face area result', exact: true })).toHaveCount(0);
    // Text checks include a collapsed generic Findings fallback.
    await expect(page.getByRole('main').getByText(/"areaMm2"\s*:|bf1:/)).toHaveCount(0);
    await expectReadOnly();
  }

  const { area, report } = await test.step('Measure only on submit and reopen that saved read-only receipt', async () => {
    const id = await measure(measureSelection, { mode: 'brepFaceArea', solidRevision, inventoryPreviewId: inventory.id, faceHandle: face.handle });
    expect(id).not.toBe(inventory.id);
    await expectArea();
    const area = await completed(id, 'brepFaceArea');
    const report = area.result?.measurements as { objects: [{ face: Face; areaMm2: number }] };
    expect(report).toStrictEqual({ mode: 'brepFaceArea', method, objects: [{ ...binding, face,
      areaMm2: expect.closeTo(capArea, 6), inventoryPreviewId: inventory.id }] });
    expect(report.objects[0].areaMm2 - meshCapArea).toBeGreaterThan(0);

    await navigate(page, 'History');
    const href = `#/workspace/${projectId}/preview/${id}`;
    const link = page.getByRole('link', { name: 'Review measurement', exact: true }).and(page.locator(`[href="${href}"]`));
    await expect(link).toBeVisible();
    await activate(link);
    await expectArea();
    await page.reload();
    await expectArea();
    expect(await readJson<Job>(page, `/jobs/${id}`)).toEqual(area);
    return { area, report };
  });

  await test.step('Missing or malformed native payloads render neither an edit nor generic findings', async () => {
    const url = `${studio.origin}${API}/jobs/${area.id}`;
    const missing = { ...area.result };
    delete missing.measurements; // Keep the trusted native mode.
    const malformed = { ...area.result, measurements: { ...report, objects: [
      { ...report.objects[0], face: { ...face, handle: 'f:0' } },
    ] } };
    const wrongFamily = { ...area.result, measurements: { ...report, objects: [
      { ...report.objects[0], family: ['capped-cylinder'] },
    ] } };
    const stripped = { ...missing };
    delete stripped.measurementMode;
    for (const [name, projection] of Object.entries({ missing, malformed, wrongFamily, stripped })) {
      await page.route(url, route => route.request().method() === 'GET'
        ? route.fulfill({ json: { ...area, result: projection } }) : route.fallback());
      try {
        const [response] = await Promise.all([page.waitForResponse(url), page.reload()]);
        const projected = (await response.json() as Job).result;
        expect(projected, name).toStrictEqual(projection);
        if (projection === stripped) {
          // The real public receipt supplies no draft scene; this projection removes only the two measurement fields.
          expect(projected).not.toHaveProperty('scene');
          await expect(page.getByText('This saved preview is not available for this project.', { exact: true })).toBeVisible();
          await expect(button(page, 'Return to project')).toBeVisible();
        } else {
          await expect(button(page, 'Dismiss').or(button(page, 'Return to project'))).toBeVisible();
        }
        await expectWithheld();
      } finally { await page.unroute(url); }
    }
    // Only the browser's reads were substituted; the stored receipt remains exact.
    expect(await readJson<Job>(page, `/jobs/${area.id}`)).toEqual(area);
    await page.reload();
    await expectArea();
  });
  expect(await readJson<Project>(page, path)).toEqual(initial);
  expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(history);
  expect(posts).toEqual(['/imports', preview, preview]);

  await test.step('A move in a second tab with both digests intact invalidates the visible measurement', async () => {
    const other = await context.newPage();
    try {
      await other.goto(`/#/workspace/${projectId}`);
      await selection(other).check();
      await combo(other, 'Operation').selectOption('move');
      await other.getByRole('group', { name: 'Offset (mm)', exact: true }).getByRole('spinbutton', { name: 'X', exact: true }).fill('50');
      const queued = await submit(other, preview, button(other, 'Preview edit'));
      expect(queued.request().postDataJSON()).toStrictEqual({ ...command, operation: 'move', parameters: { offset: [50, 0, 0] } });
      const { id: moveId } = await queued.json() as Job;
      const applyEdit = button(other, 'Apply edit');
      await expect(applyEdit).toBeEnabled({ timeout: 30_000 });
      const applied = await submit(other, apply, applyEdit, 200);
      expect(applied.request().postDataJSON()).toStrictEqual({ previewId: moveId, expectedRevision: revision });
      const moved = await applied.json() as Project;
      expect(moved.currentRevision).toBe(revision + 1);
      expect(moved.scene.objects).toEqual([expect.objectContaining({ objectId, geometryRevision, solidRevision })]);
      expect(moved.scene.objects[0].matrix).not.toEqual(matrix);

      await expect(page.getByText(`REV ${moved.currentRevision}`, { exact: true })).toBeVisible();
      await expect(page.getByText(/This measurement used an older revision/)).toBeVisible();
      await expectWithheld();
      for (const receipt of [inventory, area]) {
        expect(await readJson<Job>(page, `/jobs/${receipt.id}`)).toEqual({ ...receipt, result: { ...receipt.result, stale: true } });
      }
      expect(await readJson<Project>(page, path)).toEqual(moved);
      expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual([
        expect.objectContaining({ number: revision + 1, parent: revision, operation: expect.objectContaining({ operation: 'move', previewId: moveId }) }),
        ...history,
      ]);
      expect((await readJson<Job[]>(page, '/jobs')).map(job => job.id).sort()).toEqual([importId, inventory.id, area.id, moveId].sort());
    } finally { await other.close(); }
  });
  expect(posts).toEqual(['/imports', preview, preview, preview, apply]);
  expect(blocked, 'No implicit write or slicer, printer, or provider request').toEqual([]);
});

test('§9.2: a late legacy Face area preview completes in History without reviving in the workspace', async ({ page, context, studio, isMobile }) => {
  const guard = await oneShotPosts(context, studio.origin, isMobile);
  const { posts, blocked, activate, submit } = guard;
  await bootstrap(page, studio);
  const { projectId, importId } = await importCylinder(page, guard, 'Switch from mesh triangles to native faces');
  const path = `/projects/${projectId}` as const;
  const preview = `${path}/operations/preview` as const;
  const initial = await readJson<Project>(page, path);
  const history = await readJson<Revision[]>(page, `${path}/history`);
  const { currentRevision: revision, scene: { objects: [{ objectId, geometryRevision }] } } = initial;
  const mode = combo(page, 'Measure by');
  const measureSelection = button(page, 'Measure selection');
  const list = button(page, 'List planar faces');

  await activate(button(page, 'Measure'));
  await mode.selectOption({ label: 'Face area' });
  await expect(measureSelection).toBeDisabled();
  const viewport = page.getByLabel('Interactive 3D model view', { exact: true });
  await expect(async () => {
    await activate(button(page, 'Top view'));
    const size = await viewport.boundingBox();
    expect(size).toBeTruthy();
    // Same fitted top-view offset as measure-face-area.spec.ts, inside this cylinder's cap.
    const position = { x: size!.width / 2 + size!.height / 9, y: size!.height / 2 };
    if (isMobile) await viewport.tap({ position });
    else await viewport.click({ position });
    await expect(measureSelection).toBeEnabled({ timeout: 600 });
  }).toPass({ timeout: 12_000 });
  await expect(page.getByText('1 face selected', { exact: true })).toBeVisible();
  expect(posts).toEqual(['/imports']);

  const detailReads = new Set<string>();
  page.on('request', request => {
    const { pathname } = new URL(request.url());
    if (request.method() === 'GET' && pathname.startsWith(`${API}/jobs/`)) detailReads.add(pathname);
  });
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  let upstreamStatus: number | undefined;
  const [queued] = await Promise.all([
    submit(page, preview, measureSelection, 202, async route => {
      const actual = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
      upstreamStatus = actual.status();
      await hold;
      await route.fulfill({ response: actual });
    }),
    (async () => {
      try {
        await expect.poll(() => upstreamStatus, { message: 'The real POST is accepted while its browser reply is held' }).toBe(202);
        await expect(measureSelection).toBeDisabled();
        await mode.selectOption({ label: 'Planar face area (B-rep)' });
        await expect(mode).toHaveValue('brepFaceArea');
        await expect(list).toBeVisible();
      } finally { release(); }
    })(),
  ]);
  expect(queued.request().postDataJSON()).toStrictEqual({
    commandId: expect.stringMatching(/\S/), projectId, expectedRevision: revision, source: 'user', operation: 'measure', parameters: {},
    selections: [{ kind: 'face_set', objectId, geometryRevision, elementIds: [expect.stringMatching(/^f:\d+$/)] }],
  });
  const { id } = await queued.json() as Job;
  const summary = { previewId: id, projectId, baseRevision: revision, appliedRevision: null, stale: false };
  await expect.poll(async () => (await readJson<Job[]>(page, '/jobs?view=history')).find(job => job.id === id), { timeout: 30_000 })
    .toMatchObject({ id, kind: 'edit', state: 'completed', result: { ...summary, measurement: true } });
  const completed = await readJson<Job>(page, `/jobs/${id}`);
  expect(completed).toMatchObject({ id, kind: 'edit', state: 'completed', result: { ...summary, changes: [], artifactIds: [],
    measurements: { objects: [{ objectId, surface: 'orderedMesh', selectedAreaMm2: expect.any(Number) }] },
  } });
  const mesh = completed.result?.measurements as { objects: [{ selectedAreaMm2: number }] };
  expect(mesh.objects[0].selectedAreaMm2).toBeGreaterThan(0);

  const legacyReadback = page.getByRole('region', { name: 'Face area result', exact: true })
    .or(page.getByText(/^(?:MEASUREMENT REPORT|EDIT PREVIEW|REVIEW EXACT CHANGES|Findings)$/))
    .or(page.getByRole('main').getByText(/"selectedAreaMm2"\s*:/));
  // Don't assert absence while the UI is still waiting for the delayed response.
  await expect(list).toBeEnabled();
  await expect(legacyReadback, 'No old mesh report or Findings in active planar mode').toHaveCount(0);
  await expect(button(page, 'Apply edit')).toHaveCount(0);
  await mode.selectOption({ label: 'Face area' });
  await expect(page.getByText('0 faces selected', { exact: true })).toBeVisible();
  await expect(legacyReadback, 'Switching back does not revive the old mesh report').toHaveCount(0);
  await expect(button(page, 'Apply edit')).toHaveCount(0);
  expect(detailReads, 'No browser readback of the old mesh job before opening History').not.toContain(`${API}/jobs/${id}`);

  await navigate(page, 'History');
  const href = `#/workspace/${projectId}/preview/${id}`;
  await expect(page.getByRole('link', { name: 'Review measurement', exact: true }).and(page.locator(`[href="${href}"]`))).toBeVisible();
  expect(await readJson<Project>(page, path)).toEqual(initial);
  expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(history);
  expect((await readJson<Job[]>(page, '/jobs')).map(job => job.id).sort()).toEqual([importId, id].sort());
  expect(posts).toEqual(['/imports', preview]);
  expect(blocked, 'No implicit write or slicer, printer, or provider request').toEqual([]);
});
