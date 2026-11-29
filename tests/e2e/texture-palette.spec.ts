import type { Page, Response } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { texturedCube, texturedCubeName } from './support/textured-cube';

type Project = components['schemas']['Project'];
type Job = components['schemas']['Job'];
type History = components['schemas']['RevisionEntry'][];
type Draft = { previewId: string; scene: Project['scene'] };

const swatches = [{ id: 'red-pla', color: '#FF0000' }, { id: 'blue-pla', color: '#0000FF' }];
const review = (page: Page) => page.getByRole('region', { name: 'Texture palette review' });
const apply = (page: Page) => page.getByRole('button', { name: 'Apply edit', exact: true });
const revision = (page: Page, number: number) => page.getByText(`REV ${number}`, { exact: true });

async function jobResult<T>(page: Page, queued: Job) {
  let job = queued;
  await expect.poll(async () => {
    job = await readJson<Job>(page, `/jobs/${queued.id}`);
    return job.state;
  }, { timeout: 25_000 }).not.toMatch(/^(queued|running)$/);
  expect(job.state, `${job.kind} worker: ${JSON.stringify(job.error)}`).toBe('completed');
  expect(job.result).toBeTruthy();
  return job.result as T;
}

async function seedProject(page: Page, origin: string) {
  // Upload locally and create the logical swatches through the real API before opening Workspace.
  const headers = { Origin: origin };
  const uploaded = await page.request.post(`${API}/imports`, {
    headers, multipart: { file: texturedCube, title: texturedCubeName },
  });
  expect(uploaded.status()).toBe(202);
  const { projectId, originalAssetId } = await jobResult<{ projectId: string; originalAssetId: string }>(page, await uploaded.json());
  const path = `/projects/${projectId}` as const;
  let project = await readJson<Project>(page, path);
  for (const { id, color } of swatches) {
    const expectedRevision = project.currentRevision;
    const queued = await page.request.post(API + path + '/operations/preview', { headers, data: {
      commandId: randomUUID(), projectId, expectedRevision, source: 'user', operation: 'upsertFilament',
      selections: [], parameters: { filamentId: id, color, material: 'PLA' },
    } });
    expect(queued.status()).toBe(202);
    const { previewId } = await jobResult<Draft>(page, await queued.json());
    const committed = await page.request.post(API + path + '/operations/apply', { headers, data: { previewId, expectedRevision } });
    await expect(committed).toBeOK();
    project = await committed.json();
  }
  return { project, originalAssetId };
}

function nextViewportAsset(page: Page) {
  // Arm this before the UI action. Observe the browser's fetch, not a test-side asset download.
  return page.waitForResponse(r => r.request().resourceType() === 'fetch' && r.request().method() === 'GET' &&
    new URL(r.url()).pathname.startsWith(`${API}/assets/`), { timeout: 30_000 });
}

async function expectViewportGlb(response: Response, assetId: string, attribute: 'TEXCOORD_0' | 'COLOR_0') {
  expect(new URL(response.url()).pathname).toBe(`${API}/assets/${encodeURIComponent(assetId)}`);
  expect(response.status()).toBe(200);
  expect(response.headers()['content-type']).toBe('model/gltf-binary');
  const bytes = await response.body();
  expect(bytes.toString('ascii', 0, 4)).toBe('glTF');
  const doc = JSON.parse(bytes.toString('utf8', 20, 20 + bytes.readUInt32LE(12)));
  expect(doc.meshes[0].primitives[0].attributes).toHaveProperty(attribute);
}

async function openWorkspace(page: Page, project: Project) {
  const [source] = await Promise.all([nextViewportAsset(page), page.goto(`/#/workspace/${project.id}`)]);
  await expectViewportGlb(source, project.scene.objects[0].previewAssetId, 'TEXCOORD_0');
  await expect(revision(page, project.currentRevision)).toBeVisible();
}

async function previewPalette(page: Page, project: Project) {
  const selected = project.scene.objects[0];
  await page.getByRole('checkbox', { name: `Add ${texturedCubeName} to selection`, exact: true }).check();
  await page.getByRole('button', { name: 'Material', exact: true }).click();
  await page.getByRole('combobox', { name: 'Operation', exact: true }).selectOption({ label: 'Map Texture to Filaments' });
  const palette = page.getByRole('group', { name: /^Logical palette/ });
  const preview = page.getByRole('button', { name: 'Preview edit', exact: true });
  await expect(preview).toBeDisabled();
  for (const swatch of swatches) {
    await palette.getByRole('checkbox', { name: `${swatch.id} · PLA`, exact: true }).check();
  }

  const [asset, queued] = await Promise.all([
    nextViewportAsset(page),
    page.waitForResponse(r => isRequest(`/projects/${project.id}/operations/preview`, 'POST')(r.request())),
    preview.click(),
    expect(review(page)).toBeVisible({ timeout: 25_000 }),
  ]);
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toMatchObject({
    operation: 'mapTexturePalette', source: 'user', expectedRevision: project.currentRevision,
    parameters: { filamentIds: swatches.map(swatch => swatch.id) },
    selections: [{ kind: 'object', objectId: selected.objectId, geometryRevision: selected.geometryRevision }],
  });
  const draft = await jobResult<Draft>(page, await queued.json());
  const paletteAssetId = draft.scene.objects[0].previewAssetId;
  expect(paletteAssetId).not.toBe(selected.previewAssetId);
  await expectViewportGlb(asset, paletteAssetId, 'COLOR_0');
  return { previewId: draft.previewId, paletteAssetId };
}

async function switchPreview(page: Page, label: string, assetId: string, attribute: 'TEXCOORD_0' | 'COLOR_0') {
  const [asset] = await Promise.all([
    nextViewportAsset(page), review(page).getByRole('button', { name: label, exact: true }).click(),
  ]);
  await expectViewportGlb(asset, assetId, attribute);
}

test('E07/E08: review a retained texture as logical face paint and apply the palette draft once', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const { project, originalAssetId } = await seedProject(page, studio.origin);
  const path = `/projects/${project.id}` as const;
  const [before] = project.scene.objects;
  const { currentRevision: base } = project;
  const textureAssetId = before.previewAssetId;
  expect(project.scene.objects).toHaveLength(1);
  expect(before.textureAssetId).toBe(textureAssetId);
  expect(textureAssetId).not.toBe(originalAssetId);
  expect(before.annotations).toBeUndefined();
  const priorHistory = await readJson<History>(page, `${path}/history`);

  const isApply = isRequest(`${path}/operations/apply`, 'POST');
  const applies: unknown[] = [];
  context.on('request', request => { if (isApply(request)) applies.push(request.postDataJSON()); });

  await openWorkspace(page, project);
  const { previewId, paletteAssetId } = await previewPalette(page, project);
  await expect(page.getByText('EDIT PREVIEW', { exact: true })).toBeVisible();
  await expect(review(page).getByText('11 of 12 faces newly mapped. 1 left unassigned by this edit; 0 existing assignments kept.', { exact: true })).toBeVisible();
  await expect(review(page).getByText('red-pla: 6 newly mapped', { exact: true })).toBeVisible();
  await expect(review(page).getByText('blue-pla: 5 newly mapped', { exact: true })).toBeVisible();
  await expect(review(page).getByText('Project preview only. Native filament routing for face paint is not verified.', { exact: true })).toBeVisible();
  await switchPreview(page, 'View source texture', textureAssetId, 'TEXCOORD_0');
  await switchPreview(page, 'View palette draft', paletteAssetId, 'COLOR_0');
  await expect(revision(page, base)).toBeVisible();
  expect(await readJson<History>(page, `${path}/history`)).toEqual(priorHistory);

  // Keep a second, unapplied draft in source mode when the first tab advances the revision.
  const other = await context.newPage();
  await openWorkspace(other, project);
  await previewPalette(other, project);
  await switchPreview(other, 'View source texture', textureAssetId, 'TEXCOORD_0');
  await expect(apply(other)).toBeEnabled();

  const [applied] = await Promise.all([page.waitForResponse(r => isApply(r.request())), apply(page).click()]);
  expect(applied.status()).toBe(200);
  await expect(revision(page, base + 1)).toBeVisible();
  await expect(page.getByText('MODEL VIEW', { exact: true })).toBeVisible();
  await expect(review(page)).toBeHidden();
  await expect(revision(other, base + 1)).toBeVisible();
  await expect(other.getByText('This preview used an older revision. Nothing was applied.')).toBeVisible();
  await expect(apply(other)).toBeDisabled();
  await expect(review(other).getByRole('button', { name: 'View source texture', exact: true })).toBeDisabled();
  await other.close();

  const committed = await readJson<Project>(page, path);
  expect(committed.currentRevision).toBe(base + 1);
  expect(committed.scene.originalAssetIds).toEqual([originalAssetId]);
  expect(committed.scene.objects).toEqual([expect.objectContaining({
    objectId: before.objectId, meshAssetId: before.meshAssetId, geometryRevision: before.geometryRevision,
    textureAssetId, previewAssetId: paletteAssetId,
    annotations: { geometryRevision: before.geometryRevision, faceFilaments: Object.fromEntries(
      Array.from({ length: 11 }, (_, i) => [`f:${i}`, i % 2 ? 'blue-pla' : 'red-pla']),
    ) },
  })]);
  const [entry, ...earlier] = await readJson<History>(page, `${path}/history`);
  expect(entry).toMatchObject({ number: base + 1, parent: base, operation: { operation: 'mapTexturePalette', source: 'user', previewId } });
  expect(earlier).toEqual(priorHistory);
  expect(applies).toEqual([{ previewId, expectedRevision: base }]);
});
