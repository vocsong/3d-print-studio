import type { Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type SceneObject = components['schemas']['SceneObject'];
type MeshDetailResult = { objects: Array<{ coplanarOverlap?: unknown }> };

const firstFace = [[118, 118, 0], [138, 118, 0], [118, 138, 0]];
function twoTriangles(name: string, secondFace: number[][]) {
  return {
    name: `${name}.stl`, mimeType: 'model/stl',
    buffer: Buffer.from([
      'solid test_mesh',
      ...[firstFace, secondFace].flatMap(face => [
        'facet normal 0 0 1', 'outer loop', ...face.map(p => `vertex ${p.join(' ')}`), 'endloop', 'endfacet',
      ]),
      'endsolid test_mesh', '',
    ].join('\n'), 'ascii'),
  };
}

// f:0 occupies x + y <= 256. f:1 has no common vertices and spans both sides of that diagonal.
const overlap = twoTriangles('coplanar-overlap', [[122, 122, 0], [137, 122, 0], [122, 137, 0]]);
// Same overall bounds, and the triangles' boxes overlap, but the faces share only the diagonal edge.
const seam = twoTriangles('coplanar-seam', [[138, 118, 0], [138, 138, 0], [118, 138, 0]]);
const noOverlap = 'No coplanar overlap confirmed in this search. Not a clearance check.';

// A relative executable path is refused by the real catalog. Only this Playwright worker
// and its private API process inherit the override; no native slicer is needed or probed.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-coplanar-overlap';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

async function importFile(page: Page, file: typeof overlap, trigger: 'Import model' | 'Add files') {
  await page.getByRole('main').getByRole('button', { name: trigger, exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
}

test('§9.6: Prepare confirms coplanar overlap, not a shared seam, on the bound mesh', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  await importFile(page, overlap, 'Import model');
  await importFile(page, seam, 'Add files');
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();

  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  const history = await readJson(page, `${path}/history`);
  const priorJobs = await readJson<Job[]>(page, '/jobs');
  const { currentRevision: revision, scene: { plates: [first, second], objects: [overlapping, touching] } } = before;
  expect(revision).toBe(2);
  expect(before.scene.plates.map(plate => plate.objectIds)).toEqual([[overlapping.objectId], [touching.objectId]]);
  expect(overlapping.geometryRevision).not.toBe(touching.geometryRevision);
  for (const model of [overlapping, touching]) {
    expect(model).toMatchObject({ bounds: [[118, 118, 0], [138, 138, 0]], geometryReport: { triangles: 2 } });
  }
  expect(priorJobs.map(job => job.kind)).toEqual(['import', 'import']);

  const reviewPath = `${path}/printability-reviews` as const;
  const unexpectedWrites: string[] = [];
  const reviewIds: string[] = [];
  let allowReview = false;
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (allowReview && isRequest(reviewPath, 'POST')(request)) {
      allowReview = false;
      return route.fallback();
    }
    unexpectedWrites.push(`${request.method()} ${new URL(request.url()).pathname}`);
    await route.abort('blockedbyclient');
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const witness = findings.getByText(/^Coplanar overlap confirmed\b/);
  await expect(findings).toHaveCount(0);

  async function runReview(plateId: string, model: SceneObject, legacy = false) {
    await expect(plate).toHaveValue(plateId);
    await expect(run).toBeEnabled();
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(async r => (await r.json()) as Job);
    if (legacy) {
      // Compatibility only: omit the new field from this real completed job's browser
      // readback. Neither the two worker checks above nor the stored receipt is altered.
      await page.route(`${studio.origin}${API}/jobs/*`, async route => {
        const { id } = await queuedJob;
        if (!isRequest(`/jobs/${id}`, 'GET')(route.request())) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const job = await original.json() as Job;
        if (job.state !== 'completed' || !job.result) return route.fulfill({ response: original });
        const result = job.result as MeshDetailResult;
        delete result.objects[0].coplanarOverlap;
        return route.fulfill({ response: original, json: job });
      });
    }
    allowReview = true;
    const [queued] = await Promise.all([response, run.click()]);
    expect(queued.status()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: plateId, profile: null });
    const { id } = await queuedJob;
    reviewIds.push(id);
    await expect(review.getByRole('status')).toHaveText(/completed\s+Mesh detail review/, { timeout: 35_000 });
    const job = await readJson<Job>(page, `/jobs/${id}`);
    expect(job).toMatchObject({ id, state: 'completed', kind: 'printability', result: {
      binding: { projectId, revision, plate: plateId, profile: null }, method: 'mesh-detail-v2', stale: false,
      objects: [{ objectId: model.objectId, surfaceCrossing: { state: 'unconfirmed', geometryRevision: model.geometryRevision } }],
    } });
    await expect(findings.getByText(`Plate ${plateId} · Revision ${revision}`, { exact: true })).toBeVisible();
    await expect(findings.getByRole('heading', { name: model.name, exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: /^(Apply\b|Slice plate$|Review printer and AMS$|Start (simulated )?print$)/i })).toHaveCount(0);
    return (job.result as MeshDetailResult).objects[0].coplanarOverlap;
  }

  // Soft feature checks keep the negative control and side-effect assertions running on the old build.
  await test.step('Report a positive-area witness with original face ordinals, not a transverse crossing', async () => {
    expect.soft(await runReview(first.id, overlapping), 'real overlap receipt').toEqual({
      state: 'overlap', geometryRevision: overlapping.geometryRevision, testedPairs: 1, faceIndices: [0, 1],
    });
    await expect.soft(findings.getByText(/^Coplanar overlap confirmed\b.*\bf:0\b.*\bf:1\b/)).toBeVisible({ timeout: 2_000 });
    await expect(findings.getByText('No transverse crossing confirmed in this search. Not a clearance check.', { exact: true })).toBeVisible();
    await expect(findings.getByText(/^Surface crossing confirmed\b/)).toHaveCount(0);
    await expect(findings.getByText(noOverlap, { exact: true })).toHaveCount(0);
    await expect(review.getByText(/^These findings do not establish printability\./)).toBeVisible();
  });

  await test.step('Hide the witness on plate change; shared-edge contact is only unconfirmed', async () => {
    await plate.selectOption(second.id);
    await expect(findings).toHaveCount(0);
    expect.soft(await runReview(second.id, touching), 'real seam receipt').toEqual({
      state: 'unconfirmed', geometryRevision: touching.geometryRevision, testedPairs: 1,
    });
    await expect.soft(findings.getByText(noOverlap, { exact: true })).toBeVisible({ timeout: 2_000 });
    await expect(witness).toHaveCount(0);
  });

  await test.step('A legacy readback without the field is not assessed, not unconfirmed', async () => {
    await runReview(second.id, touching, true);
    await expect.soft(findings.getByText('Coplanar overlaps: not assessed in this report.', { exact: true })).toBeVisible({ timeout: 2_000 });
    await expect(findings.getByText(noOverlap, { exact: true })).toHaveCount(0);
    await expect(witness).toHaveCount(0);
  });

  expect(await readJson<Project>(page, path)).toEqual(before);
  expect(await readJson(page, `${path}/history`)).toEqual(history);
  const jobs = await readJson<Job[]>(page, '/jobs');
  expect(jobs.filter(job => !reviewIds.includes(job.id))).toEqual(priorJobs);
  expect(jobs.filter(job => job.kind === 'printability').map(job => job.id).sort()).toEqual([...reviewIds].sort());
  expect(reviewIds).toHaveLength(3);
  expect(unexpectedWrites, 'No implicit reviews, edits, slices, or print requests').toEqual([]);
});
