import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type SceneObject = components['schemas']['SceneObject'];
type ContactKind = 'point' | 'segment';
type MeshDetailResult = { objects: Array<{ coplanarContact?: unknown }> };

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

// f:0 lies on x + y <= 256. In each f:1, only the points on x + y = 256 can touch f:0.
// The point welds one vertex; the segment is strictly inside f:0's diagonal edge.
const point = twoTriangles('contact-point', [[138, 118, 0], [138, 138, 0], [130, 138, 0]]);
const segment = twoTriangles('contact-segment', [[132, 124, 0], [138, 138, 0], [124, 132, 0]]);
// The seam instead welds both endpoints of the diagonal into a shared edge, with identical overall bounds.
const seam = twoTriangles('contact-welded-seam', [[138, 118, 0], [138, 138, 0], [118, 138, 0]]);
const noContact = 'No coplanar boundary contact confirmed between components in this search. Not a clearance check.';
const notAssessed = 'Coplanar boundary contact: not assessed in this report.';

function expectedContact({ geometryRevision }: SceneObject, contactKind: ContactKind) {
  return { state: 'contact', geometryRevision, testedPairs: 1, faceIndices: [0, 1], componentIndices: [0, 1], contactKind };
}

// The real catalog rejects a relative executable before probing any native slicer.
// Only this Playwright worker and its private API process inherit the override.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-coplanar-contact';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

test('§9.6: Prepare confirms coplanar boundary contact between components, not a welded seam', async ({ page, context, studio }) => {
  let allowedPost: `/${string}` | null = null;
  const unexpectedWrites: string[] = [];
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (allowedPost && isRequest(allowedPost, 'POST')(request)) {
      allowedPost = null;
      return route.fallback();
    }
    unexpectedWrites.push(`${request.method()} ${new URL(request.url()).pathname}`);
    await route.abort('blockedbyclient');
  });

  async function importFile(file: typeof point, trigger: 'Import model' | 'Add files') {
    await page.getByRole('main').getByRole('button', { name: trigger, exact: true }).click();
    const form = page.locator('form.upload');
    await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
    allowedPost = '/imports';
    await form.getByRole('button', { name: 'Import model', exact: true }).click();
    await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  }

  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  await importFile(point, 'Import model');
  await importFile(seam, 'Add files');
  await importFile(segment, 'Add files');
  await expect(page.getByText('REV 3', { exact: true })).toBeVisible();

  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  const history = await readJson(page, `${path}/history`);
  const priorJobs = await readJson<Job[]>(page, '/jobs');
  const { currentRevision: revision, scene: { plates: [pointPlate, seamPlate, segmentPlate], objects } } = before;
  const [pointModel, seamModel, segmentModel] = objects;
  expect(revision).toBe(3);
  expect(objects).toHaveLength(3);
  expect(before.scene.plates.map(plate => plate.objectIds)).toEqual(objects.map(model => [model.objectId]));
  expect(new Set(objects.map(model => model.geometryRevision)).size).toBe(3);
  for (const model of objects) {
    expect(model).toMatchObject({ bounds: [[118, 118, 0], [138, 138, 0]], geometryReport: { triangles: 2 } });
  }
  expect(priorJobs.map(job => [job.kind, job.state])).toEqual(Array.from({ length: 3 }, () => ['import', 'completed']));

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const witness = review.getByText(/^Coplanar boundary contact confirmed\b/);
  const unconfirmed = findings.getByText(noContact, { exact: true });
  const unassessed = findings.getByText(notAssessed, { exact: true });
  const reviewPath = `${path}/printability-reviews` as const;
  const reviewIds: string[] = [];
  await expect(findings).toHaveCount(0);
  await expect(review.getByText(/^These findings do not establish printability\./)).toBeVisible();

  async function runReview(plateId: string, model: SceneObject, componentSizes: number[], omitContact = false) {
    await expect(plate).toHaveValue(plateId);
    await expect(run).toBeEnabled();
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(async r => (await r.json()) as Job);
    let projected = false;
    if (omitContact) {
      // Only the repeated review's completed browser GET loses the new field. The
      // worker, POST and independent APIRequestContext readback stay unchanged.
      await page.route(`${studio.origin}${API}/jobs/*`, async route => {
        const request = route.request();
        if (request.method() !== 'GET' || !isRequest(`/jobs/${(await queuedJob).id}`, 'GET')(request)) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const job = await original.json() as Job;
        if (job.state !== 'completed' || !job.result) return route.fulfill({ response: original });
        const result = job.result as MeshDetailResult;
        delete result.objects[0].coplanarContact;
        await route.fulfill({ response: original, json: job });
        projected = true;
      });
    }
    allowedPost = reviewPath;
    const [queued] = await Promise.all([response, run.click()]);
    expect(queued.status()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: plateId, profile: null });
    const { id } = await queuedJob;
    reviewIds.push(id);
    await expect(review.getByRole('status')).toHaveText(/completed\s+Mesh detail review/, { timeout: 35_000 });
    if (omitContact) await expect.poll(() => projected, { message: 'Completed browser GET was projected' }).toBe(true);
    const job = await readJson<Job>(page, `/jobs/${id}`);
    const { geometryRevision } = model;
    expect(job).toMatchObject({ id, state: 'completed', kind: 'printability', result: {
      binding: { projectId, revision, plate: plateId, profile: null }, method: 'mesh-detail-v2', stale: false,
      objects: [{ objectId: model.objectId, componentCount: componentSizes.length,
        components: componentSizes.map((triangles, i) => ({ id: `c:${i}`, triangles })),
        surfaceCrossing: { state: 'unconfirmed', geometryRevision }, coplanarOverlap: { state: 'unconfirmed', geometryRevision } }],
    } });
    await expect(findings.getByText(`Plate ${plateId} · Revision ${revision}`, { exact: true })).toBeVisible();
    await expect(findings.getByRole('heading', { name: model.name, exact: true })).toBeVisible();
    await expect(findings.getByText(`Connected mesh components: ${componentSizes.length}`, { exact: true })).toBeVisible();
    await expect(findings.getByText('No transverse crossing confirmed in this search. Not a clearance check.', { exact: true })).toBeVisible();
    await expect(findings.getByText('No coplanar overlap confirmed in this search. Not a clearance check.', { exact: true })).toBeVisible();
    await expect(findings.getByText(/^(Surface crossing|Coplanar overlap) confirmed\b/)).toHaveCount(0);
    await expect(page.getByRole('button', { name: /^(Apply\b|Slice plate$|Review printer and AMS$|Start (simulated )?print$)/i })).toHaveCount(0);
    return (job.result as MeshDetailResult).objects[0].coplanarContact;
  }

  // Soft checks for the new copy let the frozen SPA exercise every real receipt and guard.
  async function confirmContact(plateId: string, model: SceneObject, kind: ContactKind) {
    expect(await runReview(plateId, model, [1, 1]), `real ${kind} receipt`).toEqual(expectedContact(model, kind));
    const label = kind === 'point' ? 'point' : 'line segment';
    await expect.soft(findings.getByText(
      `Coplanar boundary contact confirmed: ${label} contact between triangles f:0 (component c:0) and f:1 (component c:1) in this mesh.`,
      { exact: true }), `${label} witness with face and component ordinals`).toBeVisible({ timeout: 2_000 });
    await expect(unconfirmed).toHaveCount(0);
    await expect(unassessed).toHaveCount(0);
  }

  await test.step('Confirm point contact even with one welded vertex', async () => {
    await confirmContact(pointPlate.id, pointModel, 'point');
  });

  await test.step('Hide the old witness on plate change; a welded seam is unconfirmed', async () => {
    await plate.selectOption(seamPlate.id);
    await expect(findings).toHaveCount(0);
    await expect(witness).toHaveCount(0);
    expect(await runReview(seamPlate.id, seamModel, [2]), 'real same-component seam receipt').toEqual({
      state: 'unconfirmed', geometryRevision: seamModel.geometryRevision, testedPairs: 0,
    });
    await expect.soft(unconfirmed, 'seam is unconfirmed, not a clearance check').toBeVisible({ timeout: 2_000 });
    await expect(unassessed).toHaveCount(0);
    await expect(witness).toHaveCount(0);
  });

  await test.step('Confirm partial-edge contact as a line segment', async () => {
    await plate.selectOption(segmentPlate.id);
    await confirmContact(segmentPlate.id, segmentModel, 'segment');
  });

  await test.step('An omitted browser report field is not assessed, not unconfirmed', async () => {
    expect(await runReview(segmentPlate.id, segmentModel, [1, 1], true), 'stored review retains contact').toEqual(
      expectedContact(segmentModel, 'segment'));
    await expect.soft(unassessed, 'missing contact field is not assessed').toBeVisible({ timeout: 2_000 });
    await expect(unconfirmed).toHaveCount(0);
    await expect(witness).toHaveCount(0);
  });

  await test.step('Only explicit imports and reviews write; project and history stay unchanged by review', async () => {
    expect(await readJson<Project>(page, path)).toEqual(before);
    expect(await readJson(page, `${path}/history`)).toEqual(history);
    const jobs = await readJson<Job[]>(page, '/jobs');
    expect(jobs.filter(job => !reviewIds.includes(job.id))).toEqual(priorJobs);
    expect(jobs.filter(job => job.kind === 'printability').map(job => job.id).sort()).toEqual([...reviewIds].sort());
    expect(reviewIds).toHaveLength(4);
    expect(unexpectedWrites, 'No implicit reviews, edits, slices, or print requests').toEqual([]);
  });
});
