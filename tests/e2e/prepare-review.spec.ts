import { API, bootstrap, expect, test } from './support/studio';
import { libraryImport, previewEdit } from './support/ui';

const profile = (id: string, material: string) => ({ id, engine: 'fixture', label: `${material} fixture`, material,
  bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2, profileHash: id });

test('T24: a new revision requires fresh dimension and preservation review in Prepare', async ({ page, context, studio }) => {
  await bootstrap(page, studio);
  const title = 'Prepare review fixture';
  const project = await libraryImport(page, title);
  const endpoint = `${studio.origin}${API}/projects/${project}`;
  // Start with real geometry. The browser alone gets the generated-review flag and an extra empty plate.
  // Actual generated imports and slicer gates are independently checked in test_generated_print_workflow.py.
  await page.route(endpoint, async route => {
    const response = await route.fetch();
    const record = await response.json() as { scene: { plates: { id: string; objectIds: string[] }[] } };
    await route.fulfill({ response, json: { ...record, dimensionReviewPending: true,
      scene: { ...record.scene, plates: [...record.scene.plates, { id: '2', objectIds: [] }] } } });
  });
  await page.route(`${studio.origin}${API}/profiles`, route => route.fulfill({ json: [profile('test-pla', 'PLA'), profile('test-petg', 'PETG')] }));
  // Start the review with a fresh query cache, then keep the same document across the edit.
  await page.goto(`/?prepare-fixture=1#/prepare/${project}`);
  await expect(page.getByRole('heading', { name: 'Prepare plate' })).toBeVisible();
  const dimensions = page.getByRole('checkbox', { name: 'These are the dimensions I intend to slice.' });
  const preservation = page.getByRole('checkbox', { name: /^I reviewed the preservation report/ });
  const confirm = page.getByRole('button', { name: 'Confirm current dimensions', exact: true });
  await expect(page.getByText('20 × 20 × 20 mm', { exact: true })).toBeVisible();
  await expect(confirm).toBeDisabled();
  await dimensions.check();
  await preservation.check();
  await expect(confirm).toBeEnabled();

  const other = await context.newPage();
  await other.goto(`/#/workspace/${project}`);
  await other.getByRole('checkbox', { name: /^Add .* to selection$/ }).check();
  await other.getByRole('combobox', { name: 'Operation', exact: true }).selectOption('scale');
  await other.getByRole('group', { name: 'Factors' }).getByRole('spinbutton', { name: 'X', exact: true }).fill('1.5');
  await previewEdit(other, other.getByRole('button', { name: 'Preview edit', exact: true }), 1, 'user');
  await other.getByRole('button', { name: 'Apply edit', exact: true }).click();
  await expect(other.getByText('REV 2', { exact: true })).toBeVisible();
  await expect(page.getByText(`${title} · R2`, { exact: true })).toBeVisible();
  await expect(page.getByText('30 × 20 × 20 mm', { exact: true })).toBeVisible();
  await expect(dimensions).not.toBeChecked();
  await expect(preservation).not.toBeChecked();
  await expect(confirm).toBeDisabled();

  await dimensions.check();
  await preservation.check();
  await expect(confirm).toBeEnabled();
  await page.getByRole('combobox', { name: 'Effective profile', exact: true }).selectOption('test-petg');
  await expect(preservation).not.toBeChecked();
  await expect(dimensions).toBeChecked();
  await preservation.check();
  const plate = page.getByRole('combobox', { name: 'Project plate', exact: true });
  await plate.selectOption('2');
  await expect(preservation).not.toBeChecked();
  await plate.selectOption('1');
  await expect(preservation).not.toBeChecked();
  await expect(dimensions).toBeChecked();
  await other.close();
});
