import type { Route } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type NoncoplanarContact = { geometryRevision: string; broadSteps: number; testedPairs: number } & (
  { state: 'contact'; contactKind: 'point' | 'segment'; faceIndices: [number, number]; componentIndices: [number, number] } |
  { state: 'unconfirmed' } |
  { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' }
);
type ComponentRow = { id: string; triangles: number; boundsMm: { min: number[]; max: number[] } };
type MeshDetailResult = { objects: Array<{
  objectId: string;
  componentCount: number;
  components: ComponentRow[] | null;
  surfaceCrossing?: unknown;
  coplanarOverlap?: unknown;
  noncoplanarContact?: NoncoplanarContact;
}> };

type Vertex = readonly [number, number, number];
type Face = readonly [Vertex, Vertex, Vertex];
function stl(name: string, faces: Face[]) {
  return {
    name, triangles: faces.length,
    file: { name: `${name}.stl`, mimeType: 'model/stl', buffer: Buffer.from([
      'solid synthetic_contact',
      ...faces.flatMap(face => [
        // Import derives normals from these ordered corners.
        'facet normal 0 0 0', 'outer loop',
        ...face.map(([x, y, z]) => `vertex ${x + 118} ${y + 118} ${z}`), 'endloop', 'endfacet',
      ]),
      'endsolid synthetic_contact', '',
    ].join('\n'), 'ascii') },
  };
}

const a = [[0, 0, 0], [4, 0, 0], [0, 4, 0]] as const;
const b = [[1, 1, 0], [2, 1, 0], [1, 1, 2]] as const;
const [a0, a1] = a, [, b1, b2] = b;
// The connectors join f:0 -> f:2 -> f:3 -> f:1 by shared edges. f:0 and f:1
// have no common vertex; B's edge from (1,1,0) to (2,1,0) lies inside A.
const folded = stl('folded-segment', [a, b, [a0, a1, b2], [a1, b2, b1]]);
// Equal bounds, but the only pair meets along its welded edge.
const hinge = stl('welded-hinge', [a, [a1, a0, b2]]);
const fixtures = [folded, hinge];
const pairCount = (triangles: number) => triangles * (triangles - 1) / 2;

const labels = {
  segment: 'Noncoplanar contact in this mesh confirmed: line segment contact between triangles f:0 (component c:0) and f:1 (component c:0).',
  unconfirmed: 'No noncoplanar contact confirmed in this mesh. Not a clearance check.',
  notAssessed: 'Noncoplanar contact in this mesh: not assessed in this report.',
  incomplete: 'Noncoplanar contact search in this mesh incomplete (time limit). Not a clearance check.',
};
const projections = [
  'omitted field', 'mismatched digest', 'impossible counts', 'same pair claimed by crossing', 'deadline',
  'legacy impossible face', 'legacy empty component inventory', 'legacy impossible singleton label order', 'legacy null component inventory',
] as const;
type Projection = (typeof projections)[number];

// The native catalog rejects unqualified paths before probing installations.
const slicerPaths = new Map<string, string | undefined>();
test.beforeAll(() => {
  for (const key of ['STUDIO_BAMBU_BIN', 'STUDIO_ORCA_BIN']) {
    slicerPaths.set(key, process.env[key]);
    process.env[key] = 'no-native-engine-for-noncoplanar-contact';
  }
});
test.afterAll(() => {
  for (const [key, value] of slicerPaths) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
});

// The shared fixture denies browser and worker egress. Allow only the local
// reads used by this flow, and one POST per explicit import/review click.
const localReads = /^\/(?:auth\/session|events|profiles|operations|bookmarks|assets\/[^/]+|jobs(?:\/[^/]+)?|projects(?:\/[^/]+(?:\/history)?)?)$/;

// Runs with the real Studio and mesh worker in desktop and phone projects.
test('§9.6: Prepare confirms within-mesh noncoplanar segment contact but excludes a welded hinge', async ({ page, context, studio }) => {
  let allowedPost: `/${string}` | null = null;
  const posts: string[] = [];
  const unexpected: string[] = [];
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method()) && localReads.test(pathname.slice(API.length))) return route.fallback();
    if (allowedPost && isRequest(allowedPost, 'POST')(request)) {
      posts.push(allowedPost);
      allowedPost = null;
      return route.fallback();
    }
    unexpected.push(`${request.method()} ${pathname}`);
    await route.abort('blockedbyclient');
  });

  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  for (const [i, { file }] of fixtures.entries()) {
    await page.getByRole('main').getByRole('button', { name: i === 0 ? 'Import model' : 'Add files', exact: true }).click();
    const form = page.locator('form.upload');
    await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
    allowedPost = '/imports';
    await form.getByRole('button', { name: 'Import model', exact: true }).click();
    await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
    await expect(page.getByText(`REV ${i + 1}`, { exact: true })).toBeVisible();
  }

  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  const history = await readJson(page, `${path}/history`);
  const priorJobs = await readJson<Job[]>(page, '/jobs');
  const { currentRevision: revision, scene: { plates, objects } } = before;
  expect(before.id).toBe(projectId);
  expect(revision).toBe(fixtures.length);
  expect(objects).toHaveLength(fixtures.length);
  expect(plates.map(plate => plate.objectIds)).toEqual(objects.map(model => [model.objectId]));
  expect(new Set(objects.map(model => model.geometryRevision)).size).toBe(fixtures.length);
  expect(priorJobs.map(({ kind, state }) => [kind, state])).toEqual(fixtures.map(() => ['import', 'completed']));
  const [foldedTarget, hingeTarget] = fixtures.map(({ name, triangles }, i) => {
    const model = objects[i];
    expect(model).toMatchObject({ name, kind: 'mesh', bounds: [[118, 118, 0], [122, 122, 2]], geometryReport: { triangles, components: 1 } });
    return { model, triangles, plateId: plates[i].id, hasContact: i === 0 };
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const geometry = page.getByRole('region', { name: 'Geometry review', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const witness = review.getByText(/^Noncoplanar contact in this mesh confirmed\b/);
  const reviewPath = `${path}/printability-reviews` as const;
  const savedReviews = new Map<string, Job>();
  await expect(review.getByText(/These searches are not collision clearance checks and do not assess containment or solid interference\./)).toBeVisible();
  await expect(findings).toHaveCount(0);

  async function selectPlate(id: string) {
    await plate.selectOption(id);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${id} · Revision ${revision}`);
    await expect(findings).toHaveCount(0);
    await expect(witness).toHaveCount(0);
    expect(posts).toHaveLength(fixtures.length + savedReviews.size);
  }

  async function expectContactCopy(state: keyof typeof labels) {
    // Soft copy checks let the frozen SPA exercise all real receipts and guards too.
    await expect.soft(findings.getByText(labels[state], { exact: true })).toBeVisible({ timeout: 1_500 });
    if (state !== 'segment') await expect.soft(witness).toHaveCount(0, { timeout: 1_000 });
    for (const other of ['unconfirmed', 'notAssessed', 'incomplete'] as const) {
      if (state !== other) await expect.soft(findings.getByText(labels[other], { exact: true })).toHaveCount(0, { timeout: 1_000 });
    }
  }

  async function runReview(target: typeof foldedTarget, projection?: Projection) {
    const { model, triangles, plateId, hasContact } = target;
    const { geometryRevision } = model;
    await expect(plate).toHaveValue(plateId);
    await expect(run).toBeEnabled();
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(r => r.json() as Promise<Job>);
    const jobRoute = `${studio.origin}${API}/jobs/*`;
    let browserSource: Job | undefined;
    async function projectJob(route: Route) {
      const request = route.request();
      if (request.method() !== 'GET' || !isRequest(`/jobs/${(await queuedJob).id}`, 'GET')(request)) return route.fallback();
      const original = await route.fetch({ maxRedirects: 0 });
      if (!original.ok()) return route.fulfill({ response: original });
      const source = await original.json() as Job;
      const result = source.result as MeshDetailResult | null | undefined;
      const item = result?.objects?.[0];
      const audit = item?.noncoplanarContact;
      if (!result || source.state !== 'completed' || item?.objectId !== model.objectId || audit?.state !== 'contact') {
        return route.fulfill({ response: original });
      }
      const projected = { ...item };
      switch (projection) {
        case 'omitted field': delete projected.noncoplanarContact; break;
        case 'mismatched digest': projected.noncoplanarContact = { ...audit, geometryRevision: hingeTarget.model.geometryRevision }; break;
        case 'impossible counts': projected.noncoplanarContact = { ...audit, broadSteps: pairCount(triangles) + 1 }; break;
        case 'same pair claimed by crossing':
          projected.surfaceCrossing = { state: 'crossing', geometryRevision, testedPairs: 1, faceIndices: audit.faceIndices };
          // A different face pair is not part of the conflict and should still render.
          projected.coplanarOverlap = { state: 'overlap', geometryRevision, testedPairs: 1, faceIndices: [2, 3] };
          break;
        case 'deadline':
          projected.noncoplanarContact = { state: 'incomplete', reason: 'deadline', geometryRevision, broadSteps: 0, testedPairs: 0 };
          break;
        case 'legacy impossible face': projected.noncoplanarContact = { ...audit, faceIndices: [0, 60_000] }; break;
        case 'legacy empty component inventory':
          // Removing the only row must not turn the exact four-face bound into the global cap.
          projected.components = [];
          projected.noncoplanarContact = { ...audit, faceIndices: [0, 4] };
          break;
        case 'legacy impossible singleton label order': {
          const row = item.components?.[0];
          if (!row) return route.fulfill({ response: original });
          // Both labels are individually in range, but singleton c:1 at f:3 cannot
          // start after c:2 at f:2. The synthetic rows isolate that ordering check.
          projected.components = [3, 1, 1].map((size, i) => ({ ...row, id: `c:${i}`, triangles: size }));
          projected.componentCount = projected.components.length;
          projected.noncoplanarContact = { ...audit, faceIndices: [2, 3], componentIndices: [2, 1] };
          break;
        }
        case 'legacy null component inventory': projected.components = null; break;
      }
      browserSource = source;
      return route.fulfill({ response: original, json: { ...source, result: { ...result, objects: [projected] } } });
    }
    // The projection applies only to this review's completed browser GET. The
    // click, POST, worker, and direct APIRequestContext receipt are all real.
    if (projection) await page.route(jobRoute, projectJob);
    try {
      allowedPost = reviewPath;
      const [queued] = await Promise.all([response, run.click()]);
      expect(queued.status()).toBe(202);
      expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: plateId, profile: null });
      const { id } = await queuedJob;
      expect(savedReviews.has(id)).toBe(false);
      const status = review.getByRole('status');
      const completed = /completed\s+Mesh detail review/;
      // Prove the real receipt reached the projection even if malformed readback breaks rendering.
      if (projection) await expect.poll(() => browserSource?.id, { timeout: 35_000 }).toBe(id);
      else await expect(status).toHaveText(completed, { timeout: 35_000 });
      const saved = await readJson<Job>(page, `/jobs/${id}`);
      expect(saved).toMatchObject({ id, state: 'completed', kind: 'printability', result: {
        method: 'mesh-detail-v2', stale: false, hints: null, profileNote: 'no_profile',
        binding: { projectId, revision, plate: plateId, profile: null },
        placedNoncoplanarContact: { state: 'not-applicable', broadSteps: 0, testedPairs: 0 },
        objects: [{ objectId: model.objectId, componentCount: 1, components: [{ id: 'c:0', triangles }],
          surfaceCrossing: { state: 'unconfirmed', geometryRevision }, coplanarOverlap: { state: 'unconfirmed', geometryRevision },
          coplanarContact: { state: 'unconfirmed', geometryRevision } }],
      } });
      const audit = (saved.result as MeshDetailResult).objects[0].noncoplanarContact!;
      expect(audit, `${model.name}: saved within-mesh receipt`).toStrictEqual({
        geometryRevision, broadSteps: expect.any(Number),
        ...(hasContact ? { state: 'contact', testedPairs: expect.any(Number), contactKind: 'segment', faceIndices: [0, 1], componentIndices: [0, 0] }
          : { state: 'unconfirmed', testedPairs: 0 }),
      });
      const { broadSteps, testedPairs } = audit;
      expect(Number.isSafeInteger(broadSteps) && Number.isSafeInteger(testedPairs) &&
        (hasContact ? 1 : 0) <= testedPairs && testedPairs <= broadSteps && broadSteps <= pairCount(triangles), 'bounded search counters').toBe(true);
      if (projection) expect(browserSource, 'Completed browser GET was projected from the unchanged saved receipt').toEqual(saved);
      savedReviews.set(id, saved);

      if (projection) await expect(status).toHaveText(completed);
      await expect(findings.getByText(`Plate ${plateId} · Revision ${revision}`, { exact: true })).toBeVisible();
      await expect(findings.getByRole('heading', { name: model.name, exact: true })).toBeVisible();
      if (projection === 'legacy empty component inventory' || projection === 'legacy null component inventory') {
        await expect.soft(findings.getByText('Mesh component inventory unavailable in this report.', { exact: true })).toBeVisible({ timeout: 1_500 });
        await expect.soft(findings.getByText(/^(?:Connected mesh components:|Component c:|Components starting above the nominal first layer:)/)).toHaveCount(0, { timeout: 1_000 });
        await expect(run).toBeEnabled();
      } else {
        const count = projection === 'legacy impossible singleton label order' ? 3 : 1;
        await expect(findings.getByText(`Connected mesh components: ${count}`, { exact: true })).toBeVisible();
      }
      if (projection === 'same pair claimed by crossing') {
        await expect(findings.getByText('Coplanar overlap confirmed between triangles f:2 and f:3 in this mesh.', { exact: true })).toBeVisible();
        await expect.soft(findings.getByText('Surface crossing confirmed between triangles f:0 and f:1 in this mesh.', { exact: true })).toHaveCount(0, { timeout: 1_000 });
        await expect.soft(findings.getByText('Surface crossings: not assessed in this report.', { exact: true })).toBeVisible({ timeout: 1_500 });
      } else await expect(findings.getByText(/^Surface crossing confirmed\b/)).toHaveCount(0);
      await expectContactCopy(projection === 'deadline' ? 'incomplete' : projection ? 'notAssessed' : hasContact ? 'segment' : 'unconfirmed');
      await expect(page.getByRole('button', { name: /^(Apply\b|Slice plate$|Review printer and AMS$|Start (simulated )?print$)/i })).toHaveCount(0);
    } finally {
      if (projection) await page.unroute(jobRoute, projectJob);
    }
  }

  await test.step('Confirm the exact segment between f:0 and f:1 in one connected component', () => runReview(foldedTarget));
  await test.step('Hide the report on plate switch; the welded hinge is unconfirmed', async () => {
    await selectPlate(hingeTarget.plateId);
    await runReview(hingeTarget);
  });

  await selectPlate(foldedTarget.plateId);
  for (const projection of projections) {
    await test.step(`Browser readback: ${projection}`, async () => {
      if (!projection.startsWith('legacy ')) return runReview(foldedTarget, projection);
      const projectRoute = `${studio.origin}${API}${path}`;
      let legacyRead = false;
      await page.route(projectRoute, async route => {
        if (!isRequest(path, 'GET')(route.request())) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const project = await original.json() as Project;
        const model = project.scene.objects.find(object => object.objectId === foldedTarget.model.objectId);
        if (model) {
          delete model.geometryReport;
          legacyRead = true;
        }
        return route.fulfill({ response: original, json: project });
      });
      try {
        await page.reload();
        await expect(run).toBeEnabled();
        expect(legacyRead, 'Browser reloaded the project without its mesh summary').toBe(true);
        await runReview(foldedTarget, projection);
        if (projection === 'legacy impossible face') await expect(findings.getByText(/\bf:60000\b/)).toHaveCount(0);
      } finally {
        await page.unroute(projectRoute);
      }
    });
  }

  await test.step('Only explicit imports and reviews wrote; project, history and saved receipts are unchanged', async () => {
    expect(await readJson<Project>(page, path)).toEqual(before);
    expect(await readJson(page, `${path}/history`)).toEqual(history);
    const jobs = await readJson<Job[]>(page, '/jobs');
    const byId = (a: Job, b: Job) => a.id.localeCompare(b.id);
    expect(jobs.sort(byId)).toEqual([...priorJobs, ...savedReviews.values()].sort(byId));
    expect(savedReviews.size).toBe(fixtures.length + projections.length);
    expect(posts).toEqual([...fixtures.map(() => '/imports'), ...Array.from(savedReviews, () => reviewPath)]);
    expect(unexpected, 'No implicit reviews, edits, slicing, printer or provider requests').toEqual([]);
  });
});
