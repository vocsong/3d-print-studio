import { expect, readJson, test, bootstrap } from './support/studio';
import { libraryImport } from './support/ui';

test('dragging on the build plane produces a reviewed move revision', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Drag fixture cube');
  const canvas = page.getByLabel('Interactive 3D model view', { exact: true });
  const selected = page.getByRole('checkbox', { name: /^Add .* to selection$/ });
  await expect(async () => {
    await page.getByRole('button', { name: 'Top view' }).click();
    await canvas.click();
    await expect(selected).toBeChecked({ timeout: 500 });
  }).toPass({ timeout: 12000 });
  await page.getByRole('button', { name: 'Move on plate' }).click();
  const rect = await canvas.boundingBox();
  expect(rect).not.toBeNull();
  if (!rect) return;
  const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
  const request = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith(`/projects/${project}/operations/preview`));
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 38, y - 22, { steps: 6 });
  await page.mouse.up();
  const response = await request;
  expect(response.status()).toBe(202);
  const command = response.request().postDataJSON();
  expect(command).toMatchObject({ operation: 'move', source: 'user', expectedRevision: 1 });
  const offset = command.parameters.offset as number[];
  expect(offset[0]).toBeGreaterThan(0.08);
  expect(offset[1]).toBeGreaterThan(0.08);
  expect(offset[2]).toBe(0);
  await expect(page.getByText('REVIEW EXACT CHANGES')).toBeVisible();
  expect(await readJson(page, `/projects/${project}/history`)).toHaveLength(1);
  await page.getByRole('button', { name: 'Apply edit', exact: true }).click();
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  const history = await readJson<unknown[]>(page, `/projects/${project}/history`);
  expect(history[0]).toMatchObject({ operation: { operation: 'move', source: 'user', parameters: { offset } } });
});
