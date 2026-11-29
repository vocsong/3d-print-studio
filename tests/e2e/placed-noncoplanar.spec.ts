// §9.6 real mesh-detail receipts on isolated loopback plates.
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { execFileSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
type Witness = { objectId: string; geometryRevision: string; faceIndex: number };
type PlacedNoncoplanarContact = { broadSteps: number; testedPairs: number } & (
  { state: 'contact'; contactKind: 'point' | 'segment'; witnesses: [Witness, Witness] } |
  { state: 'unconfirmed' | 'not-applicable' } |
  { state: 'incomplete'; reason: 'deadline' | 'broad-budget' | 'exact-budget' }
);

const reference = 'Flat reference';
const probe = 'Upright probe';
const identity = '1 0 0 0 1 0 0 0 1';
// At x=105, z=8 the reference spans y=[100,115]. Probe chords in plate order:
// [115,119] endpoint, [103,111] edge in plane, [105,109] strict interior crossing.
const placements = [
  { id: '1', name: 'Point contact', y: 113, z: 0, contactKind: 'point' },
  { id: '2', name: 'Segment contact', y: 103, z: 8, contactKind: 'segment' },
  { id: '3', name: 'Transverse crossing', y: 103, z: 0, contactKind: null },
] as const;

function synthetic3mf() {
  const modelPart = '3D/3dmodel.model';
  const triangle = (id: number, name: string, vertices: number[][]) =>
    `<object id="${id}" name="${name}" type="model"><mesh><vertices>${vertices.map(([x, y, z]) =>
      `<vertex x="${x}" y="${y}" z="${z}"/>`).join('')}</vertices><triangles>` +
    '<triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>';
  const instance = (id: number, i: number) => `<model_instance><metadata key="object_id" value="${id}"/>` +
    `<metadata key="instance_id" value="${i}"/></model_instance>`;
  // Inert core geometry and recognized plate/instance metadata only. Every corner and translation is exact.
  const parts = {
    '[Content_Types].xml': '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
      '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
      '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>' +
      '<Default Extension="config" ContentType="application/xml"/></Types>',
    '_rels/.rels': '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
      '<Relationship Id="model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"' +
      ` Target="/${modelPart}"/></Relationships>`,
    [modelPart]: '<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" unit="millimeter"><resources>' +
      triangle(1, reference, [[0, 0, 0], [20, 0, 0], [0, 20, 0]]) +
      triangle(2, probe, [[0, 0, 0], [0, 8, 0], [0, 4, 16]]) +
      `</resources><build>${placements.map(({ y, z }) => `<item objectid="1" transform="${identity} 100 100 8"/>` +
        `<item objectid="2" transform="${identity} 105 ${y} ${z}"/>`).join('')}</build></model>`,
    'Metadata/model_settings.config': `<config>${placements.map(({ id, name }, i) =>
      `<plate><metadata key="plater_id" value="${id}"/><metadata key="plater_name" value="${name}"/>` +
      `${instance(1, i)}${instance(2, i)}</plate>`).join('')}</config>`,
  };
  const python = join(resolve(__dirname, '../..'), '.venv', ...(process.platform === 'win32' ? ['Scripts', 'python.exe'] : ['bin', 'python']));
  const buffer = execFileSync(python, ['-I', '-B', '-c', [
    'import io, json, sys, zipfile',
    'data = io.BytesIO()',
    'with zipfile.ZipFile(data, "w") as archive:',
    '    for name, text in json.load(sys.stdin).items():',
    '        archive.writestr(name, text)',
    'sys.stdout.buffer.write(data.getvalue())',
  ].join('\n')], { input: JSON.stringify(parts), windowsHide: true, timeout: 5_000 });
  return { name: 'placed-noncoplanar.3mf', mimeType: 'model/3mf', buffer };
}

// A relative path is rejected by the catalog before any native probe.
let originalBambuBin: string | undefined;
test.beforeAll(() => {
  originalBambuBin = process.env.STUDIO_BAMBU_BIN;
  process.env.STUDIO_BAMBU_BIN = 'no-native-engine-for-placed-noncoplanar';
});
test.afterAll(() => {
  if (originalBambuBin === undefined) delete process.env.STUDIO_BAMBU_BIN;
  else process.env.STUDIO_BAMBU_BIN = originalBambuBin;
});

const forbiddenApi = new RegExp(`^${API}/(?:printers|print-intents|attempts|job-actions|maintenance|ai|generations|sources|discovery|projects/[^/]+/slices)(?:/|$)`);
type Projection = 'missing audit' | 'mismatched witness revision' | 'contradictory pair' | 'legacy impossible ordinal';

// Runs in both desktop and phone projects using the real offline worker.
test('Prepare distinguishes noncoplanar point and segment contacts from a transverse crossing', async ({ page, context, studio }) => {
  let allowedPost: `/${string}` | null = null;
  const unexpected: string[] = [];
  await context.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (!forbiddenApi.test(path) && ['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (allowedPost && isRequest(allowedPost, 'POST')(request)) {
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
  const { currentRevision: revision, scene } = before;
  expect(scene.plates.map(({ id, name }) => ({ id, name }))).toEqual(placements.map(({ id, name }) => ({ id, name })));
  expect(new Set(scene.plates.flatMap(plate => plate.objectIds)).size).toBe(6);
  const targets = placements.map((target, i) => {
    const objects = scene.plates[i].objectIds.map(id => scene.objects.find(model => model.objectId === id)!);
    const { y, z } = target;
    expect(objects).toMatchObject([
      { name: reference, kind: 'mesh', bounds: [[100, 100, 8], [120, 120, 8]], geometryReport: { triangles: 1 } },
      { name: probe, kind: 'mesh', bounds: [[105, y, z], [105, y + 8, z + 16]], geometryReport: { triangles: 1 } },
    ]);
    expect(objects[0].geometryRevision).not.toBe(objects[1].geometryRevision);
    return { ...target, objects };
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByText(/^No verified slicer profile is installed/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Slice plate', exact: true })).toHaveCount(0);
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const confirmed = findings.getByRole('heading', { name: 'Noncoplanar contact between objects confirmed', exact: true });
  const witness = findings.getByText(/^Noncoplanar (?:point|segment) contact between /);
  const unconfirmed = findings.getByText('No noncoplanar contact confirmed between objects in this search. Not a collision clearance check.', { exact: true });
  const unassessed = findings.getByText('Noncoplanar contacts between objects: not assessed in this report.', { exact: true });
  const reviewPath = `${path}/printability-reviews` as const;
  const reviewIds: string[] = [];
  await expect(findings).toHaveCount(0);
  await expect.soft(review.getByText(/do not assess noncoplanar point or edge contact/)).toHaveCount(0, { timeout: 1_000 });

  async function runReview(target: (typeof targets)[number], projection?: Projection) {
    const legacyRoute = `${studio.origin}${API}${path}`;
    let legacyRead = false;
    if (projection === 'legacy impossible ordinal') {
      await page.route(legacyRoute, async route => {
        if (route.request().method() !== 'GET') return route.fallback();
        const response = await route.fetch({ maxRedirects: 0 });
        if (!response.ok()) return route.fulfill({ response });
        const project = await response.json() as Project;
        const first = project.scene.objects.find(model => model.objectId === target.objects[0].objectId);
        if (first) {
          delete first.geometryReport;
          legacyRead = true;
        }
        return route.fulfill({ response, json: project });
      });
      await page.reload();
      await expect(run).toBeEnabled();
      expect(legacyRead).toBe(true);
    }
    if (await plate.inputValue() !== target.id) {
      await plate.selectOption(target.id);
      await expect(findings).toHaveCount(0);
    }
    const response = page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()));
    const queuedJob = response.then(r => r.json() as Promise<Job>);
    const jobRoute = `${studio.origin}${API}/jobs/*`;
    let browserSource: Job | undefined;
    if (projection) {
      // Project only this job's completed browser GET, never the worker or the saved API receipt.
      await page.route(jobRoute, async route => {
        if (route.request().method() !== 'GET' || !isRequest(`/jobs/${(await queuedJob).id}`, 'GET')(route.request())) return route.fallback();
        const original = await route.fetch({ maxRedirects: 0 });
        if (!original.ok()) return route.fulfill({ response: original });
        const source = await original.json() as Job;
        const audit = source.result?.placedNoncoplanarContact as PlacedNoncoplanarContact | undefined;
        if (source.state !== 'completed' || audit?.state !== 'contact' || !Array.isArray(audit.witnesses) ||
            audit.witnesses.length !== 2) return route.fulfill({ response: original });
        const result = { ...source.result };
        const [a, b] = audit.witnesses;
        if (projection === 'missing audit') delete result.placedNoncoplanarContact;
        else if (projection === 'mismatched witness revision') result.placedNoncoplanarContact = { ...audit, witnesses: [a, { ...b, geometryRevision: a.geometryRevision }] };
        else if (projection === 'contradictory pair') result.placedCoplanar = audit;
        else result.placedNoncoplanarContact = { ...audit, witnesses: [{ ...a, faceIndex: 60_000 }, b] };
        browserSource = source;
        return route.fulfill({ response: original, json: { ...source, result } });
      });
    }
    allowedPost = reviewPath;
    const [queued] = await Promise.all([response, run.click()]);
    expect(queued.status()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: target.id, profile: null });
    const { id } = await queuedJob;
    reviewIds.push(id);
    await expect(review.getByRole('status')).toHaveText(/completed\s+Mesh detail review/, { timeout: 35_000 });
    const saved = await readJson<Job>(page, `/jobs/${id}`);
    const { contactKind, objects } = target;
    const witnesses = objects.map(({ objectId, geometryRevision }) => ({ objectId, geometryRevision, faceIndex: 0 }));
    expect(saved).toMatchObject({ id, state: 'completed', kind: 'printability', result: {
      method: 'mesh-detail-v2', stale: false, hints: null, profileNote: 'no_profile',
      binding: { projectId, revision, plate: target.id, profile: null },
      objects: objects.map(({ objectId }) => ({ objectId })),
      placedCrossing: contactKind ? { state: 'unconfirmed' } : { state: 'crossing', witnesses },
    } });
    const audit = saved.result?.placedNoncoplanarContact as PlacedNoncoplanarContact | undefined;
    expect(audit, `${target.name}: saved noncoplanar audit`).toStrictEqual({
      ...(contactKind ? { state: 'contact', contactKind, witnesses } : { state: 'unconfirmed' }),
      broadSteps: expect.any(Number), testedPairs: expect.any(Number),
    });
    const { broadSteps, testedPairs } = audit!;
    // Own counters; the worker's 0.60 s allowance is not a browser wall-clock assertion.
    expect(Number.isSafeInteger(broadSteps) && Number.isSafeInteger(testedPairs) &&
      (contactKind ? 1 : 0) <= testedPairs && testedPairs <= Math.min(broadSteps, 12_000) && broadSteps <= 60_000).toBe(true);
    await expect(findings.getByText(`Plate ${target.id} · Revision ${revision}`, { exact: true })).toBeVisible();

    if (contactKind && !projection) {
      await expect(confirmed).toBeVisible();
      await expect(witness).toContainText(`Noncoplanar ${contactKind} contact between ${reference} (Object 1, f:0) and ${probe} (Object 2, f:0)`);
    } else {
      await expect.soft(confirmed).toHaveCount(0, { timeout: 1_000 });
      await expect.soft(witness).toHaveCount(0, { timeout: 1_000 });
    }
    if (!contactKind && !projection) await expect(unconfirmed).toBeVisible();
    else await expect(unconfirmed).toHaveCount(0);
    if (projection) {
      await expect.soft(unassessed).toBeVisible({ timeout: 1_000 });
      if (projection === 'contradictory pair') {
        await expect.soft(findings.getByText('Coplanar relations between objects: not assessed in this report.', { exact: true })).toBeVisible({ timeout: 1_000 });
      }
      expect(browserSource, 'Projected browser GET came from this saved completed job').toEqual(saved);
      await page.unroute(jobRoute);
      if (projection === 'legacy impossible ordinal') await page.unroute(legacyRoute);
    } else await expect(unassessed).toHaveCount(0);
  }

  for (const target of targets) await test.step(target.name, () => runReview(target));
  for (const projection of ['missing audit', 'mismatched witness revision', 'contradictory pair', 'legacy impossible ordinal'] as const) {
    await test.step(`${projection} is not assessed`, () => runReview(targets[0], projection));
  }
  expect(await readJson<Project>(page, path)).toEqual(before);
  expect(await readJson(page, `${path}/history`)).toEqual(history);
  const jobs = await readJson<Job[]>(page, '/jobs');
  expect(jobs.filter(job => job.kind === 'import').map(job => job.state)).toEqual(['completed']);
  expect(jobs.filter(job => job.kind !== 'import').map(job => job.id).sort()).toEqual([...reviewIds].sort());
  expect(unexpected, 'No implicit reviews, edits, slices, printer or provider requests').toEqual([]);
});
