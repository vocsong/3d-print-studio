import type { Locator } from '@playwright/test';
import { join } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { navigate } from './support/ui';

type Schemas = components['schemas'];
type Job = Schemas['Job'];
type Project = Schemas['Project'];
type SceneObject = Schemas['SceneObject'];
type Revision = Schemas['RevisionEntry'];

const fixture = join(__dirname, '../fixtures/part-assignment.3mf');
const forbiddenApi = /^\/(?:printers|print-intents|attempts|job-actions|maintenance|ai|generations|sources|discovery|profiles|capabilities|projects\/[^/]+\/(?:ai|slices))(?:\/|$)/;
const partLabel = (index: number) => new RegExp(`^Part ${index + 1} · Insert\\b`);

// Runs once in each of the existing desktop and phone projects.
test('assigns a logical filament to just one duplicate-named 3MF part', async ({ page, context, studio, isMobile }) => {
  let allowedPost: `/${string}` | null = null;
  const posts: string[] = [];
  const unexpected: string[] = [];
  await context.route(`${studio.origin}${API}/**`, route => {
    const request = route.request();
    const endpoint = new URL(request.url()).pathname.slice(API.length);
    const method = request.method();
    if (!forbiddenApi.test(endpoint) && ['GET', 'HEAD', 'OPTIONS'].includes(method)) return route.fallback();
    if (allowedPost === endpoint && method === 'POST') {
      posts.push(endpoint);
      allowedPost = null;
      return route.fallback();
    }
    unexpected.push(`${method} ${endpoint}`);
    return route.abort('blockedbyclient');
  });

  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const combo = (name: string) => page.getByRole('combobox', { name, exact: true });
  const revision = (number: number) => page.getByText(`REV ${number}`, { exact: true });
  async function submit(path: `/${string}`, control: Locator) {
    const matches = isRequest(path, 'POST');
    const response = page.waitForResponse(r => matches(r.request()));
    allowedPost = path;
    const [result] = await Promise.all([response, activate(control)]);
    return result;
  }

  await bootstrap(page, studio);
  await activate(page.getByRole('main').getByRole('button', { name: 'Import model', exact: true }));
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file').setInputFiles(fixture);
  const uploaded = await submit('/imports', form.getByRole('button', { name: 'Import model', exact: true }));
  expect(uploaded.status()).toBe(202);
  const { id: importId } = await uploaded.json() as Job;
  const open = form.getByRole('button', { name: 'Open imported project', exact: true });
  await expect(open).toBeVisible({ timeout: 35_000 });
  await activate(open);
  const imported = await readJson<Job>(page, `/jobs/${importId}`);
  expect(imported).toMatchObject({ kind: 'import', state: 'completed' });
  const projectId = imported.result?.projectId;
  if (typeof projectId !== 'string') throw new Error('The completed import did not identify its project.');
  await expect(page).toHaveURL(`${studio.origin}/#/workspace/${projectId}`);
  const path = `/projects/${projectId}` as const;
  const before = await readJson<Project>(page, path);
  const priorHistory = await readJson<Revision[]>(page, `${path}/history`);
  const { currentRevision: base, scene } = before;
  await expect(revision(base)).toBeVisible();
  expect(priorHistory).toHaveLength(1);

  const red = scene.filaments.find(filament => filament.name === 'Red PLA');
  const blue = scene.filaments.find(filament => filament.name === 'Blue PLA');
  if (!red || !blue) throw new Error('The fixture must offer Red PLA and Blue PLA.');
  expect(blue.id).not.toBe(red.id);
  expect(scene.plates.map(plate => plate.objectIds.length)).toEqual([4, 2]);
  expect(scene.objects).toHaveLength(6);
  expect(new Set(scene.objects.map(leaf => leaf.objectId)).size).toBe(6);
  expect(new Set(scene.objects.map(leaf => leaf.partId)).size).toBe(6);
  expect(new Set(scene.objects.map(leaf => leaf.meshAssetId)).size).toBe(1);
  expect(new Set(scene.objects.map(leaf => leaf.geometryRevision)).size).toBe(1);
  for (const leaf of scene.objects) {
    expect(leaf).toMatchObject({
      name: 'Insert', kind: 'mesh', partId: expect.stringMatching(/\S/), filamentId: red.id,
      assembly: { rootName: 'Panel assembly', path: [{ name: 'Carrier' }, { name: 'Insert' }] },
    });
  }
  const [firstPlate, secondPlate] = scene.plates;
  const [firstLeaves, secondLeaves] = scene.plates.map(plate => scene.objects.filter(leaf => plate.objectIds.includes(leaf.objectId)));
  const targetIndex = 3;
  // Do not target the Workspace's fallback first object or pick by the repeated name/mesh digest.
  const target = firstLeaves[targetIndex];

  const plate = combo('Build plate');
  const assignmentTarget = combo('Assignment target');
  const part = combo('Part');
  const filament = combo('Logical filament');
  const preview = button('Preview edit');
  const enabledPreview = page.getByRole('button', { name: 'Preview edit', exact: true, disabled: false });
  const apply = button('Apply edit');
  const review = page.getByRole('region', { name: 'Logical filament change', exact: true });
  async function openPartAssignment() {
    await activate(button('Material'));
    await combo('Operation').selectOption({ label: 'Assign Logical Filament' });
    await expect(assignmentTarget.getByRole('option', { name: 'Selected objects', exact: true })).toHaveAttribute('value', 'object');
    await expect(assignmentTarget.getByRole('option', { name: 'One part', exact: true })).toHaveAttribute('value', 'part');
    await assignmentTarget.selectOption('part');
  }
  async function expectNoPart() {
    await expect(assignmentTarget).toHaveValue('part');
    await expect(part).toHaveValue('');
    await expect(filament).toBeDisabled();
    await expect(filament).toHaveValue('');
    await expect(enabledPreview).toHaveCount(0);
  }
  async function expectChoices(leaves: SceneObject[]) {
    await expect(part.locator('option')).toHaveCount(leaves.length + 1);
    await expect(part.locator('option[value=""]')).toHaveCount(1);
    for (const [index, leaf] of leaves.entries()) {
      const option = part.getByRole('option', { name: partLabel(index) });
      const assembly = leaf.assembly as { rootName: string; path: { index: number; name: string }[] };
      const componentPath = assembly.path.map(step => step.index + 1).join('.');
      const parents = [assembly.rootName, ...assembly.path.slice(0, -1).map(step => step.name)].join(' / ');
      await expect(option).toHaveAttribute('value', leaf.objectId);
      await expect(option).toContainText(`${parents} (${componentPath})`);
    }
  }

  await test.step('Choose a specific part; switching plates drops an unsent assignment', async () => {
    await plate.selectOption(firstPlate.id);
    await openPartAssignment();
    await expectNoPart();
    await expectChoices(firstLeaves);
    await part.selectOption(target.objectId);
    await expect(filament).toHaveValue(red.id);
    await expect(enabledPreview).toHaveCount(0);
    // Clearing this leaf does not promise that a mixed plate will be sliceable.
    await expect.soft(filament.locator('option[value=""]')).toHaveText('Unassigned', { timeout: 1_000 });
    await filament.selectOption(''); // Unassigned is a deliberate choice, not a missing part.
    await expect(preview).toBeEnabled();
    await filament.selectOption(red.id);
    await expect(enabledPreview).toHaveCount(0);
    await filament.selectOption(blue.id);
    await expect(preview).toBeEnabled();
    await plate.selectOption(secondPlate.id);
    await expectNoPart();
    await expectChoices(secondLeaves);
    await plate.selectOption(firstPlate.id);
    await expectNoPart();
    await assignmentTarget.selectOption('object');
    await page.getByRole('checkbox', { name: 'Add Insert to selection', exact: true }).first().check();
    await assignmentTarget.selectOption('part');
    await part.selectOption(target.objectId);
    await expect(filament).toHaveValue(red.id);
    await expect(enabledPreview).toHaveCount(0);
    await filament.selectOption(blue.id);
    await expect(preview).toBeEnabled();

    // Display-only configuration so no credential or conversation is sent.
    await page.route(`${studio.origin}${API}/ai/conversation`, route => route.request().method() === 'GET'
      ? route.fulfill({ json: { enabled: true, keyConfigured: true, baseUrl: 'https://assistant.invalid/v1', model: 'fixture', connectionVersion: 'fixture-only' } })
      : route.fallback());
    await activate(button('AI assistant'));
    const transfer = page.getByRole('group', { name: 'Provider transfer review' });
    await expect(transfer).toBeVisible();
    await expect.soft(transfer.getByText('No object context selected.', { exact: true })).toBeVisible({ timeout: 1_000 });
    await activate(button('Edit tools'));
    await expect(part).toHaveValue(target.objectId);
    await expect(filament).toHaveValue(blue.id);
    expect(posts).toEqual(['/imports']);
    expect(unexpected).toEqual([]);
  });

  const queued = await submit(`${path}/operations/preview`, preview);
  expect(queued.status()).toBe(202);
  const selections = [{ kind: 'part', elementIds: [target.partId], objectId: target.objectId, geometryRevision: target.geometryRevision }];
  const parameters = { filamentId: blue.id };
  expect(queued.request().postDataJSON()).toEqual({
    commandId: expect.any(String), projectId, expectedRevision: base, operation: 'assignFilament', source: 'user', parameters, selections,
  });
  const { id: previewId } = await queued.json() as Job;
  await expect(review).toBeVisible({ timeout: 30_000 });
  await expect(review.getByText(partLabel(targetIndex))).toBeVisible();
  await expect(review.getByText(/^Saved: Red PLA\b/)).toBeVisible();
  await expect(review.getByText(/^Draft: Blue PLA\b/)).toBeVisible();
  await expect(page.getByText('EDIT PREVIEW', { exact: true })).toBeVisible();
  await expect(apply).toBeEnabled();
  await expect(revision(base)).toBeVisible();
  const draft = await readJson<Job>(page, `/jobs/${previewId}`);
  expect(draft).toMatchObject({ kind: 'edit', state: 'completed', result: {
    previewId, projectId, baseRevision: base, stale: false, appliedRevision: null,
    changes: [{ objectId: target.objectId, change: 'updated' }],
  } });
  const draftScene = draft.result?.scene as Project['scene'];
  const changed = draftScene.objects.find(leaf => leaf.objectId === target.objectId);
  if (!changed) throw new Error('The draft is missing the selected part.');
  expect(changed.previewAssetId).not.toBe(target.previewAssetId);
  // Only the selected part's logical assignment and display GLB may change, not the mesh, transform or assembly path.
  expect(draftScene.objects).toEqual(scene.objects.map(leaf => leaf.objectId === target.objectId
    ? { ...leaf, filamentId: blue.id, previewAssetId: changed.previewAssetId } : leaf));
  expect(draftScene.plates).toEqual(scene.plates);
  expect(draftScene.filaments).toEqual(scene.filaments);
  expect(await readJson<Project>(page, path)).toEqual(before);
  expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual(priorHistory);
  expect(posts).toEqual(['/imports', `${path}/operations/preview`]);

  async function verifyPlateFence() {
    await plate.selectOption(secondPlate.id);
    await expect(review).toHaveCount(0);
    await expect(apply).toBeDisabled();
    await expect(page.getByText(`Open plate ${firstPlate.id} to review this part assignment, or dismiss it.`, { exact: true })).toBeVisible();
    await plate.selectOption(firstPlate.id);
    await expect(review.getByText(partLabel(targetIndex))).toBeVisible();
    await expect(apply).toBeEnabled();
  }
  await verifyPlateFence();
  await activate(button('Place'));
  const siblingIndex = targetIndex - 1;
  await page.getByRole('checkbox', { name: 'Add Insert to selection', exact: true }).nth(siblingIndex).check();
  await activate(button('Revision history'));
  await combo('Export format').selectOption('glb');
  const exported = await submit('/exports', button('Create export'));
  expect(exported.status()).toBe(202);
  expect.soft(exported.request().postDataJSON()).toEqual({ projectId, revision: base, format: 'glb', objectId: firstLeaves[siblingIndex].objectId });
  await expect(page.getByRole('link', { name: /Download .*\.glb/ })).toBeVisible({ timeout: 30_000 });
  await expect(review.getByText(partLabel(targetIndex))).toBeVisible();
  expect(await readJson<Project>(page, path)).toEqual(before);

  await navigate(page, 'History');
  const savedPreview = page.getByRole('link', { name: 'Review edit', exact: true });
  await expect(savedPreview).toHaveAttribute('href', `#/workspace/${projectId}/preview/${previewId}`);
  await activate(savedPreview);
  await expect(review.getByText(partLabel(targetIndex))).toBeVisible();
  await verifyPlateFence();
  expect(posts).toEqual(['/imports', `${path}/operations/preview`, '/exports']);

  const applied = await submit(`${path}/operations/apply`, apply);
  expect(applied.status()).toBe(200);
  expect(applied.request().postDataJSON()).toEqual({ previewId, expectedRevision: base });
  const saved = await applied.json() as Project;
  expect(saved.currentRevision).toBe(base + 1);
  expect(saved.scene).toEqual(draftScene);
  await expect(revision(base + 1)).toBeVisible();
  await expect(review).toHaveCount(0);
  await expect(page.getByText(`This preview was applied as revision ${base + 1}.`, { exact: true })).toBeVisible();
  await expect(apply).toBeDisabled();
  await activate(button('Dismiss'));

  await page.reload();
  await expect(revision(base + 1)).toBeVisible();
  await expect(page.getByText('MODEL VIEW', { exact: true })).toBeVisible();
  await expect(review).toHaveCount(0);
  await plate.selectOption(firstPlate.id);
  await openPartAssignment();
  await expectNoPart();
  await part.selectOption(target.objectId);
  await expect(filament).toHaveValue(blue.id);
  await expect(enabledPreview).toHaveCount(0);
  await part.selectOption(firstLeaves[targetIndex - 1].objectId);
  await expect(filament).toHaveValue(red.id);
  await expect(enabledPreview).toHaveCount(0);
  expect(await readJson<Project>(page, path)).toEqual(saved);
  expect(await readJson<Revision[]>(page, `${path}/history`)).toEqual([
    expect.objectContaining({ number: base + 1, parent: base, operation: expect.objectContaining({
      operation: 'assignFilament', source: 'user', previewId, parameters, selections,
    }) }), ...priorHistory,
  ]);
  expect(posts).toEqual(['/imports', `${path}/operations/preview`, '/exports', `${path}/operations/apply`]);
  expect(unexpected, 'No implicit writes or printer, slicer, or provider requests').toEqual([]);
});
