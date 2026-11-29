import { bootstrap, expect, test } from './support/studio';
import { libraryImport, navigate } from './support/ui';
import { rehearseMaintenance, setupSimulator } from './support/printer';

test('T17/T27: local maintenance resumes after tab closure and backend restart without a slicer', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  const title = 'Maintenance cube 20 mm';
  await libraryImport(page, title);
  await navigate(page, 'Printer');
  const printer = await setupSimulator(page);
  const reopened = await rehearseMaintenance(page, printer, studio.restart, info, []);
  await navigate(reopened, 'Library');
  const card = reopened.getByRole('article').filter({ has: reopened.getByRole('heading', { name: title, exact: true }) });
  await card.getByRole('button', { name: title, exact: true }).click();
  await expect(reopened.getByRole('heading', { name: title, exact: true })).toBeVisible();
  await expect(reopened.getByText('REV 1', { exact: true })).toBeVisible();
  await expect(reopened.getByText('20 × 20 × 20', { exact: true })).toBeVisible();
});
