import type { Locator } from '@playwright/test';
import { cube } from './support/cube';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { visualEvidence } from './support/ui';

const cubeStl = cube.buffer.toString('ascii');
const topFacet = /facet normal 0 0 1\n[\s\S]*?endfacet\n/;
const openCube = {
  ...cube,
  name: 'open-20mm.stl',
  // Remove one top triangle (not a whole side). Its three edges become boundaries.
  buffer: Buffer.from(cubeStl.replace(topFacet, ''), 'ascii'),
};

type ObjectRecord = { objectId: string; name: string; geometryRevision: string; dimensions: number[]; bounds?: number[][]; geometryReport?: unknown };
type Project = { currentRevision: number; scene: { objects: ObjectRecord[]; plates: { id: string; objectIds: string[] }[] } };
type Preview = { id: string; state: string; result: { previewId: string; baseRevision: number; diagnostics: unknown[] } };

// A process-local override makes the real /profiles response empty even on a host with Bambu installed.
// The catalog refuses relative executable paths without probing the installation.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-prepare-findings';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

async function importFile(form: Locator, file: typeof cube, title?: string) {
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
  if (title) await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
}

const beforeReport = { triangles: 11, components: 1, boundaryEdges: 3, nonManifoldEdges: 0, degenerateFaces: 0, windingConsistent: true, watertight: false };
const afterReport = { ...beforeReport, triangles: 12, boundaryEdges: 0, watertight: true };
const sizeText = 'Dimensions (X × Y × Z): 20 × 20 × 20 mm';
const boundsText = 'Placed bounds (X, Y, Z): (118, 118, 0) to (138, 138, 20) mm';
const limitsText = 'Not assessed in this review: self-intersections, thin features, or support needs.';
const bedUnknown = 'Bed fit: unknown — the selected profile does not supply a verified build envelope.';
const noFindingsText = 'No boundary, non-manifold, degenerate-face, or winding issues reported.';

test('§9.6: review the selected plate before slicing and refresh after real mesh repair', async ({ page, context, studio }, info) => {
  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  const title = 'Open cube geometry review';
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Import model', exact: true }).click();
  await importFile(main.locator('form.upload'), openCube, title);
  await expect(main.getByRole('heading', { name: title, exact: true })).toBeVisible();
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  const project = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${project}` as const;
  let slicePosts = 0;
  context.on('request', request => { if (isRequest(`${path}/slices`, 'POST')(request)) slicePosts++; });

  await main.getByRole('button', { name: 'Add files', exact: true }).click();
  await importFile(main.locator('form.upload'), cube);
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  const before = await readJson<Project>(page, path);
  const [open, closed] = before.scene.objects;
  const [plate1, plate2] = before.scene.plates;
  expect(before.scene.plates.map(plate => plate.objectIds)).toEqual([[open.objectId], [closed.objectId]]);
  expect(plate2.id).not.toBe(plate1.id);
  expect(open).toMatchObject({ dimensions: [20, 20, 20], bounds: [[118, 118, 0], [138, 138, 20]], geometryReport: beforeReport });
  expect(closed.geometryReport).toMatchObject(afterReport);
  await page.getByText('Geometry checks', { exact: true }).click();
  await expect(page.locator('details[open] > pre').filter({ hasText: '"boundaryEdges": 3' })).toBeVisible();

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Prepare plate', exact: true })).toBeVisible();
  await expect(page.getByText(`${title} · R2`, { exact: true })).toBeVisible();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Slice plate', exact: true })).toHaveCount(0);
  const review = page.getByRole('region', { name: 'Geometry review', exact: true });
  const boundary = review.getByText('Boundary edges: 3', { exact: true });
  await expect(boundary, 'Prepare must expose the worker’s three known boundary edges before slicing').toBeVisible();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  await expect(plate).toHaveValue(plate1.id);
  await expect(review.getByText(`Plate ${plate1.id} · Revision 2`, { exact: true })).toBeVisible();
  await expect(review.getByRole('heading', { name: open.name, exact: true })).toBeVisible();
  await expect(review.getByRole('heading', { name: closed.name, exact: true })).toHaveCount(0);
  for (const text of [sizeText, boundsText, 'Components: 1', 'Triangles: 11', 'Watertight (mesh check): No', limitsText, bedUnknown]) {
    await expect(review.getByText(text, { exact: true })).toBeVisible();
  }
  await expect(review.getByText(/Preview Repair Mesh with Fill Small Holes in Workspace/)).toBeVisible();
  await expect(review.getByText(/Non-manifold edges:|Degenerate faces:|Inconsistent face winding/)).toHaveCount(0);
  await expect(review.getByText(noFindingsText, { exact: true })).toHaveCount(0);
  await page.evaluate(() => window.scrollTo(0, 0));
  await expect(boundary).toBeInViewport({ ratio: 1 });
  await visualEvidence(page, info, 'prepare-open-cube', [
    { name: 'Project plate', locator: plate, interactive: true },
    { name: 'Boundary finding', locator: boundary },
  ]);

  await plate.selectOption(plate2.id);
  await expect(review.getByText(`Plate ${plate2.id} · Revision 2`, { exact: true })).toBeVisible();
  await expect(review.getByRole('heading', { name: closed.name, exact: true })).toBeVisible();
  await expect(review.getByRole('heading', { name: open.name, exact: true })).toHaveCount(0);
  await expect(boundary).toHaveCount(0);
  await plate.selectOption(plate1.id);
  await expect(boundary).toBeVisible();

  // Repair the first plate in a second tab. Leave Prepare mounted so only revision sync can clear its warning.
  const workspace = await context.newPage();
  await workspace.goto(`/#/workspace/${project}`);
  await workspace.getByRole('checkbox', { name: `Add ${open.name} to selection`, exact: true }).check();
  await workspace.getByRole('button', { name: 'Mesh', exact: true }).click();
  await workspace.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('repair');
  await expect(workspace.getByRole('checkbox', { name: 'Fill Small Holes', exact: true })).toBeChecked();
  const previewResponse = workspace.waitForResponse(r => isRequest(`${path}/operations/preview`, 'POST')(r.request()));
  await workspace.getByRole('button', { name: 'Preview edit', exact: true }).click();
  const queued = await previewResponse;
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toMatchObject({ operation: 'repair', source: 'user', expectedRevision: 2,
    selections: [{ objectId: open.objectId, geometryRevision: open.geometryRevision }], parameters: { fillSmallHoles: true, fixNormals: true } });
  const apply = workspace.getByRole('button', { name: 'Apply edit', exact: true });
  await expect(apply).toBeEnabled({ timeout: 35_000 });
  const { id } = await queued.json() as Preview;
  const draft = await readJson<Preview>(workspace, `/jobs/${id}`);
  expect(draft).toMatchObject({ state: 'completed', result: { baseRevision: 2 } });
  expect(draft.result.diagnostics).toEqual(expect.arrayContaining([
    expect.objectContaining({ code: 'REPAIR_SUMMARY', addedFaces: 1, removedFaces: 0 }),
    expect.objectContaining({ code: 'GEOMETRY_CHANGE', faceDelta: 1, after: expect.objectContaining(afterReport) }),
  ]));
  expect((await readJson<Project>(page, path)).currentRevision).toBe(2);
  await expect(boundary).toBeVisible();

  const applyResponse = workspace.waitForResponse(r => isRequest(`${path}/operations/apply`, 'POST')(r.request()));
  await apply.click();
  const applied = await applyResponse;
  expect(applied.status()).toBe(200);
  expect(applied.request().postDataJSON()).toEqual({ previewId: draft.result.previewId, expectedRevision: 2 });
  await expect(workspace.getByText('REV 3', { exact: true })).toBeVisible();
  await expect(review.getByText(`Plate ${plate1.id} · Revision 3`, { exact: true })).toBeVisible();
  const after = await readJson<Project>(page, path);
  expect(after.currentRevision).toBe(3);
  const repaired = after.scene.objects.find(item => item.objectId === open.objectId)!;
  expect(repaired.geometryRevision).not.toBe(open.geometryRevision);
  expect(repaired).toMatchObject({ dimensions: open.dimensions, bounds: open.bounds, geometryReport: afterReport });
  expect(after.scene.objects.find(item => item.objectId === closed.objectId)).toEqual(closed);
  await expect(review.getByText(/^Boundary edges:/)).toHaveCount(0);
  await expect(review.getByText('Triangles: 12', { exact: true })).toBeVisible();
  await expect(review.getByText('Watertight (mesh check): Yes', { exact: true })).toBeVisible();
  await expect(review.getByText(noFindingsText, { exact: true })).toBeVisible();
  await expect(review.getByText(limitsText, { exact: true })).toBeVisible();
  await expect(review.getByText('These mesh checks do not establish printability.', { exact: true })).toBeVisible();
  await visualEvidence(page, info, 'prepare-repaired-cube', [{ name: 'Limited mesh result', locator: review.getByText(noFindingsText, { exact: true }) }]);
  const jobs = await readJson<{ kind: string }[]>(page, '/jobs');
  expect(jobs.map(job => job.kind).sort()).toEqual(['edit', 'import', 'import']);
  await workspace.close();

  // A browser-only compatibility check, separate from the real import/repair path above.
  await page.route(`${studio.origin}${API}${path}`, async route => {
    const response = await route.fetch();
    const record = await response.json() as Project;
    for (const item of record.scene.objects) { delete item.geometryReport; delete item.bounds; }
    await route.fulfill({ response, json: record });
  });
  await page.reload();
  await expect(review.getByText('Mesh findings unknown — no geometry report for this revision.', { exact: true })).toBeVisible();
  await expect(review.getByText('Triangles: Unknown', { exact: true })).toBeVisible();
  await expect(review.getByText('Components: Unknown', { exact: true })).toBeVisible();
  await expect(review.getByText(sizeText, { exact: true })).toBeVisible();
  await expect(review.getByText(/^Placed bounds/)).toHaveCount(0);
  await expect(review.getByText(noFindingsText, { exact: true })).toHaveCount(0);
  expect(slicePosts).toBe(0);
});

test('§9.6: Prepare gives distinct advice for non-manifold edges, degenerate faces and winding', async ({ page, studio }) => {
  // Duplicate a top triangle (three edges shared by three faces), reverse a bottom triangle,
  // and add a disconnected, collinear triangle inside the cube.
  const mesh = cubeStl.replace(topFacet, '$&$&')
    .replace(/(facet normal 0 0 -1\nouter loop\nvertex [^\n]+\n)(vertex [^\n]+\n)(vertex [^\n]+\n)/, '$1$3$2')
    .replace('endsolid', 'facet normal 0 0 1\nouter loop\nvertex 125 125 5\nvertex 125 125 10\nvertex 125 125 15\nendloop\nendfacet\nendsolid');
  await bootstrap(page, studio);
  await page.getByRole('button', { name: 'Import model', exact: true }).click();
  await importFile(page.locator('form.upload'), { ...cube, name: 'topology-defects.stl', buffer: Buffer.from(mesh, 'ascii') });
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  const project = new URL(page.url()).hash.split('/').at(-1)!;
  const { scene } = await readJson<Project>(page, `/projects/${project}`);
  expect(scene.objects[0].geometryReport).toMatchObject({ triangles: 14, components: 2, boundaryEdges: 3,
    nonManifoldEdges: 3, degenerateFaces: 1, windingConsistent: false, watertight: false });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const review = page.getByRole('region', { name: 'Geometry review', exact: true });
  for (const text of ['Components: 2', 'Triangles: 14']) await expect(review.getByText(text, { exact: true })).toBeVisible();
  const findings = review.getByRole('listitem');
  for (const [label, advice] of [
    ['Non-manifold edges: 3', 'Inspect the mesh in Workspace'],
    ['Degenerate faces: 1', 'Preview Repair Mesh in Workspace to remove collapsed faces'],
    ['Inconsistent face winding', 'Preview Repair Mesh with Fix Normals in Workspace'],
  ]) {
    const item = findings.filter({ hasText: label });
    await expect(item).toBeVisible();
    await expect(item).toContainText(advice);
  }
});
