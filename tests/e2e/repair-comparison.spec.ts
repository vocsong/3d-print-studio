import type { Locator, Page } from '@playwright/test';
import { cube } from './support/cube';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { visualEvidence } from './support/ui';

const cubeStl = cube.buffer.toString('ascii');
const facet = (normal: string, ...vertices: string[]) =>
  `facet normal ${normal}\nouter loop\n${vertices.map(v => `vertex ${v}\n`).join('')}endloop\nendfacet\n`;
const stl = (name: string, text: string) => ({ ...cube, name, buffer: Buffer.from(text, 'ascii') });
// The extra triangle touches the cube at one vertex, but not along a shared edge.
const damaged = stl('open-cube-with-debris.stl', cubeStl.replace(/facet normal 0 0 1\n[\s\S]*?endfacet\n/, '')
  .replace('endsolid', `${facet('0 0 1', '138 138 20', '158 138 20', '158 148 20')}endsolid`));
const [a, b, c, center] = ['118 118 0', '118 138 0', '138 138 0', '125 128 0'];
const fan = stl('coplanar-fan.stl', cubeStl.replace(facet('0 0 -1', a, b, c),
  facet('0 0 -1', a, b, center) + facet('0 0 -1', b, c, center) + facet('0 0 -1', c, a, center)));

type Project = { currentRevision: number; scene: { objects: { dimensions: number[]; geometryReport: unknown }[] } };
type PreviewJob = { id: string; state: string; result: { previewId: string; baseRevision: number; scene: Project['scene'] } };
type ProjectPath = `/projects/${string}`;
const apply = (page: Page) => page.getByRole('button', { name: 'Apply edit', exact: true });
const comparison = (page: Page) => page.getByRole('region', { name: 'Repair comparison', exact: true });
const metric = (panel: Locator, label: string) => panel.getByRole('row', { name: new RegExp(`^${label}`) });

async function importFixture(page: Page, file: typeof cube) {
  await page.getByRole('button', { name: 'Import model', exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  return `/projects/${new URL(page.url()).hash.split('/').at(-1)!}` as const;
}

async function preview(page: Page, path: ProjectPath, operation: 'repair' | 'remesh') {
  await page.getByRole('button', { name: 'Mesh', exact: true }).click();
  await page.getByRole('combobox', { name: 'Operation', exact: true }).selectOption(operation);
  const isRepair = operation === 'repair';
  await page.getByRole('spinbutton', { name: isRepair ? 'Min Component Faces' : 'Tolerance', exact: true }).fill(isRepair ? '2' : '0.01');
  const job = page.waitForResponse(response => isRequest(`${path}/operations/preview`, 'POST')(response.request()));
  await page.getByRole('button', { name: 'Preview edit', exact: true }).click();
  const queued = await job;
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toMatchObject({ operation, expectedRevision: 1,
    parameters: isRepair ? { fixNormals: true, fillSmallHoles: true, minComponentFaces: 2 } : { tolerance: 0.01 } });
  await expect(apply(page)).toBeEnabled({ timeout: 35_000 });
  const { id } = await queued.json() as PreviewJob;
  const draft = await readJson<PreviewJob>(page, `/jobs/${id}`);
  expect(draft).toMatchObject({ state: 'completed', result: { previewId: id, baseRevision: 1, stale: false } });
  return draft.result;
}

test('§9.6: compare a real hole fill and component cleanup without committing until Apply', async ({ page, context, studio }, info) => {
  await bootstrap(page, studio);
  const path = await importFixture(page, damaged);
  const base = await readJson<Project>(page, path);
  expect(base.scene.objects[0]).toMatchObject({ dimensions: [40, 30, 20], geometryReport: { components: 2, triangles: 12, volumeMm3: null } });
  const applies: string[] = [];
  let slicePosts = 0;
  context.on('request', request => {
    if (isRequest(`${path}/operations/apply`, 'POST')(request)) applies.push(request.postDataJSON().previewId);
    if (isRequest(`${path}/slices`, 'POST')(request)) slicePosts++;
  });
  const draft = await preview(page, path, 'repair');
  expect(draft.scene.objects[0]).toMatchObject({ dimensions: [20, 20, 20], geometryReport: { components: 1, triangles: 12, volumeMm3: 8000 } });
  const panel = comparison(page);
  await expect(panel, 'A completed repair must expose its before/after facts without opening raw diagnostics').toBeVisible();
  await expect(panel.getByText(/Revision 1/)).toBeVisible();
  await expect(panel.getByRole('columnheader')).toHaveText(['Metric', 'Before', 'After']);
  await expect(metric(panel, 'Dimensions').getByRole('cell')).toHaveText(['40 × 30 × 20 mm', '20 × 20 × 20 mm']);
  await expect(metric(panel, 'Shared-edge components').getByRole('cell')).toHaveText(['2', '1']);
  await expect(metric(panel, 'Placed volume').getByRole('cell')).toHaveText(['Unknown', '8,000 mm³']);
  await expect(metric(panel, 'Triangles').getByRole('cell')).toHaveText(['12', '12']);
  await expect(panel.getByText('Triangles added: 1 · Triangles removed: 1', { exact: true })).toBeVisible();
  await expect(page.getByText('If applied, the listed selections or annotations will be invalidated.', { exact: true })).toBeVisible();
  await visualEvidence(page, info, 'repair-comparison', [
    { name: 'Placed dimensions comparison', locator: metric(panel, 'Dimensions') },
    { name: 'Apply edit', locator: apply(page), interactive: true },
  ]);

  const other = await context.newPage();
  await other.goto(`/#/workspace/${path.split('/').at(-1)}`);
  const staleDraft = await preview(other, path, 'repair');
  await expect(comparison(other)).toBeVisible();
  expect(staleDraft.previewId).not.toBe(draft.previewId);
  expect(await readJson<Project>(page, path)).toEqual(base);
  expect(await readJson(page, `${path}/history`)).toHaveLength(1);
  expect(applies).toEqual([]);

  const applied = page.waitForResponse(response => isRequest(`${path}/operations/apply`, 'POST')(response.request()));
  await apply(page).click();
  expect((await applied).status()).toBe(200);
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  await expect(panel).toHaveCount(0);
  const saved = await readJson<Project>(page, path);
  expect(saved.currentRevision).toBe(2);
  expect(saved.scene.objects).toEqual(draft.scene.objects);
  expect(await readJson(page, `${path}/history`)).toHaveLength(2);
  await expect(other.getByText('This preview used an older revision. Nothing was applied.', { exact: true })).toBeVisible();
  await expect(comparison(other)).toHaveCount(0);
  await expect(apply(other)).toBeDisabled();
  expect(applies).toEqual([draft.previewId]);
  expect(slicePosts).toBe(0);
  await other.close();
});

test('§9.6: remesh compares net triangle counts rather than claiming face correspondence', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const path = await importFixture(page, fan);
  const base = await readJson<Project>(page, path);
  expect(base.scene.objects[0].geometryReport).toMatchObject({ triangles: 14, volumeMm3: 8000 });
  const draft = await preview(page, path, 'remesh');
  expect(draft.scene.objects[0].geometryReport).toMatchObject({ triangles: 12, volumeMm3: 8000 });
  const panel = comparison(page);
  await expect(panel).toBeVisible();
  await expect(metric(panel, 'Triangles').getByRole('cell')).toHaveText(['14', '12']);
  await expect(metric(panel, 'Placed volume').getByRole('cell')).toHaveText(['8,000 mm³', '8,000 mm³']);
  await expect(panel.getByText('Net triangle-count change: -2 (not a face-by-face diff).', { exact: true })).toBeVisible();
  await expect(panel.getByText(/Triangles (added|removed):/)).toHaveCount(0);
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await expect(panel).toHaveCount(0);
  expect(await readJson<Project>(page, path)).toEqual(base);
  expect(await readJson(page, `${path}/history`)).toHaveLength(1);
});
