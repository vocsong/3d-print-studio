import type { Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { cube } from './support/cube';
import { bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];

const stl = cube.buffer.toString('ascii');
const facets = stl.slice(stl.indexOf('facet normal'), stl.indexOf('endsolid'));
// Keep both disconnected 20 mm shells in one STL object. Lift and offset the second shell.
const secondShell = facets.replace(/^vertex (\d+) (\d+) (\d+)$/gm, (_, x, y, z) => `vertex ${Number(x) + 30} ${y} ${Number(z) + 5}`);
const twoShells = {
  ...cube, name: 'synthetic-two-shells.stl',
  buffer: Buffer.from(`solid two_shells\n${facets}${secondShell}endsolid two_shells\n`, 'ascii'),
};
const componentBounds = [
  { min: [118, 118, 0], max: [138, 138, 20] },
  { min: [148, 118, 5], max: [168, 138, 25] },
];

// As in prepare-findings, the real catalog rejects the relative executable path.
// This affects only this Playwright worker and its private API process.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-mesh-detail';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

async function importFile(page: Page, file: typeof cube, trigger: 'Import model' | 'Add files') {
  await page.getByRole('main').getByRole('button', { name: trigger, exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
}

test('reviews real mesh components without a slicer and hides the report on another plate', async ({ page, studio }) => {
  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  await importFile(page, twoShells, 'Import model');
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  await importFile(page, cube, 'Add files');
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();

  const before = await readJson<Project>(page, path);
  const history = await readJson<unknown[]>(page, `${path}/history`);
  const priorJobs = await readJson<Job[]>(page, '/jobs');
  expect(priorJobs.map(job => job.kind)).toEqual(['import', 'import']);
  const [first, second] = before.scene.plates;
  const [subject, other] = before.scene.objects;
  expect(first.objectIds).toEqual([subject.objectId]);
  expect(second.objectIds).toEqual([other.objectId]);
  const reviewPath = `${path}/printability-reviews` as const;
  let reviewPosts = 0;
  let slicePosts = 0;
  page.on('request', request => {
    if (isRequest(reviewPath, 'POST')(request)) reviewPosts++;
    if (isRequest(`${path}/slices`, 'POST')(request)) slicePosts++;
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  await expect(plate).toHaveValue(first.id);
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Slice plate', exact: true })).toHaveCount(0);
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  await expect(run).toBeEnabled();
  await expect(findings).toHaveCount(0);
  expect(reviewPosts).toBe(0);

  const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
  await run.click();
  const queued = await response;
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toEqual({ expectedRevision: 2, plate: first.id, profile: null });
  const { id } = await queued.json() as Job;
  await expect(findings).toBeVisible({ timeout: 35_000 });
  expect(await readJson<Job>(page, `/jobs/${id}`)).toMatchObject({
    kind: 'printability', state: 'completed', result: {
      binding: { projectId, revision: 2, plate: first.id, profile: null },
      method: 'mesh-detail-v2', stale: false, hints: null, profileNote: 'no_profile',
      objects: [{ objectId: subject.objectId, componentCount: 2, aboveFirstLayerCount: null,
        components: expect.arrayContaining(componentBounds.map(boundsMm => ({ id: expect.anything(), triangles: 12, boundsMm }))),
        sectionReview: { state: 'unavailable' }, surfaceCrossing: { state: 'unconfirmed' }, coplanarOverlap: { state: 'unconfirmed' } }],
    },
  });
  await expect(findings.getByRole('heading', { name: subject.name, exact: true })).toBeVisible();
  await expect(findings.getByText('Connected mesh components: 2', { exact: true })).toBeVisible();
  const rows = findings.getByRole('listitem');
  await expect(rows).toHaveCount(2);
  for (const { min, max } of componentBounds) {
    await expect(rows.filter({ hasText: `Placed bounds (X, Y, Z): (${min.join(', ')}) to (${max.join(', ')}) mm` }))
      .toContainText(/Component .+ · 12 triangles/);
  }
  await expect(findings.getByText(/^No profile selected\. Exact mesh component findings/)).toBeVisible();
  await expect(findings.getByText('Components starting above the nominal first layer: Unavailable', { exact: true })).toBeVisible();
  await expect(findings.getByText(/^Sampled XY section comparison: Unavailable/)).toBeVisible();
  await expect(findings.getByText(/^Sampled thin XY islands:/)).toHaveCount(0);
  await expect(findings.getByText('No transverse crossing confirmed in this search. Not a clearance check.', { exact: true })).toBeVisible();
  await expect(findings.getByText('No coplanar overlap confirmed in this search. Not a clearance check.', { exact: true })).toBeVisible();
  await expect(review.getByText(/^These findings do not establish printability/)).toBeVisible();
  await expect(review.getByRole('link', { name: /^Download/ })).toHaveCount(0);

  await plate.selectOption(second.id);
  await expect(page.getByRole('region', { name: 'Geometry review', exact: true })
    .getByText(`Plate ${second.id} · Revision 2`, { exact: true })).toBeVisible();
  await expect(findings).toHaveCount(0);
  await expect(run).toBeEnabled();
  expect(reviewPosts).toBe(1);
  expect(slicePosts).toBe(0);
  expect(await readJson<Project>(page, path)).toEqual(before);
  expect(await readJson<unknown[]>(page, `${path}/history`)).toEqual(history);
  expect((await readJson<Job[]>(page, '/jobs')).filter(job => job.id !== id)).toEqual(priorJobs);
});

test('shows a real within-mesh triangle crossing without a slicer or a project edit', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const overlap = facets.replace(/^vertex (\d+) (\d+) (\d+)$/gm, (_, x, y, z) => `vertex ${Number(x) + 7} ${Number(y) + 6} ${Number(z) + 5}`);
  const file = { ...cube, name: 'crossing-shells.stl', buffer: Buffer.from(`solid crossing\n${facets}${overlap}endsolid crossing\n`, 'ascii') };
  await importFile(page, file, 'Import model');
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  await review.getByRole('button', { name: 'Run mesh detail review', exact: true }).click();
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  await expect(findings.getByText(/Surface crossing confirmed between triangles f:\d+ and f:\d+ in this mesh\./)).toBeVisible({ timeout: 35_000 });
  await expect(review.getByText(/These searches are not collision clearance checks and do not assess containment or solid interference\./)).toBeVisible();
  await expect(findings.getByText('Noncoplanar contacts between objects: not applicable (one object on this plate).', { exact: true })).toBeVisible();
  expect(await readJson<Project>(page, path)).toEqual(before);
  expect((await readJson<Job[]>(page, '/jobs')).map(job => job.kind).sort()).toEqual(['import', 'printability']);
});
