import { execFileSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { bootstrap, expect, readJson, test } from './support/studio';
import { libraryImport, visualEvidence } from './support/ui';

const filename = 'appended-preservation.3mf';
const repo = resolve(__dirname, '../..');

function source3mf() {
  const python = join(repo, '.venv', ...(process.platform === 'win32' ? ['Scripts', 'python.exe'] : ['bin', 'python']));
  return execFileSync(python, ['-B', join(repo, 'tests/fixtures/appended_preservation.py')], { windowsHide: true, timeout: 5_000 });
}

test('E06/C04: Workspace Add files surfaces the appended 3MF report in Workspace and Prepare', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  const title = 'Add files preservation fixture';
  const project = await libraryImport(page, title);
  await expect(page.getByText('REV 1', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Add files', exact: true }).click();
  const form = page.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles({ name: filename, mimeType: 'model/3mf', buffer: source3mf() });
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  const merged = await readJson<{ scene: { plates: { id: string; objectIds: string[] }[] } }>(page, `/projects/${project}`);
  expect(merged.scene.plates.map(plate => plate.objectIds.length)).toEqual([1, 1]);
  expect(merged.scene.plates[1].id).not.toBe('1');
  // Leave the workspace on its original clean plate: the warning applies to all project plates.
  await expect(page.getByRole('combobox', { name: 'Build plate' })).toHaveValue('1');

  const report = page.getByRole('region', { name: 'Preservation review' });
  const warning = report.locator('.notice.warning');
  const scope = warning.getByText('Project-wide preservation review', { exact: true });
  const detail = report.locator('pre').filter({ hasText: '"layer_height": 0.28' });
  async function verifyReport() {
    await expect(scope).toBeVisible();
    await expect(warning.getByText(filename, { exact: true })).toBeVisible();
    await expect(warning.getByText('This review applies to every plate.', { exact: false })).toBeVisible();
    await expect(warning.getByText(/Raw slicer settings and printer scripts are original-only/)).toBeVisible();
    await expect(warning.getByText('Imported settings are retained for inspection only.', { exact: true })).toBeVisible();
    await report.locator('summary').click();
    await expect(detail).toBeVisible();
    await expect(detail).toContainText('"wall_loops": 3');
    await expect(report).not.toContainText('SYNTHETIC_ORIGINAL_ONLY_SENTINEL');
  }
  await verifyReport();
  await visualEvidence(page, info, 'workspace-preservation', [{ name: 'Project-wide review', locator: scope }]);
  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Prepare plate', exact: true })).toBeVisible();
  await expect(page.getByText(`${title} · R2`, { exact: true })).toBeVisible();
  await verifyReport();
  await visualEvidence(page, info, 'prepare-preservation', [{ name: 'Project-wide review', locator: scope }]);
  // No slice request or native invocation. These views must work even without an installed profile.
});
