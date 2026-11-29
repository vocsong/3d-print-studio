import { randomUUID } from 'node:crypto';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { cube } from './support/cube';

type Project = { currentRevision: number; scene: { objects: Array<{ objectId: string; geometryRevision: string; bounds?: number[][] }>; plates: { id: string }[] } };
type Job = { id: string; state: string; result?: { previewId: string } };
const profile = { id: 'fixture-p2s', engine: 'fixture', label: 'Nominal 256 mm fixture', material: 'PLA',
  bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2, profileHash: 'fixture-p2s',
  buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] } };
const fits = 'All placed object bounds are within the nominal build envelope.';
const spills = 'Placed bounds extend outside the nominal build envelope.';

test('§9.6: Prepare checks the selected profile against saved near-envelope placement', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const stl = cube.buffer.toString('ascii');
  const shifted = (delta: number, name: string) => ({ ...cube, name,
    buffer: Buffer.from(stl.replace(/^vertex (\d+) /gm, (_, x: string) => `vertex ${(Number(x) + delta).toFixed(2)} `), 'ascii'),
  });
  const files = [shifted(117.99, 'Inside cube.stl'), shifted(118.01, 'Spill cube.stl')];
  for (const [i, file] of files.entries()) {
    await page.getByRole('button', { name: i === 0 ? 'Import model' : 'Add files', exact: true }).click();
    const form = page.locator('form.upload');
    await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(file);
    await form.getByRole('button', { name: 'Import model', exact: true }).click();
    await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
    await expect(page.getByText(`REV ${i + 1}`, { exact: true })).toBeVisible();
  }
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const path = `/projects/${projectId}` as const;
  const prev = await readJson<Project>(page, path);
  expect(prev.scene.objects[0].bounds?.[1]?.[0]).toBeCloseTo(255.99, 3);
  expect(prev.scene.objects[1].bounds?.[1]?.[0]).toBeCloseTo(256.01, 3);
  expect(prev.currentRevision).toBe(2);
  const [insidePlate, spillPlate] = prev.scene.plates;
  expect(spillPlate.id).not.toBe(insidePlate.id);
  // Only the profile advertisement is synthetic; import, placements, review state and edits are real.
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [profile,
    { ...profile, id: 'fixture-narrow', label: 'Narrow fixture', profileHash: 'narrow',
      buildEnvelopeMm: { min: [0, 120, 0], max: [255, 256, 256] } },
    { ...profile, id: 'fixture-legacy', label: 'Legacy fixture', profileHash: 'legacy', buildEnvelopeMm: undefined },
  ] }));
  let slices = 0;
  page.on('request', request => { if (isRequest(`${path}/slices`, 'POST')(request)) slices++; });
  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  const review = page.getByRole('region', { name: 'Geometry review', exact: true });
  const fit = review.getByRole('group', { name: 'Bed fit by placed bounds' });
  const preset = page.getByRole('combobox', { name: 'Effective profile' });
  const plate = page.getByRole('combobox', { name: 'Project plate' });
  await expect(preset).toHaveValue(profile.id);
  await expect(fit.getByText(fits, { exact: true })).toBeVisible();
  await expect(fit.getByText(/\(256, 256, 256\) mm$/)).toBeVisible();
  await preset.selectOption('fixture-narrow');
  await expect(fit.getByText(spills, { exact: true })).toBeVisible();
  await expect(fit.getByRole('listitem')).toHaveText(/X maximum, Y minimum$/);
  await preset.selectOption('fixture-legacy');
  await expect(review.getByText(/^Bed fit: unknown/)).toBeVisible();
  await expect(fit).toHaveCount(0);
  await preset.selectOption(profile.id);
  await plate.selectOption(spillPlate.id);
  await expect(fit.getByRole('listitem')).toHaveText(/Spill cube.*: X maximum$/);
  await plate.selectOption(insidePlate.id);
  await expect(fit.getByText(fits, { exact: true })).toBeVisible();

  const saved = prev.scene.objects[0];
  const change = await page.request.post(`${studio.origin}${API}${path}/operations/preview`, {
    headers: { Origin: studio.origin }, data: {
      commandId: randomUUID(), projectId, expectedRevision: 2, source: 'user', operation: 'move',
      selections: [{ kind: 'object', objectId: saved.objectId, geometryRevision: saved.geometryRevision }],
      parameters: { offset: [0.02, 0, 0] },
    },
  });
  expect(change.status()).toBe(202);
  const { id } = await change.json() as Job;
  await expect.poll(async () => (await readJson<Job>(page, `/jobs/${id}`)).state, { timeout: 35_000 }).toBe('completed');
  await expect(fit.getByText(fits, { exact: true })).toBeVisible();
  const preview = await readJson<Job>(page, `/jobs/${id}`);
  const applied = await page.request.post(`${studio.origin}${API}${path}/operations/apply`, {
    headers: { Origin: studio.origin }, data: { previewId: preview.result!.previewId, expectedRevision: 2 },
  });
  expect(applied.status()).toBe(200);
  await expect(review.getByText(`Plate ${insidePlate.id} · Revision 3`, { exact: true })).toBeVisible();
  await expect(fit.getByRole('listitem')).toHaveText(/Inside cube.*: X maximum$/);

  // Older records may know dimensions without knowing placement. Do not substitute them for bounds.
  await page.route(`${studio.origin}${API}${path}`, async route => {
    const response = await route.fetch();
    const record = await response.json() as Project;
    delete record.scene.objects[0].bounds;
    await route.fulfill({ response, json: record });
  });
  await page.reload();
  await expect(fit.getByText(/Bed fit is unknown for objects without placed bounds: Inside cube/)).toBeVisible();
  await expect(fit.getByText(fits, { exact: true })).toHaveCount(0);
  expect(slices).toBe(0);
});
