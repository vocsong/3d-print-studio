import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { execFileSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type SceneObject = components['schemas']['SceneObject'];
type Witness = { objectId: string; geometryRevision: string; faceIndex: number };
type PlacedCrossing = { broadSteps: number; testedPairs: number } & (
  { state: 'crossing'; witnesses: [Witness, Witness] } | { state: 'unconfirmed' } |
  { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' } | { state: 'not-applicable' }
);
type Projection = 'legacy' | 'missing geometry' | 'mismatched geometry';

const referenceName = 'Flat reference';
const probeName = 'Placed probe';
const move = '1 0 0 0 1 0 0 0 1';
// The reference is in z=8, x+y<=220. At x=105 its chord is y=[100,115].
// Probe f:1 cuts z=8 over y=[104,112] on plate 1 and [115,123] on plate 2.
// Probe f:0 is a decoy outside the reference's bounds, keeping the witness ordinal observable.
const placements = [
  { id: '1', name: 'Strict crossing', transform: `${move} 105 100 0`, bounds: [[105, 100, 0], [105, 146, 16]] },
  { id: '2', name: 'Endpoint touch', transform: `${move} 105 111 0`, bounds: [[105, 111, 0], [105, 157, 16]] },
  { id: '3', name: 'Coplanar face touch', transform: '0 0 -1 0 1 0 1 0 0 102 102 8', bounds: [[102, 102, 8], [118, 148, 8]] },
  { id: '4', name: 'Separated', transform: `${move} 150 100 0`, bounds: [[150, 100, 0], [150, 146, 16]] },
];

function synthetic3mf() {
  const modelPart = '3D/3dmodel.model';
  const mesh = (id: number, name: string, vertices: number[][], faces: number[][]) =>
    `<object id="${id}" name="${name}" type="model"><mesh><vertices>${vertices.map(([x, y, z]) =>
      `<vertex x="${x}" y="${y}" z="${z}"/>`).join('')}</vertices><triangles>${faces.map(([a, b, c]) =>
      `<triangle v1="${a}" v2="${b}" v3="${c}"/>`).join('')}</triangles></mesh></object>`;
  const instance = (id: number, index: number) => `<model_instance><metadata key="object_id" value="${id}"/>` +
    `<metadata key="instance_id" value="${index}"/></model_instance>`;
  // Standard core geometry with only the recognized plate/instance metadata; no profiles, scripts or toolpaths.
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
      mesh(2, probeName, [[0, 38, 0], [0, 30, 16], [0, 46, 16], [0, 8, 0], [0, 0, 16], [0, 16, 16]], [[0, 1, 2], [3, 4, 5]]) +
      `</resources><build>${placements.map(({ transform }) => `<item objectid="1" transform="${move} 100 100 8"/>` +
        `<item objectid="2" transform="${transform}"/>`).join('')}</build></model>`,
    'Metadata/model_settings.config': `<config>${placements.map(({ id, name }, i) => `<plate><metadata key="plater_id" value="${id}"/>` +
      `<metadata key="plater_name" value="${name}"/>${instance(1, i)}${instance(2, i)}</plate>`).join('')}</config>`,
  };
  // Same BytesIO/zipfile packing pattern as the Python 3MF fixtures; no disk input or third-party ZIP library.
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
  return { name: 'placed-crossing.3mf', mimeType: 'model/3mf', buffer };
}

// A relative executable path is rejected by the real catalog, before any native probe.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-placed-crossing';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

function checkPlacedCrossing(job: Job, objects: SceneObject[], state: 'crossing' | 'unconfirmed', label: string) {
  const finding = job.result?.placedCrossing as PlacedCrossing | undefined;
  const counters = { broadSteps: expect.any(Number), testedPairs: expect.any(Number) };
  expect.soft(finding, `${label}: authoritative placed-crossing receipt`).toEqual(state === 'crossing' ? {
    state, ...counters, witnesses: objects.map(({ objectId, geometryRevision }, faceIndex) => ({ objectId, geometryRevision, faceIndex })),
  } : { state, ...counters });
  if (finding) {
    expect.soft(Number.isSafeInteger(finding.broadSteps) && Number.isSafeInteger(finding.testedPairs) &&
      (state === 'crossing' ? 1 : 0) <= finding.testedPairs && finding.testedPairs <= finding.broadSteps,
    `${label}: bounded search counters`).toBe(true);
  }
}

const externalActionPath = new RegExp(`^${API}/(?:printers|print-intents|attempts|job-actions|maintenance|ai|generations|sources|discovery)(?:/|$)`);

test('Prepare reviews placed object crossings, not endpoint or face contact or separation', async ({ page, context, studio }) => {
  let allowedPost: `/${string}` | null = null;
  const posts: string[] = [];
  const unexpected: string[] = [];
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (!externalActionPath.test(path) && ['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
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
  expect(new Set(scene.objects.map(model => model.objectId)).size).toBe(8);
  const [crossing, ...controls] = placements.map(({ id, name, bounds }, i) => {
    const objectIds = scene.plates[i].objectIds;
    const objects = scene.objects.filter(model => objectIds.includes(model.objectId));
    expect(objectIds).toEqual(objects.map(model => model.objectId));
    expect(objects).toMatchObject([
      { name: referenceName, kind: 'mesh', bounds: [[100, 100, 8], [120, 120, 8]], geometryReport: { triangles: 1 } },
      { name: probeName, kind: 'mesh', bounds, geometryReport: { triangles: 2 } },
    ]);
    expect(objects[0].geometryRevision).not.toBe(objects[1].geometryRevision);
    return { id, name, objects };
  });
  expect(new Set(scene.objects.map(model => model.geometryRevision)).size).toBe(2);

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Slice plate', exact: true })).toHaveCount(0);
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const confirmed = findings.getByRole('heading', { name: 'Crossing between objects confirmed', exact: true });
  const witness = findings.getByText(/^Transverse crossing between Flat reference\b.*\bf:0\b.*Placed probe\b.*\bf:1\b/);
  const unconfirmed = findings.getByText(/^No transverse crossing confirmed between objects\b/);
  const unassessed = findings.getByText('Crossings between objects: not assessed in this report.', { exact: true });
  const reviewPath = `${path}/printability-reviews` as const;
  const reviewIds: string[] = [];
  await expect(findings).toHaveCount(0);

  async function selectPlate(id: string) {
    await plate.selectOption(id);
    await expect(page.getByRole('region', { name: 'Geometry review', exact: true }).getByRole('status'))
      .toHaveText(`Plate ${id} · Revision ${revision}`);
    await expect(findings).toHaveCount(0);
    await expect(confirmed).toHaveCount(0);
    await expect(run).toBeEnabled();
    expect(posts).toHaveLength(1 + reviewIds.length);
    expect(unexpected, 'Plate selection must not review, slice, edit or contact a printer or provider').toEqual([]);
  }

  async function runReview(target: typeof crossing, projection?: Projection) {
    await expect(plate).toHaveValue(target.id);
    await expect(run).toBeEnabled();
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(async r => (await r.json()) as Job);
    let browserSource: Job | undefined;
    let changed = false;
    if (projection) {
      // Alter only this review's completed browser GET. The POST, worker, saved
      // result and APIRequestContext read below remain authoritative.
      await page.route(`${studio.origin}${API}/jobs/*`, async route => {
        const request = route.request();
        if (request.method() !== 'GET' || !isRequest(`/jobs/${(await queuedJob).id}`, 'GET')(request)) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const source = await original.json() as Job;
        if (source.state !== 'completed' || !source.result) return route.fulfill({ response: original });
        const result = { ...source.result };
        const finding = result.placedCrossing as PlacedCrossing | undefined;
        if (projection === 'legacy') {
          changed = Object.hasOwn(result, 'placedCrossing');
          delete result.placedCrossing;
        } else if (finding?.state === 'crossing' && Array.isArray(finding.witnesses) && finding.witnesses.length === 2) {
          const [first, second] = finding.witnesses;
          const { objectId, faceIndex } = second;
          const witness = { objectId, faceIndex, ...(projection === 'mismatched geometry' ? { geometryRevision: first.geometryRevision } : {}) };
          result.placedCrossing = { ...finding, witnesses: [first, witness] };
          changed = true;
        }
        browserSource = source;
        await route.fulfill({ response: original, json: { ...source, result } });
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
      method: 'mesh-detail-v2', stale: false, hints: null, profileNote: 'no_profile',
      binding: { projectId, revision, plate: target.id, profile: null },
      objects: target.objects.map(({ objectId, geometryRevision }) => ({ objectId, surfaceCrossing: { state: 'unconfirmed', geometryRevision } })),
    } });
    await expect(findings.getByText(`Plate ${target.id} · Revision ${revision}`, { exact: true })).toBeVisible();
    for (const model of target.objects) await expect(findings.getByRole('heading', { name: model.name, exact: true })).toBeVisible();
    if (projection) {
      expect(job, 'Unintercepted read matches the original completed browser receipt').toEqual(browserSource);
      expect.soft(changed, `Completed browser GET projected: ${projection}`).toBe(true);
    }
    return job;
  }

  // Keep baseline feature failures soft so the real controls and side-effect checks still execute.
  await test.step('Confirm a strict crossing between two placed objects, with both names and original faces', async () => {
    checkPlacedCrossing(await runReview(crossing), crossing.objects, 'crossing', crossing.name);
    await expect.soft(confirmed, 'Plate-level crossing heading').toBeVisible({ timeout: 2_000 });
    await expect.soft(witness, 'Cross-object witness names both objects and faces').toBeVisible({ timeout: 2_000 });
    await expect(unconfirmed).toHaveCount(0);
    await expect(unassessed).toHaveCount(0);
  });

  for (const control of controls) {
    await test.step(`${control.name}: plate selection hides the old review; only an explicit review is unconfirmed`, async () => {
      await selectPlate(control.id);
      checkPlacedCrossing(await runReview(control), control.objects, 'unconfirmed', control.name);
      await expect.soft(findings.getByText(/^No transverse crossing confirmed between objects\b.*not a (?:collision )?clearance check\b/i),
        'Unconfirmed is not a clearance check').toBeVisible({ timeout: 2_000 });
      await expect(confirmed).toHaveCount(0);
      await expect(unassessed).toHaveCount(0);
    });
  }

  await selectPlate(crossing.id);
  for (const projection of ['legacy', 'missing geometry', 'mismatched geometry'] as const) {
    await test.step(`${projection}: withhold the browser witness while the stored receipt stays intact`, async () => {
      checkPlacedCrossing(await runReview(crossing, projection), crossing.objects, 'crossing', projection);
      await expect.soft(unassessed).toBeVisible({ timeout: 2_000 });
      await expect(confirmed).toHaveCount(0);
      await expect(witness).toHaveCount(0);
      await expect(unconfirmed).toHaveCount(0);
    });
  }

  await test.step('Project and history stay unchanged; no other jobs or requests', async () => {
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
