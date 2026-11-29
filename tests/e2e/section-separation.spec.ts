import type { Locator } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Schemas = components['schemas'];
type Job = Schemas['Job'];
type Project = Schemas['Project'];
type Revision = Schemas['RevisionEntry'];
type SectionSeparation = { geometryRevision: string } & (
  { state: 'observed'; lowerSample: number; upperSample: number; lowerZMm: number; upperZMm: number;
    lowerRegions: number; upperRegions: number; areaMm2: number; boundsMm: { min: [number, number]; max: [number, number] } }
  | { state: 'unconfirmed' }
  | { state: 'unavailable'; reason: 'deadline' | 'multi-object-plate' | 'surface-unverified' | 'section-unavailable'
    | 'no-profile' | 'unsupported-width' | 'unsupported-topology' | 'section-budget' | 'sweep-unavailable' }
);
type Observed = Extract<SectionSeparation, { state: 'observed' }>;
type ReviewPath = `/projects/${string}/printability-reviews`;
type PostPermit = { path: '/imports' } | { path: ReviewPath; report: Job };

const fixtures = [
  { name: 'section-separation-raised', examinedIslands: 10 },
  { name: 'section-separation-grounded', examinedIslands: 13 },
];
const bounds = [[120, 122, 0], [143, 134, 8]];
const triangles = 36;
const profile: Schemas['PreparationProfile'] = {
  id: 'fixture-pla', label: 'Fixture PLA', engine: 'fixture', variant: 'fixture-v1', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};
const profileBinding = { engine: profile.engine, id: profile.id, profileHash: profile.profileHash };
const labels = {
  observed: 'Separated region in sampled model sections',
  unconfirmed: 'No separated region confirmed in these sampled model sections.',
  notAssessed: 'Sampled model section separation: not assessed in this report.',
  unavailable: 'Sampled model section separation: Unavailable (time limit).',
};
const localReads = /^\/(?:auth\/session|events|operations|bookmarks|assets\/[^/]+|jobs(?:\/[^/]+)?|projects(?:\/[^/]+(?:\/history)?)?)$/;

// This is a desktop and Pixel 7 display guard. The fixture profile and review jobs
// exist only in browser responses; integration covers the real profile and review worker.
test('§9.6: Prepare shows sampled model section separation only for its bound plate and mesh', async ({ page, context, studio }) => {
  const reports = new Map<string, Job>();
  const posts: string[] = [];
  const blocked: string[] = [];
  let armed: PostPermit | undefined;
  // Reuse the Studio browser/worker egress fences. Only a clicked import POST
  // reaches the service from the browser; every selected review is intercepted.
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
  for (const [i, { name }] of fixtures.entries()) {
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
  const [raised, grounded] = fixtures.map(({ name, examinedIslands }, i) => {
    const model = objects[i];
    expect(plates[i].objectIds).toEqual([model.objectId]);
    expect(model).toMatchObject({ name, kind: 'mesh', bounds, geometryReport: { triangles, components: 1, watertight: true } });
    expect(model.geometryRevision).toMatch(/^[0-9a-f]{64}$/);
    return { model, plateId: plates[i].id, examinedIslands };
  });
  expect(raised.plateId).not.toBe(grounded.plateId);
  expect(raised.model.geometryRevision).not.toBe(grounded.model.geometryRevision);

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const geometry = page.getByRole('region', { name: 'Geometry review', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  await expect(plate).toHaveValue(raised.plateId);
  await expect(page.getByRole('combobox', { name: 'Effective profile', exact: true })).toHaveValue(profile.id);
  await expect(findings).toHaveCount(0);

  async function runReport(target: typeof raised, sectionSeparation?: SectionSeparation, resultPlate = target.plateId,
    conflict?: 'component bounds' | 'coplanar contact work') {
    const { model: { objectId, geometryRevision, bounds }, plateId, examinedIslands } = target;
    const [min, max] = bounds as [number[], number[]];
    const localSearch = { state: 'unconfirmed', geometryRevision, testedPairs: 0 };
    const notApplicable = { state: 'not-applicable', testedPairs: 0, broadSteps: 0 };
    const now = new Date().toISOString();
    const report: Job = {
      id: `ui-only-section-separation-${reports.size + 1}`, kind: 'printability', state: 'completed',
      createdAt: now, updatedAt: now, attempts: 1, cancelRequested: false, error: null,
      result: {
        binding: { projectId, revision, plate: resultPlate, profile: profileBinding },
        method: 'mesh-detail-v2', stale: false, profileNote: null,
        hints: { outerWallWidthMm: 0.42, firstLayerHeightMm: 0.2, supportsEnabled: false },
        placedCrossing: notApplicable, placedCoplanar: notApplicable, placedNoncoplanarContact: notApplicable,
        objects: [{ objectId, componentCount: 1, aboveFirstLayerCount: 0,
          components: [{ id: 'c:0', triangles, boundsMm: { min, max: conflict === 'component bounds' ? [137, max[1], max[2]] : max } }],
          sectionReview: { state: 'sampled', planes: 7, examinedIslands, narrowIslands: 0 },
          sectionResidual: { state: 'unconfirmed', geometryRevision },
          surfaceCrossing: localSearch, coplanarOverlap: localSearch,
          coplanarContact: { ...localSearch, testedPairs: conflict === 'coplanar contact work' ? 1 : 0 },
          noncoplanarContact: { ...localSearch, broadSteps: 0 },
          ...(sectionSeparation && { sectionSeparation }),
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

  async function expectSeparation(state: keyof typeof labels | null) {
    if (state) await expect(findings.getByText(labels[state], { exact: true })).toBeVisible({ timeout: 4_000 });
    for (const [key, label] of Object.entries(labels)) {
      if (key !== state) await expect(review.getByText(label, { exact: true })).toHaveCount(0);
    }
    if (state !== 'observed') await expect(review.getByText(/^(?:Samples |Upper region:)/)).toHaveCount(0);
  }

  async function selectPlate(id: string) {
    await plate.selectOption(id);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${id} · Revision ${revision}`);
    await expect(findings).toHaveCount(0);
    await expectSeparation(null);
  }

  const observed: Observed = {
    state: 'observed', geometryRevision: raised.model.geometryRevision,
    lowerSample: 3, upperSample: 4, lowerZMm: 3, upperZMm: 4, lowerRegions: 1, upperRegions: 2,
    areaMm2: 60, boundsMm: { min: [138, 122], max: [143, 134] },
  };
  await test.step('Show the raised arch witness and its limits before testing rejection cases', async () => {
    await runReport(raised, observed);
    await expectSeparation('observed');
    await expect(findings.getByText('Samples 3 → 4 of 7 · Z = 3 → 4 mm', { exact: true })).toBeVisible();
    await expect(findings.getByText('Upper region: 60 mm² · Placed XY bounds: (138, 122) to (143, 134) mm.', { exact: true })).toBeVisible();
    await expect(findings.getByText('This check does not examine the space between samples, deposited layers or support needs.', { exact: true })).toBeVisible();
    await expect(review.getByRole('link', { name: /^Download/ })).toHaveCount(0);
    await expect(review.getByRole('button', { name: /^(?:Apply\b|Slice\b|Review printer\b|Start\b)/i })).toHaveCount(0);
  });

  await test.step('Hide the raised result on the grounded plate; distinguish unconfirmed, time limit and legacy omission', async () => {
    await selectPlate(grounded.plateId);
    const { geometryRevision } = grounded.model;
    await runReport(grounded, { state: 'unconfirmed', geometryRevision });
    await expectSeparation('unconfirmed');
    await runReport(grounded, { state: 'unavailable', reason: 'deadline', geometryRevision });
    await expectSeparation('unavailable');
    await runReport(grounded); // Older mesh-detail-v2 report, without sectionSeparation.
    await expectSeparation('notAssessed');
  });

  await selectPlate(raised.plateId);
  const forged: Array<[string, Observed]> = [
    ['same-digest witness shifted beyond the placed XY bounds', { ...observed, boundsMm: { min: [139, 122], max: [144, 134] } }],
    ['same-digest witness with reversed samples', { ...observed, lowerSample: 4, upperSample: 3, lowerZMm: 4, upperZMm: 3 }],
    ['witness bound to the other mesh digest', { ...observed, geometryRevision: grounded.model.geometryRevision }],
  ];
  for (const [label, finding] of forged) {
    await test.step(`Withhold a ${label}`, async () => {
      await runReport(raised, finding);
      await expectSeparation('notAssessed');
    });
  }

  for (const conflict of ['component bounds', 'coplanar contact work'] as const) {
    await test.step(`Withhold a witness when the same report contradicts ${conflict}`, async () => {
      await runReport(raised, observed, raised.plateId, conflict);
      await expect.soft(findings.getByText(labels.notAssessed, { exact: true })).toBeVisible({ timeout: 2_500 });
      await expect.soft(findings.getByText(labels.observed, { exact: true })).toHaveCount(0, { timeout: 1_000 });
    });
  }

  await test.step('Reject the entire report bound to the wrong plate despite stale:false', async () => {
    await runReport(raised, observed, grounded.plateId);
    await expect(review.getByText(/^This report is stale or does not match the current selection\./)).toBeVisible();
    await expect(findings).toHaveCount(0);
    await expectSeparation(null);
  });

  await test.step('A real move hides the current report even though the mesh digest did not change', async () => {
    await runReport(raised, observed);
    await expectSeparation('observed');
    expect(await readJson<Project>(page, path)).toEqual(before);
    expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(history);
    expect(await readJson<Job[]>(page, '/jobs')).toEqual(priorJobs);
    expect(blocked, 'The display review must not attempt other API work').toEqual([]);

    // Use the bed-fit spec's loopback preview/apply flow. Keep the old witness
    // inside the moved object's AABB so the revision guard matters even with the same digest.
    const { objectId, geometryRevision, meshAssetId, matrix } = raised.model;
    const offset = [10, 0, 0];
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
      expect.objectContaining({ objectId, geometryRevision, meshAssetId, bounds: [[130, 122, 0], [153, 134, 8]] }), grounded.model,
    ]);
    expect(moved.scene.objects[0].matrix).not.toEqual(matrix);
    // Let the real SSE refresh arrive; don't navigate or reload away from the report.
    await expect(plate).toHaveValue(raised.plateId);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${raised.plateId} · Revision ${revision + 1}`);
    await expect(findings).toHaveCount(0);
    await expectSeparation(null);

    expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual([
      expect.objectContaining({ number: revision + 1, parent: revision, operation: expect.objectContaining({
        previewId: id, operation: 'move', source: 'user', parameters: { offset },
      }) }), ...history,
    ]);
    const jobs = await readJson<Job[]>(page, '/jobs');
    expect(jobs.find(job => job.id === id)).toMatchObject({ kind: 'edit', state: 'completed' });
    expect(jobs.filter(job => job.id !== id)).toEqual(priorJobs);
  });

  expect(posts).toEqual(['/imports', '/imports', ...Array(11).fill(reviewPath)]);
  expect(blocked, 'No implicit review, edit, slice, printer or provider request').toEqual([]);
});
