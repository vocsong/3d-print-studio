import { bootstrap, expect, isRequest, test } from './support/studio';
import { setupSimulator } from './support/printer';
import { navigate, visualEvidence } from './support/ui';

test('O03/O04: Settings shows local diagnostics and exports a redacted bundle by request', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  await navigate(page, 'Printer');
  const printer = await setupSimulator(page);
  await navigate(page, 'Settings');

  const diagnostics = page.getByRole('region', { name: 'Diagnostics', exact: true });
  const observation = diagnostics.getByRole('article', { name: '20 mm fixture simulator' });
  await expect(observation.getByText('Fresh observation', { exact: true })).toBeVisible();
  await expect(observation.getByText(/Simulator only · simulator\/1 · Firmware sim-1/)).toBeVisible();
  await expect(observation.locator('time')).toHaveAttribute('datetime', /^\d{4}-\d{2}-\d{2}T/);
  await expect(observation.getByText('Camera health', { exact: true })).toBeVisible();
  await expect(observation.getByText('ready', { exact: true })).toBeVisible();
  await expect(observation.getByText('No unresolved start or control command.')).toBeVisible();
  await expect(diagnostics.getByText(printer.identity.serial, { exact: false })).toHaveCount(0);

  await diagnostics.getByText('Observed capability status', { exact: true }).click();
  await expect(observation.getByText('official handoff', { exact: true })).toBeVisible();
  await diagnostics.getByText('Schema and stored files', { exact: true }).click();
  await expect(diagnostics.getByText(/^\d{3}_.+\.sql$/).first()).toBeVisible();
  await diagnostics.getByText('Source and provider status', { exact: true }).click();
  await expect(diagnostics.getByText('Assisted import only', { exact: true })).toHaveCount(5);
  await expect(diagnostics.getByText(/An enabled route doesn’t prove network access/)).toBeVisible();

  const refresh = diagnostics.getByRole('button', { name: 'Refresh diagnostics', exact: true });
  const bundle = diagnostics.getByRole('button', { name: 'Create redacted support bundle', exact: true });
  await visualEvidence(page, info, 'settings-diagnostics', [
    { name: 'Refresh diagnostics', locator: refresh, interactive: true },
    { name: 'Create redacted support bundle', locator: bundle, interactive: true },
  ]);
  const updated = page.waitForResponse(r => isRequest('/diagnostics', 'GET')(r.request()));
  await refresh.click();
  expect((await updated).status()).toBe(200);
  const queued = page.waitForResponse(r => isRequest('/diagnostics/bundle', 'POST')(r.request()));
  await bundle.click();
  expect((await queued).status()).toBe(202);
  await expect(page.getByRole('link', { name: 'Download vocs-support.zip', exact: true })).toBeVisible();
});
