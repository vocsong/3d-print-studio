import type { Locator } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Schemas = components['schemas'];
type Job = Schemas['Job'];
type Project = Schemas['Project'];
type Revision = Schemas['RevisionEntry'];
type BedReference = { min: [number, number, number]; max: [number, number, number] };
type HorizontalWitness = { objectId: string; geometryRevision: string; faceIndex: number; matrix: number[] };
type HorizontalFinding =
  | { state: 'observed'; examinedFaces: number; startedRays: number; boxVisits: number; exactTests: number; witness: HorizontalWitness }
  | { state: 'unconfirmed'; examinedFaces: number; startedRays: number; boxVisits: number; exactTests: number }
  | { state: 'incomplete'; examinedFaces: number; startedRays: number; boxVisits: number; exactTests: number;
      reason: 'face-limit' | 'ray-budget' | 'box-budget' | 'exact-budget' | 'deadline' }
  | { state: 'unavailable';
      reason: 'multi-object-plate' | 'bed-unavailable' | 'not-ordinary-mesh' | 'surface-unverified' | 'outside-bed' | 'replay-deadline' };
type Observed = Extract<HorizontalFinding, { state: 'observed' }>;
type ReviewPath = `/projects/${string}/printability-reviews`;
type PostPermit = { path: '/imports' } | { path: ReviewPath; report: Job };

const fixtures = ['horizontal-face-flat', 'horizontal-face-foot'] as const;
const bounds = [[0, 0, 0], [8, 3, 12]];
const triangles = 28;
const bed: BedReference = { min: [0, 0, 0], max: [256, 256, 256] };
const profile: Schemas['PreparationProfile'] = {
  id: 'fixture-pla', label: 'Fixture PLA', engine: 'fixture', variant: 'fixture-v1', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: bed,
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};
const profileBinding = { engine: profile.engine, id: profile.id, profileHash: profile.profileHash };
const labels = {
  observed: 'The vertical segment from the centre of down-oriented triangle f:20 to the declared bed plane meets no other triangle in this saved mesh.',
  unconfirmed: 'No qualifying sample found.',
  incomplete: 'Incomplete (time limit).',
  outsideBed: 'Unavailable (the saved mesh extends outside the bed footprint or below its plane).',
  replayDeadline: 'Unavailable (verification reached its time limit).',
  notAssessed: 'Not assessed in this report.',
};
const localReads = /^\/(?:auth\/session|events|operations|bookmarks|assets\/[^/]+|jobs(?:\/[^/]+)?|projects(?:\/[^/]+(?:\/history)?)?)$/;

// Desktop and Pixel 7 display guard for horizontalCentroidPath. The fixture profile and review
// receipts are browser-controlled; integration tests cover the real worker and parent replay.
test('§9.6: Prepare shows horizontal face sample only for its bound plate, mesh and declared bed', async ({ page, context, studio }) => {
  const reports = new Map<string, Job>();
  const posts: string[] = [];
  const blocked: string[] = [];
  let armed: PostPermit | undefined;
  await context.route(`${studio.origin}/**`, async route => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    const method = request.method();
    if (method === 'GET') {
      if (pathname === `${API}/profiles`) return route.fulfill({ json: [profile] });
      const report = reports.get(pathname);
      if (report) return route.fulfill({ json: report });
    }
    if (['GET', 'HEAD', 'OPTIONS'].includes(method) && (!pathname.startsWith('/api/') ||
        (pathname.startsWith(`${API}/`) && localReads.test(pathname.slice(API.length))))) return route.fallback();
    if (armed && isRequest(armed.path, 'POST')(request)) {
      const permit = armed;
      armed = undefined;
      posts.push(permit.path);
      if (!('report' in permit)) return route.fallback();
      const { report } = permit;
      reports.set(`${API}/jobs/${report.id}`, report);
      return route.fulfill({ status: 202, json: { ...report, state: 'queued', attempts: 0, result: null } });
    }
    blocked.push(`${method} ${pathname}`);
    await route.abort('blockedbyclient');
  });

  async function submit(permit: PostPermit, trigger: Locator) {
    const matches = isRequest(permit.path, 'POST');
    armed = permit;
    try {
      const [response] = await Promise.all([
        page.waitForResponse(r => matches(r.request()), { timeout: 12_000 }),
        trigger.click(),
      ]);
      expect(response.status()).toBe(202);
      expect(armed).toBeUndefined();
      return response;
    } finally { armed = undefined; }
  }

  await bootstrap(page, studio);
  for (const [i, name] of fixtures.entries()) {
    const main = page.getByRole('main');
    await main.getByRole('button', { name: i === 0 ? 'Import model' : 'Add files', exact: true }).click();
    const form = main.locator('form.upload');
    await form.getByLabel('Choose a model file').setInputFiles(join(__dirname, '../fixtures', `${name}.stl`));
    await submit({ path: '/imports' }, form.getByRole('button', { name: 'Import model', exact: true }));
    await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 20_000 });
    await expect(main.getByText(`REV ${i + 1}`, { exact: true })).toBeVisible();
  }

  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const reviewPath = `${path}/printability-reviews` as const;
  const [before, history, priorJobs] = await Promise.all([
    readJson<Project>(page, path), readJson<Revision[]>(page, `${path}/history`), readJson<Job[]>(page, '/jobs'),
  ]);
  const { currentRevision: revision, scene: { plates, objects } } = before;
  expect(before.id).toBe(projectId);
  expect(revision).toBe(2);
  expect(history.map(entry => entry.number)).toEqual([2, 1]);
  expect(plates).toHaveLength(fixtures.length);
  expect(objects).toHaveLength(fixtures.length);
  expect(priorJobs.map(({ kind, state }) => [kind, state])).toEqual(fixtures.map(() => ['import', 'completed']));
  const [flat, foot] = fixtures.map((name, i) => {
    const model = objects[i];
    expect(plates[i].objectIds).toEqual([model.objectId]);
    expect(model).toMatchObject({ name, kind: 'mesh', bounds, geometryReport: { triangles, components: 1, watertight: true } });
    expect(model.geometryRevision).toMatch(/^[0-9a-f]{64}$/);
    return { model, plateId: plates[i].id };
  });
  expect(flat.plateId).not.toBe(foot.plateId);
  expect(flat.model.geometryRevision).not.toBe(foot.model.geometryRevision);

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const geometry = page.getByRole('region', { name: 'Geometry review', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const sampleSection = findings.getByRole('region', { name: 'Horizontal face sample', exact: true });
  await expect(plate).toHaveValue(flat.plateId);
  await expect(page.getByRole('combobox', { name: 'Effective profile', exact: true })).toHaveValue(profile.id);
  await expect(findings).toHaveCount(0);

  async function runReport(target: typeof flat, horizontalCentroidPath?: HorizontalFinding,
    { resultPlate = target.plateId, bedReference = bed as BedReference | undefined }: {
      resultPlate?: string; bedReference?: BedReference;
    } = {}) {
    const { model: { objectId, geometryRevision, bounds }, plateId } = target;
    const [min, max] = bounds as [number[], number[]];
    const localSearch = { state: 'unconfirmed', geometryRevision, testedPairs: 0 };
    const notApplicable = { state: 'not-applicable', testedPairs: 0, broadSteps: 0 };
    const now = new Date().toISOString();
    const report: Job = {
      id: `ui-only-horizontal-centroid-${reports.size + 1}`, kind: 'printability', state: 'completed',
      createdAt: now, updatedAt: now, attempts: 1, cancelRequested: false, error: null,
      result: {
        binding: { projectId, revision, plate: resultPlate, profile: profileBinding },
        method: 'mesh-detail-v2', stale: false, profileNote: null,
        hints: { outerWallWidthMm: 0.42, firstLayerHeightMm: 0.2, supportsEnabled: false },
        placedCrossing: notApplicable, placedCoplanar: notApplicable, placedNoncoplanarContact: notApplicable,
        ...(bedReference && { bedReference }),
        ...(horizontalCentroidPath && { horizontalCentroidPath }),
        objects: [{ objectId, componentCount: 1, aboveFirstLayerCount: 0,
          components: [{ id: 'c:0', triangles, boundsMm: { min, max } }],
          sectionReview: { state: 'unavailable', reason: 'unsupported-width' },
          sectionResidual: { state: 'unavailable', reason: 'unsupported-width', geometryRevision },
          sectionSeparation: { state: 'unavailable', reason: 'unsupported-width', geometryRevision },
          surfaceCrossing: localSearch, coplanarOverlap: localSearch, coplanarContact: localSearch,
          noncoplanarContact: { ...localSearch, broadSteps: 0 },
        }],
      },
    };
    await expect(plate).toHaveValue(plateId);
    await expect(run).toBeEnabled();
    const [completed, queued] = await Promise.all([
      page.waitForResponse(r => isRequest(`/jobs/${report.id}`, 'GET')(r.request()), { timeout: 12_000 }),
      submit({ path: reviewPath, report }, run),
    ]);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: plateId, profile: profileBinding });
    expect(completed.status()).toBe(200);
    await expect(review.getByRole('status')).toHaveText(/completed\s+Mesh detail review/);
    if (resultPlate === plateId) {
      await expect(findings.getByText(`Plate ${plateId} · Revision ${revision}`, { exact: true })).toBeVisible();
      await expect(findings.getByRole('heading', { name: target.model.name, exact: true })).toBeVisible();
      await expect(findings.getByText(`Component c:0 · ${triangles} triangles`, { exact: true })).toBeVisible();
    }
  }

  async function expectSample(state: keyof typeof labels | null) {
    if (state) {
      await expect(sampleSection).toBeVisible({ timeout: 4_000 });
      await expect(sampleSection.getByText(labels[state], { exact: true })).toBeVisible({ timeout: 4_000 });
    } else {
      await expect(sampleSection).toHaveCount(0);
    }
    for (const [key, label] of Object.entries(labels)) {
      if (key !== state) await expect(review.getByText(label, { exact: true })).toHaveCount(0);
    }
    if (state === 'observed') {
      await expect(sampleSection.getByRole('heading', { name: 'Horizontal face sample', exact: true })).toBeVisible();
      await expect(sampleSection.getByText('This describes one line, not solid material or support needs.', { exact: true })).toBeVisible();
    } else {
      await expect(review.getByText('This describes one line, not solid material or support needs.', { exact: true })).toHaveCount(0);
    }
  }

  async function selectPlate(id: string) {
    await plate.selectOption(id);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${id} · Revision ${revision}`);
    await expect(findings).toHaveCount(0);
    await expectSample(null);
  }

  const observed: Observed = {
    state: 'observed', examinedFaces: 21, startedRays: 1, boxVisits: 27, exactTests: 0,
    witness: {
      objectId: flat.model.objectId, geometryRevision: flat.model.geometryRevision,
      faceIndex: 20, matrix: flat.model.matrix as number[],
    },
  };

  await test.step('Show the flat witness and its caveat before testing other states', async () => {
    await runReport(flat, observed);
    await expectSample('observed');
    await expect(review.getByRole('link', { name: /^Download/ })).toHaveCount(0);
    await expect(review.getByRole('button', { name: /^(?:Apply\b|Slice\b|Review printer\b|Start\b)/i })).toHaveCount(0);
  });

  await test.step('Hide the flat result on the foot plate; distinguish unconfirmed, incomplete, unavailable and legacy', async () => {
    await selectPlate(foot.plateId);
    await runReport(foot, { state: 'unconfirmed', examinedFaces: 28, startedRays: 2, boxVisits: 54, exactTests: 2 });
    await expectSample('unconfirmed');
    await runReport(foot, { state: 'incomplete', reason: 'deadline', examinedFaces: 5, startedRays: 1, boxVisits: 10, exactTests: 1 });
    await expectSample('incomplete');
    await runReport(foot, { state: 'unavailable', reason: 'outside-bed' });
    await expectSample('outsideBed');
    await runReport(foot, { state: 'unavailable', reason: 'replay-deadline' });
    await expectSample('replayDeadline');
    await runReport(foot); // Older mesh-detail-v2 report omitting horizontalCentroidPath.
    await expectSample('notAssessed');
  });

  await selectPlate(flat.plateId);
  const shiftedMatrix = [...(flat.model.matrix as number[])];
  shiftedMatrix[3] += 1;
  const forged: Array<[string, Observed, BedReference?]> = [
    ['witness bound to the other mesh digest', { ...observed, witness: { ...observed.witness, geometryRevision: foot.model.geometryRevision } }],
    ['witness with altered translation matrix', { ...observed, witness: { ...observed.witness, matrix: shiftedMatrix } }],
    ['witness with impossible examinedFaces count', { ...observed, examinedFaces: 20 }],
    ['report whose bedReference disagrees with the selected profile', observed, { min: [0, 0, 0], max: [200, 200, 256] }],
  ];
  for (const [label, finding, bedReference] of forged) {
    await test.step(`Withhold a ${label}`, async () => {
      await runReport(flat, finding, { bedReference });
      await expectSample('notAssessed');
    });
  }

  await test.step('Reject the entire report bound to the wrong plate despite stale:false', async () => {
    await runReport(flat, observed, { resultPlate: foot.plateId });
    await expect(review.getByText(/^This report is stale or does not match the current selection\./)).toBeVisible();
    await expect(findings).toHaveCount(0);
    await expectSample(null);
  });

  await test.step('A real move hides the current report even though the mesh digest did not change', async () => {
    await runReport(flat, observed);
    await expectSample('observed');
    expect(await readJson<Project>(page, path)).toEqual(before);
    expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(history);
    expect(await readJson<Job[]>(page, '/jobs')).toEqual(priorJobs);
    expect(blocked, 'The display review must not attempt other API work').toEqual([]);

    const { objectId, geometryRevision, meshAssetId, matrix } = flat.model;
    const offset = [6, 2, 1];
    const options = { headers: { Origin: studio.origin }, maxRedirects: 0, timeout: 8_000 };
    const preview = await page.request.post(`${studio.origin}${API}${path}/operations/preview`, { ...options, data: {
      commandId: randomUUID(), projectId, expectedRevision: revision, source: 'user', operation: 'move',
      selections: [{ kind: 'object', objectId, geometryRevision }], parameters: { offset },
    } });
    expect(preview.status()).toBe(202);
    const { id } = await preview.json() as Job;
    await expect.poll(() => readJson<Job>(page, `/jobs/${id}`), { timeout: 18_000 })
      .toMatchObject({ kind: 'edit', state: 'completed', result: { previewId: id } });
    const applied = await page.request.post(`${studio.origin}${API}${path}/operations/apply`, { ...options,
      data: { previewId: id, expectedRevision: revision },
    });
    expect(applied.status()).toBe(200);

    const moved = await readJson<Project>(page, path);
    expect(moved.currentRevision).toBe(revision + 1);
    expect(moved.scene.plates).toEqual(plates);
    expect(moved.scene.objects).toEqual([
      expect.objectContaining({ objectId, geometryRevision, meshAssetId, bounds: [[6, 2, 1], [14, 5, 13]] }), foot.model,
    ]);
    expect(moved.scene.objects[0].matrix).not.toEqual(matrix);
    await expect(plate).toHaveValue(flat.plateId);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${flat.plateId} · Revision ${revision + 1}`);
    await expect(findings).toHaveCount(0);
    await expectSample(null);

    expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual([
      expect.objectContaining({ number: revision + 1, parent: revision, operation: expect.objectContaining({
        previewId: id, operation: 'move', source: 'user', parameters: { offset },
      }) }), ...history,
    ]);
    const jobs = await readJson<Job[]>(page, '/jobs');
    expect(jobs.find(job => job.id === id)).toMatchObject({ kind: 'edit', state: 'completed' });
    expect(jobs.filter(job => job.id !== id)).toEqual(priorJobs);
  });

  expect(posts).toEqual(['/imports', '/imports', ...Array(12).fill(reviewPath)]);
  expect(blocked, 'No implicit review, edit, slice, printer or provider request').toEqual([]);
});
