import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { cube } from './support/cube';
import { libraryImport, previewEdit } from './support/ui';
import { previewBytes, previewFixture } from './support/toolpath';

type Schemas = components['schemas'];
const profile: Schemas['PreparationProfile'] = {
  id: 'fixture-pla', label: 'Fixture PLA', engine: 'bambu', variant: 'bambu-win-x64-02.09.01.70', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};

test('Prepare shows a completed slice only for its reviewed revision, plate and profile', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Slice binding fixture');
  const path = `/projects/${project}` as const;
  const openCube = { ...cube, name: 'open-20mm.stl',
    buffer: Buffer.from(cube.buffer.toString('ascii').replace(/facet normal 0 0 1\n[\s\S]*?endfacet\n/, ''), 'ascii') };
  const append = await page.request.post(`${API}/imports`, {
    headers: { Origin: studio.origin }, multipart: { file: openCube, projectId: project },
  });
  expect(append.status(), await append.text()).toBe(202);
  const { id } = await append.json() as Schemas['Job'];
  let terminal: Schemas['Job'] | undefined;
  await expect.poll(async () => {
    terminal = await readJson<Schemas['Job']>(page, `/jobs/${id}`);
    return terminal.state;
  }, { timeout: 30_000 }).not.toMatch(/^(queued|running)$/);
  expect(terminal?.state, terminal?.error?.code).toBe('completed');
  const saved = await readJson<Schemas['Project']>(page, path);
  const [first, second] = saved.scene.plates;
  expect(saved.currentRevision).toBe(2);
  expect(second.id).not.toBe(first.id);
  const expected = { expectedRevision: 2, plate: first.id, profileId: profile.id, engine: profile.engine,
    variant: profile.variant, profileHash: profile.profileHash, options: { acknowledgeGeometryOnly: false } } satisfies Schemas['SliceRequest'];
  // A direct API read of R2 doesn't advance the browser's cached R1, and the real queue must refuse R1.
  const stale = await page.request.post(`${API}${path}/slices`, { headers: { Origin: studio.origin },
    data: { ...expected, expectedRevision: 1 } });
  expect(stale.status()).toBe(409);
  expect(await stale.json()).toMatchObject({ code: 'STALE_PROJECT_REVISION' });

  // Control the profile, accepted slice and toolpath replies. The plates, project and SSE edits use the real service.
  const captured: Schemas['SliceRequest'][] = [];
  const assetId = 'ui-only-toolpaths';
  const previewBody = previewBytes();
  const completed = {
    id: 'ui-only-slice', kind: 'slice', state: 'completed', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:02Z',
    attempts: 1, cancelRequested: false, error: null,
    result: { id: 'ui-only-slice', projectId: project, revision: saved.currentRevision, projectPlate: first.id,
      plate: 1, profile, engine: { id: profile.engine, version: '02.09.01.70', variant: profile.variant,
        recipe: 'bambu-win-p2s-3mf-v1', runner: 'windows-appcontainer-v1' },
      diagnostics: { classifier: 'bambu-win-diagnostics-v1', exitCode: 0, visibleWindow: false, warnings: ['profile_default_color'] },
      assetId: 'ui-only-archive', previewAssetId: assetId, filename: 'fixture.gcode.3mf', filaments: [],
      provenance: { previewSha256: previewBody.sha256 },
      summary: { layerCount: previewFixture.layers.length, envelopeMm: [256, 256, 256], estimatedSeconds: 200, estimatedGrams: 2 } },
  } satisfies Schemas['Job'];
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [profile,
    { ...profile, id: 'fixture-petg', profileHash: 'b'.repeat(64), material: 'PETG', label: 'Fixture PETG' }] }));
  await page.route(`${studio.origin}${API}${path}/slices`, async route => {
    expect(route.request().method()).toBe('POST');
    const body = route.request().postDataJSON() as Schemas['SliceRequest'];
    captured.push(body);
    if (body.expectedRevision !== saved.currentRevision) return route.fallback();
    await route.fulfill({ status: 202, json: completed });
  });
  await page.route(`${studio.origin}${API}/jobs/${completed.id}`, route => route.fulfill({ json: completed }));
  await page.route(`${studio.origin}${API}/assets/${assetId}`, route => route.fulfill({ contentType: 'application/json', body: previewBody.body }));
  await page.goto(`/#/prepare/${project}`);
  // Wait for the revision Prepare is actually displaying, before clicking Slice.
  await expect(page.getByRole('region', { name: 'Geometry review', exact: true }).getByRole('status'))
    .toHaveText(`Plate ${first.id} · Revision 2`);
  const [admitted] = await Promise.all([
    page.waitForResponse(response => isRequest(`${path}/slices`, 'POST')(response.request())),
    page.getByRole('button', { name: 'Slice plate', exact: true }).click(),
  ]);
  expect(admitted.status()).toBe(202);
  expect(captured).toEqual([expected]);
  const preview = page.getByRole('img', { name: /^XY toolpaths/ });
  const print = page.getByRole('button', { name: 'Review printer and AMS' });
  const old = page.getByText(/^This slice is for a different revision, plate, or profile/);
  await expect(preview).toBeVisible();
  await expect(print).toBeEnabled();
  await expect(page.getByText(`PLATE ${first.id} · R2`, { exact: true })).toBeVisible();
  const diagnostics = page.getByRole('region', { name: 'Saved slicer diagnostics', exact: true });
  const message = diagnostics.getByText('No input filament colours reported; profile default used.', { exact: true });
  await expect(message).toBeVisible();

  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  await plate.selectOption(second.id);
  await expect(old).toBeVisible();
  await expect(print).toHaveCount(0);
  await expect(diagnostics).toHaveCount(0);
  await plate.selectOption(first.id);
  await expect(message).toBeVisible();
  const selection = page.getByRole('combobox', { name: 'Effective profile', exact: true });
  await selection.selectOption('fixture-petg');
  await expect(old).toBeVisible();
  await expect(preview).toHaveCount(0);
  await expect(diagnostics).toHaveCount(0);
  await selection.selectOption(profile.id);
  await expect(message).toBeVisible();

  const other = await context.newPage();
  await other.goto(`/#/workspace/${project}`);
  const subject = saved.scene.objects.find(object => object.objectId === first.objectIds[0])!;
  await other.getByRole('checkbox', { name: `Add ${subject.name} to selection`, exact: true }).check();
  await other.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('scale');
  await other.getByRole('group', { name: 'Factors' }).getByRole('spinbutton', { name: 'X', exact: true }).fill('1.5');
  await previewEdit(other, other.getByRole('button', { name: 'Preview edit', exact: true }), 2, 'user');
  await expect(preview).toBeVisible();
  await other.getByRole('button', { name: 'Apply edit', exact: true }).click();
  await expect(page.getByText('Slice binding fixture · R3', { exact: true })).toBeVisible();
  await expect(old).toBeVisible();
  await expect(print).toHaveCount(0);
  await expect(preview).toHaveCount(0);
  await expect(diagnostics).toHaveCount(0);
  await expect(old.getByRole('link', { name: 'History', exact: true })).toHaveAttribute('href', '#/history');
  expect(captured).toHaveLength(1);
  expect((await readJson<Schemas['Job'][]>(page, '/jobs')).filter(job => job.kind === 'slice')).toEqual([]);
  await other.close();
});

test('Prepare disables slicing while refreshing the saved revision and never submits on refresh', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Slice refresh fixture');
  const path = `/projects/${project}` as const;
  const endpoint = `${studio.origin}${API}${path}`;
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [profile] }));
  const captured: Schemas['SliceRequest'][] = [];
  const notForwarded = { code: 'E2E_SLICE_NOT_FORWARDED', message: 'Test did not forward this slice.', retryable: false };
  await page.route(`${endpoint}/slices`, async route => {
    if (!isRequest(`${path}/slices`, 'POST')(route.request())) return route.fallback();
    captured.push(route.request().postDataJSON());
    await route.fulfill({ status: 409, json: notForwarded });
  });

  const r1 = await readJson<Schemas['Project']>(page, path);
  expect(r1.currentRevision).toBe(1);
  const [first] = r1.scene.plates;
  const geometry = page.getByRole('region', { name: 'Geometry review', exact: true });
  const revision = geometry.getByRole('status');
  const slice = page.getByRole('button', { name: 'Slice plate', exact: true });
  const notice = page.getByText('Refreshing the saved project. Review the current revision before slicing.', { exact: true });
  await page.goto(`/#/prepare/${project}`);
  await expect(revision).toHaveText(`Plate ${first.id} · Revision 1`);
  await expect(slice).toBeEnabled();

  let released = false;
  let resume!: () => void;
  const delivery = new Promise<void>(resolve => { resume = resolve; });
  const release = () => { released = true; resume(); };
  const held = new Map<Parameters<ReturnType<typeof isRequest>>[0], Schemas['Project']>();
  await page.route(endpoint, async route => {
    const req = route.request();
    if (released || !isRequest(path, 'GET')(req)) return route.fallback();
    try {
      const response = await route.fetch({ maxRedirects: 0, timeout: 10_000 });
      if (response.ok() && !req.failure()) {
        const state = await response.json() as Schemas['Project'];
        if (state.currentRevision === 2) {
          held.set(req, state);
          try { await delivery; } finally { held.delete(req); }
        }
      }
      if (req.failure()) await route.abort('aborted');
      else if (!page.isClosed()) await route.fulfill({ response });
    } catch (error) {
      if (!req.failure() && !page.isClosed()) throw error;
    }
  });

  try {
    const file = { ...cube, name: 'refresh-append.stl',
      buffer: Buffer.from(cube.buffer.toString('ascii').replace(/^vertex (\d+) (\d+) 20$/gm, 'vertex $1 $2 10'), 'ascii') };
    const append = await page.request.post(`${API}/imports`, {
      headers: { Origin: studio.origin }, multipart: { file, projectId: project }, maxRedirects: 0,
    });
    expect(append.status()).toBe(202);
    const added = await append.json() as Schemas['Job'];
    await expect.poll(async () => (await readJson<Schemas['Job']>(page, `/jobs/${added.id}`)).state, { timeout: 30_000 })
      .toBe('completed');
    const r2 = await readJson<Schemas['Project']>(page, path);
    expect(r2.currentRevision).toBe(2);
    const [, second] = r2.scene.plates;
    await expect.poll(() => [...held].find(([req]) => !req.failure())?.[1], { timeout: 12_000 }).toEqual(r2);
    await expect(revision).toHaveText(`Plate ${first.id} · Revision 1`);
    await expect(slice, 'The real R2 read is pending while cached R1 remains on screen').toBeDisabled({ timeout: 4_000 });
    await expect(notice).toBeVisible();
    expect(captured).toEqual([]);

    release();
    await expect(revision).toHaveText(`Plate ${first.id} · Revision 2`);
    await expect(notice).toBeHidden();
    await page.getByRole('combobox', { name: 'Project plate', exact: true }).selectOption(second.id);
    await expect(revision).toHaveText(`Plate ${second.id} · Revision 2`);
    await expect(slice).toBeEnabled();
    expect(captured).toEqual([]);
    const [sent] = await Promise.all([
      page.waitForResponse(r => isRequest(`${path}/slices`, 'POST')(r.request())),
      slice.click(),
    ]);
    expect(sent.status()).toBe(409);
    expect(await sent.json()).toEqual(notForwarded);
    expect(captured).toEqual([{ expectedRevision: 2, plate: second.id, profileId: profile.id, engine: profile.engine,
      variant: profile.variant, profileHash: profile.profileHash, options: { acknowledgeGeometryOnly: false } }]);
    expect((await readJson<Schemas['Job'][]>(page, '/jobs')).filter(job => job.kind === 'slice')).toEqual([]);
  } finally { release(); }
});
