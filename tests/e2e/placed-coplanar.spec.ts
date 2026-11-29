import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { execFileSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type SceneObject = components['schemas']['SceneObject'];
type Witness = { objectId: string; geometryRevision: string; faceIndex: number };
type Confirmed = { state: 'overlap' } | { state: 'contact'; contactKind: 'point' | 'segment' };
type Disposition = Confirmed | { state: 'unconfirmed' };
type PlacedCoplanar = { broadSteps: number; testedPairs: number } & (
  (Confirmed & { witnesses: [Witness, Witness] }) | { state: 'unconfirmed' | 'not-applicable' } |
  { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' }
);

const referenceName = 'Flat reference';
const probeName = 'Placed probe';
const move = '1 0 0 0 1 0 0 0 1';
// The reference is at z=8, x>=100, y>=100, x+y<=220. Probe f:0 is an out-of-bounds
// decoy relative to that triangle. Probe f:1 on plate 1 straddles x+y=220, on plate 2
// shares part of that edge, and on plate 3 (90° Z rotation) touches it only at (110,110).
// On plate 4 its XY box still overlaps the reference's, but x+y>=221.
const placements: { id: string; name: string; transform: string; bounds: number[][]; expected: Disposition }[] = [
  { id: '1', name: 'Area overlap', transform: `${move} 103 103 8`, bounds: [[103, 103, 8], [141, 141, 8]], expected: { state: 'overlap' } },
  { id: '2', name: 'Segment contact', transform: `${move} 106 106 8`, bounds: [[106, 106, 8], [144, 144, 8]], expected: { state: 'contact', contactKind: 'segment' } },
  { id: '3', name: 'Point contact', transform: '0 1 0 -1 0 0 0 0 1 118 110 8', bounds: [[80, 110, 8], [118, 148, 8]], expected: { state: 'contact', contactKind: 'point' } },
  { id: '4', name: 'Separated', transform: `${move} 107 106 8`, bounds: [[107, 106, 8], [145, 144, 8]], expected: { state: 'unconfirmed' } },
];

function synthetic3mf() {
  const modelPart = '3D/3dmodel.model';
  const mesh = (id: number, name: string, vertices: number[][], faces: number[][]) =>
    `<object id="${id}" name="${name}" type="model"><mesh><vertices>${vertices.map(([x, y, z]) =>
      `<vertex x="${x}" y="${y}" z="${z}"/>`).join('')}</vertices><triangles>${faces.map(([a, b, c]) =>
      `<triangle v1="${a}" v2="${b}" v3="${c}"/>`).join('')}</triangles></mesh></object>`;
  const instance = (id: number, index: number) => `<model_instance><metadata key="object_id" value="${id}"/>` +
    `<metadata key="instance_id" value="${index}"/></model_instance>`;
  // Core geometry and the same plate/instance metadata as placed-crossing.spec.ts.
  const parts = {
    '[Content_Types].xml': '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
      '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
      '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>' +
      '<Default Extension="config" ContentType="application/xml"/></Types>',
    '_rels/.rels': '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
      '<Relationship Id="model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"' +
      ` Target="/${modelPart}"/></Relationships>`,
    [modelPart]: '<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" unit="millimeter"><resources>' +
      mesh(1, referenceName, [[0, 0, 0], [20, 0, 0], [0, 20, 0]], [[0, 1, 2]]) +
      mesh(2, probeName, [[30, 30, 0], [38, 30, 0], [30, 38, 0], [0, 8, 0], [8, 0, 0], [8, 8, 0]], [[0, 1, 2], [3, 4, 5]]) +
      `</resources><build>${placements.map(({ transform }) => `<item objectid="1" transform="${move} 100 100 8"/>` +
        `<item objectid="2" transform="${transform}"/>`).join('')}</build></model>`,
    'Metadata/model_settings.config': `<config>${placements.map(({ id, name }, i) => `<plate><metadata key="plater_id" value="${id}"/>` +
      `<metadata key="plater_name" value="${name}"/>${instance(1, i)}${instance(2, i)}</plate>`).join('')}</config>`,
  };
  const repo = resolve(__dirname, '../..');
  const python = join(repo, '.venv', ...(process.platform === 'win32' ? ['Scripts', 'python.exe'] : ['bin', 'python']));
  const buffer = execFileSync(python, ['-I', '-B', '-c', [
    'import io, json, sys, zipfile',
    'data = io.BytesIO()',
    'with zipfile.ZipFile(data, "w") as archive:',
    '    for name, text in json.load(sys.stdin).items():',
    '        archive.writestr(name, text)',
    'sys.stdout.buffer.write(data.getvalue())',
  ].join('\n')], { input: JSON.stringify(parts), windowsHide: true, timeout: 5_000 });
  return { name: 'placed-coplanar.3mf', mimeType: 'model/3mf', buffer };
}

// A relative executable path is rejected by the real catalog before any native probe.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-placed-coplanar';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

function checkPlacedCoplanar(job: Job, objects: SceneObject[], expected: Disposition, label: string) {
  const finding = job.result?.placedCoplanar as PlacedCoplanar | undefined;
  const witnesses = objects.map(({ objectId, geometryRevision }, faceIndex) => ({ objectId, geometryRevision, faceIndex }));
  expect(finding, `${label}: saved placed coplanar receipt`).toEqual({
    ...expected, broadSteps: expect.any(Number), testedPairs: expect.any(Number),
    ...(expected.state === 'unconfirmed' ? {} : { witnesses }),
  });
  const { broadSteps, testedPairs } = finding!;
  expect(Number.isSafeInteger(broadSteps) && Number.isSafeInteger(testedPairs) &&
    (expected.state === 'unconfirmed' ? 0 : 1) <= testedPairs && testedPairs <= broadSteps,
  `${label}: bounded search counters`).toBe(true);
}

const forbiddenApi = new RegExp(`^${API}/(?:printers|print-intents|attempts|job-actions|maintenance|ai|generations|sources|discovery|projects/[^/]+/slices)(?:/|$)`);

// Runs once in each of the existing desktop and phone projects.
test('Prepare distinguishes coplanar overlap, segment contact, point contact and separation between placed objects', async ({ page, context, studio }) => {
  let allowedPost: `/${string}` | null = null;
  const posts: string[] = [];
  const unexpected: string[] = [];
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (!forbiddenApi.test(path) && ['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (allowedPost && isRequest(allowedPost, 'POST')(request)) {
      posts.push(allowedPost);
      allowedPost = null;
      return route.fallback();
    }
    unexpected.push(`${request.method()} ${path}`);
    await route.abort('blockedbyclient');
  });

  await bootstrap(page, studio);
  expect(await readJson(page, '/profiles')).toEqual([]);
  await page.getByRole('main').getByRole('button', { name: 'Import model', exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(synthetic3mf());
  allowedPost = '/imports';
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();

  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  const history = await readJson(page, `${path}/history`);
  const priorJobs = await readJson<Job[]>(page, '/jobs');
  expect(priorJobs.map(({ kind, state }) => [kind, state])).toEqual([['import', 'completed']]);
  expect(posts).toEqual(['/imports']);
  const { currentRevision: revision, scene } = before;
  expect(revision).toBe(1);
  expect(scene.plates.map(({ id, name }) => ({ id, name }))).toEqual(placements.map(({ id, name }) => ({ id, name })));
  expect(scene.objects).toHaveLength(8);
  expect(new Set(scene.objects.map(({ objectId }) => objectId)).size).toBe(8);
  const targets = placements.map((placement, i) => {
    const { objectIds } = scene.plates[i];
    const objects = scene.objects.filter(model => objectIds.includes(model.objectId));
    expect(objectIds).toEqual(objects.map(({ objectId }) => objectId));
    expect(objects).toMatchObject([
      { name: referenceName, kind: 'mesh', bounds: [[100, 100, 8], [120, 120, 8]], geometryReport: { triangles: 1 } },
      { name: probeName, kind: 'mesh', bounds: placement.bounds, geometryReport: { triangles: 2 } },
    ]);
    expect(objects[0].geometryRevision).not.toBe(objects[1].geometryRevision);
    return { ...placement, objects };
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Slice plate', exact: true })).toHaveCount(0);
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const geometry = page.getByRole('region', { name: 'Geometry review', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const overlap = findings.getByRole('heading', { name: 'Coplanar overlap between objects confirmed', exact: true });
  const contact = findings.getByRole('heading', { name: 'Coplanar contact between objects confirmed', exact: true });
  const witness = findings.getByText(/^Coplanar (?:positive-area overlap|(?:point|segment) contact) between /);
  const unconfirmed = findings.getByText(/^No coplanar overlap or contact confirmed between objects in this search\./);
  const unassessed = findings.getByText('Coplanar relations between objects: not assessed in this report.', { exact: true });
  const reviewPath = `${path}/printability-reviews` as const;
  const reviewIds: string[] = [];
  await expect(findings).toHaveCount(0);

  async function selectPlate(id: string) {
    await plate.selectOption(id);
    await expect(geometry.getByRole('status')).toHaveText(`Plate ${id} · Revision ${revision}`);
    await expect(findings).toHaveCount(0);
    await expect(run).toBeEnabled();
    expect(posts).toHaveLength(1 + reviewIds.length);
    expect(unexpected, 'Selection only clears the report; no reviews, slicing, printer or provider requests').toEqual([]);
  }

  type Projection = 'old report' | 'mismatched witness' | 'impossible broad count';
  async function runReview(target: (typeof targets)[number], projection?: Projection) {
    await expect(plate).toHaveValue(target.id);
    await expect(run).toBeEnabled();
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(async r => (await r.json()) as Job);
    let originalBrowserJob: Job | undefined;
    if (projection) {
      // Change only this review's completed browser GET. Do not change the POST,
      // running job, or worker receipt; readJson uses the unintercepted APIRequestContext.
      await page.route(`${studio.origin}${API}/jobs/*`, async route => {
        const request = route.request();
        if (request.method() !== 'GET' || !isRequest(`/jobs/${(await queuedJob).id}`, 'GET')(request)) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const source = await original.json() as Job;
        const finding = source.result?.placedCoplanar as PlacedCoplanar | undefined;
        if (source.state !== 'completed' || finding?.state !== 'overlap' || !Array.isArray(finding.witnesses) || finding.witnesses.length !== 2) {
          return route.fulfill({ response: original });
        }
        const result = { ...source.result };
        if (projection === 'old report') delete result.placedCoplanar;
        else if (projection === 'impossible broad count') {
          // The two objects have one and two triangles, for at most two cross-instance pairs.
          result.placedCoplanar = { ...finding, broadSteps: 3 };
        } else {
          const [first, second] = finding.witnesses;
          result.placedCoplanar = { ...finding, witnesses: [first, { ...second, geometryRevision: first.geometryRevision }] };
        }
        originalBrowserJob = source;
        return route.fulfill({ response: original, json: { ...source, result } });
      });
    }
    allowedPost = reviewPath;
    const [queued] = await Promise.all([response, run.click()]);
    expect(queued.status()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: target.id, profile: null });
    const { id } = await queuedJob;
    expect(reviewIds).not.toContain(id);
    reviewIds.push(id);
    await expect(review.getByRole('status')).toHaveText(/completed\s+Mesh detail review/, { timeout: 35_000 });
    const job = await readJson<Job>(page, `/jobs/${id}`);
    expect(job).toMatchObject({ id, state: 'completed', kind: 'printability', result: {
      method: 'mesh-detail-v2', stale: false, binding: { projectId, revision, plate: target.id, profile: null },
      objects: target.objects.map(({ objectId }) => ({ objectId })),
    } });
    checkPlacedCoplanar(job, target.objects, target.expected, target.name);
    if (projection) expect(originalBrowserJob, 'Unprojected browser source matches the saved completed job').toEqual(job);
    await expect(findings.getByText(`Plate ${target.id} · Revision ${revision}`, { exact: true })).toBeVisible();
  }

  async function expectNoWitness() {
    await expect(overlap).toHaveCount(0);
    await expect(contact).toHaveCount(0);
    await expect(witness).toHaveCount(0);
  }

  for (const [i, target] of targets.entries()) {
    await test.step(`${target.name}: only an explicit review assesses the selected plate`, async () => {
      if (i > 0) await selectPlate(target.id);
      await runReview(target);
      await expect(unassessed).toHaveCount(0);
      const expected = target.expected;
      if (expected.state === 'unconfirmed') {
        await expect(unconfirmed).toBeVisible();
        await expectNoWitness();
      } else {
        const phrase = expected.state === 'overlap' ? 'positive-area overlap' : `${expected.contactKind} contact`;
        await expect(expected.state === 'overlap' ? overlap : contact).toBeVisible();
        await expect(expected.state === 'overlap' ? contact : overlap).toHaveCount(0);
        await expect(witness).toBeVisible();
        await expect(witness).toContainText(`Coplanar ${phrase} between ${referenceName} (Object 1, f:0) and ${probeName} (Object 2, f:1)`);
        await expect(unconfirmed).toHaveCount(0);
      }
    });
  }

  await selectPlate(targets[0].id);
  for (const projection of ['old report', 'mismatched witness', 'impossible broad count'] as const) {
    await test.step(`${projection} is not assessed; the saved overlap stays intact`, async () => {
      await runReview(targets[0], projection);
      await expect(unassessed).toBeVisible();
      await expect(unconfirmed).toHaveCount(0);
      await expectNoWitness();
    });
  }

  await test.step('Only the explicit import and reviews ran; project and history are unchanged', async () => {
    expect(await readJson<Project>(page, path)).toEqual(before);
    expect(await readJson(page, `${path}/history`)).toEqual(history);
    const jobs = await readJson<Job[]>(page, '/jobs');
    expect(jobs.filter(job => !reviewIds.includes(job.id))).toEqual(priorJobs);
    expect(jobs.filter(job => job.kind === 'printability').map(job => job.id).sort()).toEqual([...reviewIds].sort());
    expect(reviewIds).toHaveLength(7);
    expect(posts).toEqual(['/imports', ...reviewIds.map(() => reviewPath)]);
    expect(unexpected, 'No implicit reviews, edits, slices, printer or provider requests').toEqual([]);
  });
});
