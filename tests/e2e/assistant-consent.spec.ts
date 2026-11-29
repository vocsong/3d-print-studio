import { API, bootstrap, expect, readJson, test } from './support/studio';
import { libraryImport } from './support/ui';

test('§18.4: consent for a stale recipient sends no conversational transfer', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const configure = async (host: string, model: string) => {
    const response = await page.request.put(`${studio.origin}${API}/ai/conversation`, {
      headers: { Origin: studio.origin }, data: {
        enabled: true, baseUrl: `https://${host}/v1`, model, apiKey: `synthetic-fixture-${model}`,
      },
    });
    expect(response.status()).toBe(200);
    return (await response.json()).connectionVersion as string;
  };
  const first = await configure('first.invalid', 'fixture-first');
  const project = await libraryImport(page, 'Consent fixture cube');
  await page.getByRole('button', { name: 'AI assistant' }).click();
  const review = page.getByRole('group', { name: 'Provider transfer review' });
  const prompt = page.getByLabel('Requested edit');
  const approve = page.getByRole('checkbox', { name: /^Send this request/ });
  const request = page.getByRole('button', { name: 'Request proposal' });
  await expect(review).toContainText('https://first.invalid/v1');
  await expect(review).toContainText('fixture-first');
  await expect(review).toContainText('No model files or images');
  await expect(request).toBeDisabled();
  await prompt.fill('Move the synthetic object.');
  await approve.check();
  await prompt.fill('Move the synthetic object 10 mm right.');
  await expect(approve).not.toBeChecked();
  await expect(request).toBeDisabled();
  const selection = page.getByRole('checkbox', { name: /^Add .* to selection$/ });
  await approve.check();
  if (await selection.isChecked()) await selection.uncheck();
  else await selection.check();
  await expect(approve).not.toBeChecked();
  await approve.check();
  expect(await configure('second.invalid', 'fixture-second')).not.toBe(first);
  // No browser refocus/refetch; this request must use the old, explicitly reviewed snapshot.
  const pending = page.waitForResponse(r => new URL(r.url()).pathname === `${API}/projects/${project}/ai/proposals`);
  await request.click();
  const rejected = await pending;
  expect(rejected.request().postDataJSON().connectionVersion).toBe(first);
  expect(rejected.status()).toBe(409);
  expect(await rejected.json()).toMatchObject({ code: 'AI_CONNECTION_CHANGED' });
  await expect(review).toContainText('https://second.invalid/v1');
  await expect(review).toContainText('fixture-second');
  await expect(approve).not.toBeChecked();
  await expect(request).toBeDisabled();
  expect(await readJson(page, '/ai/conversation/transfers')).toEqual([]);
});
