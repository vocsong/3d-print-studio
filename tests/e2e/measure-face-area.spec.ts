import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { libraryImport, navigate } from './support/ui';

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];

test('§9.2: Measure reports the placed area of a picked mesh face without editing', async ({ page, studio, isMobile }) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Measure the 20 mm cube');
  const path = `/projects/${project}` as const;
  const initial = await readJson<Project>(page, path);
  const history = await readJson(page, `${path}/history`);
  await page.getByRole('button', { name: 'Measure', exact: true }).click();
  await page.getByRole('combobox', { name: 'Measure by', exact: true }).selectOption({ label: 'Face area' });
  const viewport = page.getByLabel('Interactive 3D model view', { exact: true });
  const submit = page.getByRole('button', { name: 'Measure selection', exact: true });
  await expect(submit).toBeDisabled();

  await expect(async () => {
    await page.getByRole('button', { name: 'Top view', exact: true }).click();
    const size = await viewport.boundingBox();
    expect(size).toBeTruthy();
    // The cube is centred in the fitted top view. Offset from both diagonals
    // without relying on the canvas pixel size across desktop and phone.
    const position = { x: size!.width / 2 + size!.height / 9, y: size!.height / 2 };
    if (isMobile) await viewport.tap({ position });
    else await viewport.click({ position });
    await expect(submit).toBeEnabled({ timeout: 600 });
  }).toPass({ timeout: 12_000 });
  await expect(page.getByText('1 face selected', { exact: true })).toBeVisible();

  const [queued] = await Promise.all([
    page.waitForResponse(response => isRequest(`${path}/operations/preview`, 'POST')(response.request())),
    submit.click(),
  ]);
  expect(queued.status()).toBe(202);
  const input = queued.request().postDataJSON();
  const [object] = initial.scene.objects;
  expect(input).toMatchObject({ operation: 'measure', source: 'user', expectedRevision: initial.currentRevision,
    parameters: {}, selections: [{ objectId: object.objectId, geometryRevision: object.geometryRevision, kind: 'face_set' }] });
  expect(input.selections[0].elementIds).toEqual([expect.stringMatching(/^f:\d+$/)]);
  const job = await queued.json() as Job;

  const result = page.getByRole('region', { name: 'Face area result' });
  await expect(result.getByText('200 mm²', { exact: true })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole('button', { name: 'Apply edit', exact: true })).toHaveCount(0);
  const finished = await readJson<Job>(page, `/jobs/${job.id}`);
  expect(finished.result).toMatchObject({ measurements: { objects: [{ selectedAreaMm2: 200, surface: 'orderedMesh' }] } });

  // Switching to an edit tool doesn't make a measurement preview applyable.
  await page.getByRole('button', { name: 'Place', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Apply edit', exact: true })).toHaveCount(0);
  const denied = await page.request.post(`${studio.origin}${API}${path}/operations/apply`, {
    headers: { Origin: studio.origin }, data: { previewId: finished.result?.previewId, expectedRevision: initial.currentRevision },
  });
  expect(denied.status()).toBe(422);
  expect(await denied.json()).toMatchObject({ code: 'MEASUREMENT_ONLY' });
  await navigate(page, 'History');
  await page.getByRole('link', { name: 'Review measurement', exact: true }).click();
  await expect(result.getByText('200 mm²', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Apply edit', exact: true })).toHaveCount(0);
  await expect(page.getByText('EDIT PREVIEW', { exact: true })).toHaveCount(0);
  expect(await readJson<Project>(page, path)).toEqual(initial);
  expect(await readJson(page, `${path}/history`)).toEqual(history);
});
