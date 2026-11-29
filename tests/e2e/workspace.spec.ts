import { randomUUID } from 'node:crypto';
import { API, bootstrap, expect, readJson, test } from './support/studio';
import { libraryImport, previewEdit, visualEvidence } from './support/ui';
import type { Page } from '@playwright/test';

type History = Array<{ number: number; operation: { operation: string; source: string; restoredRevision?: number } }>;
const revision = (page: Page, number: number) => page.getByText(`REV ${number}`, { exact: true });
const dims = (page: Page, value: string) => page.getByText(value, { exact: true });
const apply = (page: Page) => page.getByRole('button', { name: 'Apply edit', exact: true });

const approvedConnection = 'a'.repeat(32);
async function assistantFixture(page: Page, project: string) {
  // Only the provider-facing handoff is synthetic. The actual edit enters the normal API/worker/history.
  await page.route(`**${API}/ai/conversation`, route => route.fulfill({ json: {
    enabled: true, keyConfigured: true, connectionVersion: approvedConnection,
    baseUrl: 'https://fixture.invalid/v1', model: 'synthetic-edits',
  } }));
  await page.route(`**${API}/projects/${project}/ai/proposals`, async route => {
    const request = route.request();
    const { expectedRevision, selections, dataSharingApproved, connectionVersion } = request.postDataJSON();
    expect(request.method()).toBe('POST');
    expect(dataSharingApproved).toBe(true);
    expect(connectionVersion).toBe(approvedConnection);
    expect(selections).toHaveLength(1);
    await route.fulfill({ json: { command: { commandId: randomUUID(), projectId: project, expectedRevision,
      source: 'ai', operation: 'scale', selections, parameters: { factors: [2, 1, 1] } } } });
  });
}

async function assistantPreview(page: Page, number: number) {
  const recipient = page.getByRole('group', { name: 'Provider transfer review' });
  await expect(recipient).toContainText('https://fixture.invalid/v1');
  await expect(recipient).toContainText('synthetic-edits');
  await expect(recipient).toContainText('allowed edit schemas');
  await page.getByLabel('Requested edit').fill('Synthetic proposal: double X only.');
  await page.getByRole('checkbox', { name: /^Send this request/ }).check();
  await page.getByRole('button', { name: 'Request proposal' }).click();
  await expect(page.getByText(`for revision ${number}. Nothing has been applied.`, { exact: false })).toBeVisible();
  return previewEdit(page, page.getByRole('button', { name: 'Validate and preview proposal' }), number, 'ai');
}

test('T03/T04/T26: offline import, pointer edit, assistant handoff, stale second tab and durable undo', async ({ page, context, studio, isMobile }, info) => {
  await bootstrap(page, studio);
  const title = 'Revision cube 20 mm';
  const project = await libraryImport(page, title);
  const scene = page.getByLabel('Interactive 3D model view', { exact: true });
  const selected = page.getByRole('checkbox', { name: /^Add .* to selection$/ });
  await expect(selected).not.toBeChecked();
  await expect(scene).toBeVisible();
  // A completed GLB response and asynchronous Three.js parse/render may not coincide.
  await expect(async () => {
    await page.getByRole('button', { name: 'Fit objects' }).click();
    if (isMobile) await scene.tap();
    else await scene.click();
    await expect(selected).toBeChecked({ timeout: 700 });
  }).toPass({ timeout: 12_000 });
  await expect(revision(page, 1)).toBeVisible();
  await page.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('scale');
  await page.getByRole('group', { name: 'Factors' }).getByRole('spinbutton', { name: 'X', exact: true }).fill('1.5');
  const preview = page.getByRole('button', { name: 'Preview edit', exact: true });
  await previewEdit(page, preview, 1, 'user');
  await expect(dims(page, '20 × 20 × 20')).toBeVisible();
  const dimensions = page.getByText('20 × 20 × 20 → 30 × 20 × 20 mm', { exact: true });
  await expect(dimensions).toBeVisible();
  await expect(dimensions).toHaveCSS('text-transform', 'none');
  await expect(page.getByText('EDIT PREVIEW', { exact: true })).toBeVisible();
  expect(await readJson(page, `/projects/${project}/history`)).toHaveLength(1);
  await visualEvidence(page, info, 'revision-preview', [
    { name: 'Model viewport', locator: scene },
    { name: 'Prepare plate', locator: page.getByRole('button', { name: 'Prepare plate' }), interactive: true },
    { name: 'Apply edit', locator: apply(page), interactive: true },
  ]);

  const other = await context.newPage();
  await assistantFixture(other, project);
  await other.goto(`/#/workspace/${project}`);
  await other.getByRole('checkbox', { name: /^Add .* to selection$/ }).check();
  await other.getByRole('button', { name: 'AI assistant' }).click();
  const stalePreview = await assistantPreview(other, 1);
  await apply(page).click();
  await expect(revision(page, 2)).toBeVisible();
  await expect(dims(page, '30 × 20 × 20')).toBeVisible();
  await expect(revision(other, 2)).toBeVisible();
  await expect(other.getByText('This preview used an older revision. Nothing was applied.')).toBeVisible();
  await expect(apply(other)).toBeDisabled();

  // Also exercise the real server fence that protects a stale browser request racing the UI.
  const rejected = await other.request.post(`${studio.origin}${API}/projects/${project}/operations/apply`, {
    headers: { Origin: studio.origin }, data: { previewId: stalePreview, expectedRevision: 1 },
  });
  expect(rejected.status()).toBe(409);
  expect(await rejected.json()).toMatchObject({ code: 'STALE_PROJECT_REVISION', details: { currentRevision: 2 } });
  await other.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await assistantPreview(other, 2);
  await expect(other.getByText('30 × 20 × 20 → 60 × 20 × 20 mm', { exact: true })).toBeVisible();
  await apply(other).click();
  await expect(revision(other, 3)).toBeVisible();
  await expect(dims(other, '60 × 20 × 20')).toBeVisible();
  await expect(revision(page, 3)).toBeVisible();

  await other.getByRole('button', { name: 'Revision history' }).click();
  await other.locator('.timeline-row').filter({ hasText: /\bR1\b/ }).getByRole('button', { name: 'Restore' }).click();
  await expect(revision(other, 4)).toBeVisible();
  await expect(revision(page, 4)).toBeVisible();
  await expect(dims(other, '20 × 20 × 20')).toBeVisible();
  await page.reload();
  await expect(revision(page, 4)).toBeVisible();
  await expect(dims(page, '20 × 20 × 20')).toBeVisible();
  const history = await readJson<History>(page, `/projects/${project}/history`);
  expect(history.map(({ number, operation }) => [number, operation.operation, operation.source, operation.restoredRevision])).toEqual([
    [4, 'restore', 'user', 1], [3, 'scale', 'ai', undefined], [2, 'scale', 'user', undefined], [1, 'import', 'user', undefined],
  ]);
  await other.close();
});
