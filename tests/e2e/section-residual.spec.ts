import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { cube } from './support/cube';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { libraryImport } from './support/ui';

type Schemas = components['schemas'];
type Job = Schemas['Job'];
type Project = Schemas['Project'];
type SectionResidual = { geometryRevision: string } & (
  { state: 'observed'; sample: number; zMm: number; boundsMm: { min: [number, number]; max: [number, number] }; areaMm2: number }
  | { state: 'unconfirmed' } | { state: 'unavailable'; reason: string }
);

const profile: Schemas['PreparationProfile'] = {
  id: 'fixture-pla', label: 'Fixture PLA', engine: 'fixture', variant: 'fixture-v1', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};
const profileBinding = { engine: profile.engine, id: profile.id, profileHash: profile.profileHash };
const shortCube = { ...cube, name: 'synthetic-10mm-high.stl',
  buffer: Buffer.from(cube.buffer.toString('ascii').replace(/^vertex (\d+) (\d+) 20$/gm, 'vertex $1 $2 10'), 'ascii'),
};
const caption = 'Localized narrow section cue';
const negative = 'No localized narrow section cue found in these samples.';

test('§9.6: Prepare shows a read-only localized section cue only for its bound mesh', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const projectId = await libraryImport(page, 'Section residual fixture');
  const path = `/projects/${projectId}` as const;
  await page.getByRole('main').getByRole('button', { name: 'Add files', exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(shortCube);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();

  const before = await readJson<Project>(page, path);
  const history = await readJson<unknown[]>(page, `${path}/history`);
  const jobs = await readJson<Job[]>(page, '/jobs');
  const { currentRevision: revision, scene: { plates: [first, second], objects: [model, other] } } = before;
  expect(revision).toBe(2);
  expect(first.objectIds).toEqual([model.objectId]);
  expect(second.objectIds).toEqual([other.objectId]);
  expect(other.geometryRevision).not.toBe(model.geometryRevision);
  expect(jobs.map(job => job.kind)).toEqual(['import', 'import']);

  // Control only the profile advertisement and mesh-review exchange. Import and project readbacks
  // are real. Arm one review response per click; block and record every other write after import.
  const reviewPath = `${path}/printability-reviews` as const;
  const reports = new Map<string, Job>();
  const unexpectedWrites: string[] = [];
  let armed: Job | undefined;
  await page.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    if (request.method() === 'GET') {
      if (pathname === `${API}/profiles`) return route.fulfill({ json: [profile] });
      const report = reports.get(pathname);
      if (report) return route.fulfill({ json: report });
    }
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    if (armed && isRequest(reviewPath, 'POST')(request)) {
      const report = armed;
      armed = undefined;
      reports.set(`${API}/jobs/${report.id}`, report);
      return route.fulfill({ status: 202, json: { ...report, state: 'queued', attempts: 0, result: null } });
    }
    unexpectedWrites.push(`${request.method()} ${pathname}`);
    await route.abort('blockedbyclient');
  });

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  await expect(plate).toHaveValue(first.id);
  await expect(page.getByRole('combobox', { name: 'Effective profile', exact: true })).toHaveValue(profile.id);
  const review = page.getByRole('region', { name: 'Printability review', exact: true });
  const run = review.getByRole('button', { name: 'Run mesh detail review', exact: true });
  const findings = review.getByRole('group', { name: 'Mesh detail findings', exact: true });
  const cue = review.getByText(caption, { exact: true });
  const noCue = review.getByText(negative, { exact: true });
  const notAssessed = findings.getByText(/^Localized narrow sections: not assessed/i);
  const witnessText = review.getByText(/\b(?:120\.124|7\.143)\b/);
  await expect(run).toBeEnabled();
  await expect(findings).toHaveCount(0);
  expect(unexpectedWrites).toEqual([]);

  async function runReport(target: Schemas['Plate'], sectionResidual?: SectionResidual, reportRevision = revision) {
    const object = before.scene.objects.find(item => item.objectId === target.objectIds[0])!;
    const [min, max] = object.bounds as number[][];
    const job: Job = {
      id: `ui-only-section-${reports.size + 1}`, kind: 'printability', state: 'completed',
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:02Z', attempts: 1, cancelRequested: false, error: null,
      result: {
        binding: { projectId, revision: reportRevision, plate: target.id, profile: profileBinding },
        method: 'mesh-detail-v2', stale: false, profileNote: null,
        hints: { outerWallWidthMm: 0.42, firstLayerHeightMm: 0.2, supportsEnabled: false },
        objects: [{ objectId: object.objectId, componentCount: 1, aboveFirstLayerCount: 0,
          components: [{ id: 'c:0', triangles: 12, boundsMm: { min, max } }],
          sectionReview: { state: 'sampled', planes: 7, examinedIslands: 7, narrowIslands: 0 },
          surfaceCrossing: { state: 'unconfirmed', geometryRevision: object.geometryRevision, testedPairs: 0 },
          ...(sectionResidual && { sectionResidual }),
        }],
      },
    };
    await expect(run).toBeEnabled();
    armed = job;
    const [queued, completed] = await Promise.all([
      page.waitForResponse(r => isRequest(reviewPath, 'POST')(r.request()), { timeout: 12_000 }),
      page.waitForResponse(r => isRequest(`/jobs/${job.id}`, 'GET')(r.request()), { timeout: 12_000 }),
      run.click(),
    ]);
    expect(queued.status()).toBe(202);
    expect(queued.request().postDataJSON()).toEqual({ expectedRevision: revision, plate: target.id, profile: profileBinding });
    expect(completed.status()).toBe(200);
    await expect(review.getByRole('status')).toContainText(/completed\s+Mesh detail review/);
  }

  const observed = {
    state: 'observed', geometryRevision: model.geometryRevision, sample: 3, zMm: 7.142857,
    boundsMm: { min: [120.12354, 121.98749], max: [120.41274, 124.65463] }, areaMm2: 0.76362,
  } satisfies SectionResidual;
  await test.step('Render the sibling witness with rounded placed coordinates and advisory limits', async () => {
    await runReport(first, observed);
    await expect(findings.getByRole('heading', { name: model.name, exact: true })).toBeVisible();
    await expect(findings.getByText('Connected mesh components: 1', { exact: true })).toBeVisible();
    await expect(cue).toBeVisible();
    await expect(findings.getByText(/placed\s+(?:XY|\(X, Y\)).*120\.124\D+121\.987\D+120\.413\D+124\.655\b.*mm/i)).toBeVisible();
    await expect(findings.getByText(/Sample 3 of 7.*\bZ\s*=\s*7\.143\s*mm\b/)).toBeVisible();
    const caveat = findings.getByText(/not a wall-thickness measurement/i);
    await expect(caveat).toBeVisible();
    await expect(caveat).toContainText(/does not predict supports/i);
    await expect(noCue).toHaveCount(0);
  });

  async function expectNoWitness() {
    await expect(cue).toHaveCount(0);
    await expect(witnessText).toHaveCount(0);
  }

  await test.step('Do not reuse the witness across plates, revisions, or mesh hashes', async () => {
    await plate.selectOption(second.id);
    await expect(page.getByRole('region', { name: 'Geometry review', exact: true })
      .getByText(`Plate ${second.id} · Revision ${revision}`, { exact: true })).toBeVisible();
    await expect(findings).toHaveCount(0);
    await expectNoWitness();
    expect(reports.size).toBe(1);
    expect(unexpectedWrites).toEqual([]);

    // Even with stale:false and the right mesh hash, the completed result has the wrong project revision.
    await runReport(second, { ...observed, geometryRevision: other.geometryRevision }, revision - 1);
    await expect(review.getByText(/This report is stale or does not match the current selection/)).toBeVisible();
    await expect(findings).toHaveCount(0);
    await expectNoWitness();

    // Correct plate/revision/profile and object ID, but a witness from the first plate's mesh.
    await runReport(second, observed);
    await expect(findings.getByRole('heading', { name: other.name, exact: true })).toBeVisible();
    await expect(notAssessed).toBeVisible();
    await expectNoWitness();
    await expect(noCue).toHaveCount(0);
  });

  await test.step('Distinguish an unconfirmed search from unavailable and older reports', async () => {
    const geometryRevision = other.geometryRevision;
    await runReport(second, { state: 'unconfirmed', geometryRevision });
    await expect(noCue).toBeVisible();
    await expectNoWitness();

    await runReport(second, { state: 'unavailable', geometryRevision, reason: 'region-budget' });
    await expect(findings.getByText(/^Localized narrow section check: unavailable \(work limit\)/i)).toBeVisible();
    await expect(noCue).toHaveCount(0);
    await expectNoWitness();

    await runReport(second); // A mesh-detail-v2 report written before sectionResidual existed.
    await expect(notAssessed).toBeVisible();
    await expect(noCue).toHaveCount(0);
    await expectNoWitness();
  });

  await expect(review.getByRole('link', { name: /^Download/ })).toHaveCount(0);
  expect(await readJson<Project>(page, path)).toEqual(before);
  expect(await readJson<unknown[]>(page, `${path}/history`)).toEqual(history);
  expect(await readJson<Job[]>(page, '/jobs')).toEqual(jobs);
  expect(reports.size).toBe(6);
  expect(unexpectedWrites, 'Only explicitly clicked mesh reviews may POST; no slices, saves, or other writes').toEqual([]);
});
