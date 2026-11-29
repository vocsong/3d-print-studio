import type { BrowserContext, Locator, Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';

type Schemas = components['schemas'];
type Project = Schemas['Project'];
type SceneObject = Schemas['SceneObject'];
type Job = Schemas['Job'];
type History = Schemas['RevisionEntry'][];
type Edit = Pick<Schemas['EditCommand'], 'operation' | 'parameters' | 'selections'>;
type Draft = { previewId: string; baseRevision: number; scene: Project['scene'] };

const projectPath = (project: Project) => `/projects/${project.id}` as const;
const revision = (page: Page, number: number) => page.getByText(`REV ${number}`, { exact: true });
const operation = (page: Page) => page.getByRole('combobox', { name: 'Operation', exact: true });
const previewButton = (page: Page) => page.getByRole('button', { name: 'Preview edit', exact: true });
const applyButton = (page: Page) => page.getByRole('button', { name: 'Apply edit', exact: true });
const dimension = (page: Page, name: string) => page.getByRole('spinbutton', { name, exact: true });
const objectButton = (page: Page, object: SceneObject) => page.getByRole('button', { name: new RegExp(`^${object.name}`) });
const selection = ({ objectId, geometryRevision }: SceneObject): Schemas['SelectionRef'] =>
  ({ objectId, geometryRevision, kind: 'object', elementIds: [] });

function watchRequests(context: BrowserContext) {
  const seen = { previews: 0, applies: 0, outputWrites: [] as string[] };
  context.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (!path.startsWith(`${API}/`) || ['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return;
    const endpoint = path.slice(API.length);
    if (/^\/projects\/[^/]+\/operations\/preview$/.test(endpoint)) seen.previews++;
    if (/^\/projects\/[^/]+\/operations\/apply$/.test(endpoint)) seen.applies++;
    if (/^\/(?:projects\/[^/]+\/slices|exports|print-intents|printers|attempts|job-actions)(?:\/|$)/.test(endpoint)) {
      seen.outputWrites.push(`${request.method()} ${endpoint}`);
    }
  });
  return seen;
}

async function openOperation(page: Page, value: string, label: string) {
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  const picker = operation(page);
  await expect(picker.getByRole('option', { name: label, exact: true })).toHaveCount(1);
  await picker.selectOption({ label });
  await expect(picker).toHaveValue(value);
}

async function completedDraft(page: Page, queued: Job, baseRevision: number) {
  let job = queued;
  await expect.poll(async () => {
    job = await readJson<Job>(page, `/jobs/${queued.id}`);
    return job.state;
  }, { timeout: 35_000 }).not.toMatch(/^(queued|running)$/);
  expect(job).toMatchObject({ kind: 'edit', state: 'completed', result: { previewId: queued.id, baseRevision, stale: false } });
  return job.result as Draft;
}

async function preview(page: Page, project: Project, edit: Edit) {
  const [response] = await Promise.all([
    page.waitForResponse(r => isRequest(`${projectPath(project)}/operations/preview`, 'POST')(r.request())),
    previewButton(page).click(),
  ]);
  expect(response.request().postDataJSON()).toEqual({
    commandId: expect.any(String), projectId: project.id, expectedRevision: project.currentRevision, source: 'user', ...edit,
  });
  expect(response.status()).toBe(202);
  const draft = await completedDraft(page, await response.json(), project.currentRevision);
  await expect(applyButton(page)).toBeEnabled();
  await expect(revision(page, project.currentRevision)).toBeVisible();
  return draft;
}

async function apply(page: Page, project: Project, { previewId, baseRevision }: Draft) {
  const [response] = await Promise.all([
    page.waitForResponse(r => isRequest(`${projectPath(project)}/operations/apply`, 'POST')(r.request())),
    applyButton(page).click(),
  ]);
  expect(response.request().postDataJSON()).toEqual({ previewId, expectedRevision: baseRevision });
  expect(response.status()).toBe(200);
  await expect(revision(page, baseRevision + 1)).toBeVisible();
  await expect(applyButton(page)).toHaveCount(0);
  return await response.json() as Project;
}

async function expectCoupon(region: Locator, clearance: '0.3' | '0.55') {
  await expect(region).toBeVisible();
  await expect(region.getByRole('term')).toHaveText(['Peg diameter', 'Hole diameter', 'Diametral clearance', 'Center spacing']);
  await expect(region.getByRole('definition')).toHaveText([
    '8 mm', clearance === '0.3' ? '8.3 mm' : '8.55 mm', `${clearance} mm`, '20 mm',
  ]);
  await expect(region.getByText(/unscaled[^.]*\bnot\b[^.]*\bmeasured fit\b/i)).toBeVisible();
}

test('fit coupon: explicit inputs, real preview, saved nominal values and safe dismissal', async ({ page, context, studio }) => {
  const requests = watchRequests(context);
  await bootstrap(page, studio);
  const title = 'Fit coupon fixture';
  await page.getByRole('button', { name: 'New project', exact: true }).click();
  await page.getByRole('textbox', { name: 'Project name', exact: true }).fill(title);
  const [created] = await Promise.all([
    page.waitForResponse(r => isRequest('/projects', 'POST')(r.request())),
    page.getByRole('button', { name: 'Create blank project', exact: true }).click(),
  ]);
  expect(created.status()).toBe(201);
  const blank = await created.json() as Project;
  expect(blank).toMatchObject({ currentRevision: 1, scene: { objects: [], plates: [{ id: '1', objectIds: [] }] } });
  const path = projectPath(blank);
  const priorHistory = await readJson<History>(page, `${path}/history`);
  expect(priorHistory).toHaveLength(1);
  await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible();
  const plate = page.getByRole('combobox', { name: 'Build plate', exact: true });
  const plateId = blank.scene.plates[0].id;
  await expect(plate).toHaveValue(plateId);
  await openOperation(page, 'createFitCoupon', 'Create Fit Coupon');
  const peg = dimension(page, 'Peg diameter (mm)');
  const clearance = dimension(page, 'Diametral clearance (mm)');

  await test.step('Block blank and fractional-step submissions without a preview request', async () => {
    for (const field of [peg, clearance]) {
      await expect(field).toHaveValue('');
      await expect(field).toHaveJSProperty('required', true);
      await expect(field).toHaveAttribute('step', '0.01');
    }
    const reject = async (field: Locator, reason: 'valueMissing' | 'stepMismatch') => {
      expect(await field.evaluate((node, flag) => (node as HTMLInputElement).validity[flag], reason)).toBe(true);
      // Enter exercises normal form submission without clicking a disabled button.
      await field.press('Enter');
      expect(requests.previews).toBe(0);
    };
    await expect(previewButton(page)).toBeDisabled();
    await reject(peg, 'valueMissing');
    await clearance.fill('0.30');
    await expect(previewButton(page)).toBeDisabled();
    await reject(peg, 'valueMissing');
    await peg.fill('8');
    await clearance.fill('');
    await expect(previewButton(page)).toBeDisabled();
    await reject(clearance, 'valueMissing');
    await clearance.fill('0.30');
    await peg.fill('8.001');
    await reject(peg, 'stepMismatch');
    await peg.fill('8');
    await clearance.fill('0.301');
    await reject(clearance, 'stepMismatch');
    await clearance.fill('0.30');
    await expect(previewButton(page)).toBeEnabled();
  });

  const draftRegion = page.getByRole('region', { name: 'Fit coupon preview', exact: true });
  const savedRegion = page.getByRole('region', { name: 'Nominal fit coupon', exact: true });
  const draft = await preview(page, blank, {
    operation: 'createFitCoupon', parameters: { pegDiameter: 8, diametralClearance: 0.3, plateId }, selections: [],
  });
  await expectCoupon(draftRegion, '0.3');
  await expect(page.getByText('EDIT PREVIEW', { exact: true })).toBeVisible();
  await expect(page.getByText('36 × 16 × 8 mm', { exact: true })).toBeVisible();
  await expect(savedRegion).toHaveCount(0);
  expect(draft.scene.objects).toMatchObject([{
    kind: 'parametric', dimensions: [36, 16, 8], geometryReport: { watertight: true, components: 2 },
  }]);
  const [coupon] = draft.scene.objects;
  expect(draft.scene.plates).toMatchObject([{ id: plateId, objectIds: [coupon.objectId] }]);
  expect(await readJson<Project>(page, path)).toEqual(blank);
  expect(await readJson<History>(page, `${path}/history`)).toEqual(priorHistory);
  expect(requests).toEqual({ previews: 1, applies: 0, outputWrites: [] });

  const saved = await apply(page, blank, draft);
  expect(saved.scene.objects).toEqual(draft.scene.objects);
  const savedHistory = await readJson<History>(page, `${path}/history`);
  expect(savedHistory).toEqual([expect.objectContaining({
    number: 2, parent: 1, operation: expect.objectContaining({ operation: 'createFitCoupon', previewId: draft.previewId }),
  }), ...priorHistory]);
  await page.reload();
  await expect(revision(page, saved.currentRevision)).toBeVisible();
  await expectCoupon(savedRegion, '0.3');
  await expect(draftRegion).toHaveCount(0);

  await openOperation(page, 'setParameters', 'Change Named Dimensions');
  const named = page.getByRole('group', { name: 'Parameters', exact: true });
  await expect(named.getByRole('spinbutton')).toHaveCount(2);
  await expect(peg).toHaveValue('8');
  await expect(clearance).toHaveValue('0.3');
  await clearance.fill('0.55');
  const revised = await preview(page, saved, {
    operation: 'setParameters', parameters: { parameters: { diametralClearance: 0.55 } }, selections: [selection(coupon)],
  });
  expect(revised.scene.objects).toMatchObject([{
    objectId: coupon.objectId, geometryReport: { fitCoupon: { holeDiameterMm: 8.55 } },
  }]);
  await expectCoupon(draftRegion, '0.55');
  await expectCoupon(savedRegion, '0.3');
  expect(await readJson<Project>(page, path)).toEqual(saved);
  await page.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await expect(draftRegion).toHaveCount(0);
  await expect(applyButton(page)).toHaveCount(0);
  await expect(revision(page, saved.currentRevision)).toBeVisible();
  await expectCoupon(savedRegion, '0.3');
  expect(await readJson<Project>(page, path)).toEqual(saved);
  expect(await readJson<History>(page, `${path}/history`)).toEqual(savedHistory);
  expect(requests).toEqual({ previews: 2, applies: 1, outputWrites: [] });
});

async function seedBoxes(page: Page, origin: string) {
  const headers = { Origin: origin };
  const created = await page.request.post(`${API}/projects`, { headers, data: { title: 'Named dimensions fixture' } });
  expect(created.status()).toBe(201);
  let project = await created.json() as Project;
  for (const [name, width, height, x] of [['Box A', 18, 7, 20], ['Box B', 32, 9, 80]] as const) {
    const expectedRevision = project.currentRevision;
    const path = projectPath(project);
    const queued = await page.request.post(`${API}${path}/operations/preview`, { headers, data: {
      commandId: randomUUID(), projectId: project.id, expectedRevision, source: 'user', operation: 'createPrimitive',
      selections: [], parameters: { shape: 'box', name, dimensions: { width, depth: 13, height }, origin: [x, 20, 0] },
    } });
    expect(queued.status()).toBe(202);
    const { previewId } = await completedDraft(page, await queued.json(), expectedRevision);
    const applied = await page.request.post(`${API}${path}/operations/apply`, { headers, data: { previewId, expectedRevision } });
    await expect(applied).toBeOK();
    project = await applied.json();
  }
  return project;
}

async function pickObject(page: Page, object: SceneObject, isMobile: boolean) {
  const button = objectButton(page, object);
  if (isMobile) await button.tap();
  else await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
}

const heightEdit = (object: SceneObject, height: number): Edit => ({
  operation: 'setParameters', parameters: { parameters: { height } }, selections: [selection(object)],
});

test('named dimensions: switching boxes or receiving a new revision clears unsent values', async ({ page, context, studio, isMobile }) => {
  const requests = watchRequests(context);
  await bootstrap(page, studio);
  const base = await seedBoxes(page, studio.origin);
  const path = projectPath(base);
  const url = `/#/workspace/${base.id}`;
  const [a, b] = base.scene.objects;
  await page.goto(url);
  await expect(revision(page, base.currentRevision)).toBeVisible();
  await pickObject(page, a, isMobile);
  await openOperation(page, 'setParameters', 'Change Named Dimensions');
  const width = dimension(page, 'Width');
  const height = dimension(page, 'Height');
  await expect(width).toHaveValue('18');
  await expect(height).toHaveValue('7');
  await height.fill('11');
  await expect(height).toHaveValue('11');

  await pickObject(page, b, isMobile);
  await expect(operation(page)).toHaveValue('setParameters');
  await expect(page.getByText('32 × 13 × 9', { exact: true })).toBeVisible();
  await expect(width, 'Box B must not inherit Box A’s width').toHaveValue('32');
  await expect(height, 'Box B must not inherit the unsent Box A height').toHaveValue('9');
  expect(requests.previews).toBe(0);
  await height.fill('12');
  const draft = await preview(page, base, heightEdit(b, 12));
  expect(draft.scene.objects).toEqual([a, expect.objectContaining({ objectId: b.objectId, dimensions: [32, 13, 12] })]);
  expect(await readJson<Project>(page, path)).toEqual(base);
  const saved = await apply(page, base, draft);
  expect(saved.scene.objects).toEqual(draft.scene.objects);
  const [, editedB] = saved.scene.objects;
  expect(editedB.geometryRevision).not.toBe(b.geometryRevision);

  await test.step('Refresh the same selected object after a real second-tab edit, without reloading', async () => {
    await width.fill('41');
    await expect(width).toHaveValue('41');
    const other = await context.newPage();
    try {
      await other.goto(url);
      await expect(revision(other, saved.currentRevision)).toBeVisible();
      await pickObject(other, editedB, isMobile);
      await openOperation(other, 'setParameters', 'Change Named Dimensions');
      await dimension(other, 'Height').fill('15');
      const newer = await apply(other, saved, await preview(other, saved, heightEdit(editedB, 15)));
      await expect(revision(page, newer.currentRevision)).toBeVisible();
      await expect(objectButton(page, editedB)).toHaveAttribute('aria-pressed', 'true');
      await expect(operation(page)).toHaveValue('setParameters');
      await expect(width, 'A live revision must discard the unsubmitted width').toHaveValue('32');
      await expect(height).toHaveValue('15');
      const current = await readJson<Project>(page, path);
      expect(current.scene.objects).toEqual([a, expect.objectContaining({ objectId: b.objectId, dimensions: [32, 13, 15] })]);
      expect(current.currentRevision).toBe(base.currentRevision + 2);
    } finally {
      await other.close();
    }
  });
  expect(requests).toEqual({ previews: 2, applies: 2, outputWrites: [] });
});
