import { createHash } from 'node:crypto';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { cube } from './support/cube';
import { libraryImport, navigate, visualEvidence } from './support/ui';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };

type Job = components['schemas']['Job'];
type Project = components['schemas']['Project'];
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');

const first = { url: 'https://www.printables.com/model/713132-first-fixture?tracked=discard', title: 'First saved fixture',
  creator: 'Fixture creator A', license: 'CC0-1.0', licenseEvidence: 'Synthetic source record A' };
const second = { url: 'https://makerworld.com/en/models/847633-second-fixture?from=discard', title: 'Second saved fixture',
  creator: 'Fixture creator B', license: 'CC-BY-4.0', licenseEvidence: 'Synthetic source record B' };

test('§10.4: attach a different bookmark to the same bytes in an existing project', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  const title = 'Multiple original sources';
  const headers = { Origin: studio.origin };
  async function bookmark(data: typeof first) {
    const response = await page.request.post(`${API}/bookmarks`, { headers, data });
    await expect(response).toBeOK();
    return await response.json() as { id: string; canonicalUrl: string };
  }
  const a = await bookmark(first), b = await bookmark(second);
  const firstName = 'first-source-cube.stl', secondName = 'second-source-cube.stl';
  const seed = await page.request.post(`${API}/imports`, {
    headers, multipart: { file: { ...cube, name: firstName }, title, sourceId: a.id },
  });
  expect(seed.status()).toBe(202);
  const seedId = (await seed.json() as Job).id;
  let seedJob: Job | undefined;
  await expect.poll(async () => (seedJob = await readJson<Job>(page, `/jobs/${seedId}`)).state,
    { timeout: 35_000 }).toBe('completed');
  const projectId = String(seedJob?.result?.projectId);
  const projectPath = `/projects/${projectId}` as const;
  const original = await readJson<Project>(page, projectPath);
  expect(original.currentRevision).toBe(1);
  expect(original.source).toMatchObject({ creator: first.creator, canonicalUrl: a.canonicalUrl });

  await page.goto(`/#/workspace/${projectId}`);
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Add files', exact: true }).click();
  const form = main.locator('form.upload');
  const picker = form.getByRole('combobox', { name: 'Source bookmark (optional)', exact: true });
  const filter = form.getByRole('searchbox', { name: 'Filter saved bookmarks', exact: true });
  await expect(picker).toHaveValue('');
  await expect(picker.getByRole('option', { name: `makerworld · ${second.title}`, exact: true })).toBeAttached();
  await picker.selectOption(b.id);
  await expect(form.getByText(`${second.creator} · ${second.license}`, { exact: true })).toBeVisible();
  await filter.fill(first.creator);
  await expect(picker.getByRole('option', { name: `printables · ${first.title}`, exact: true })).toBeAttached();
  await expect(picker).toHaveValue(b.id);
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles({ ...cube, name: secondName });
  // STL bytes have no units; distinct declared units avoid an object-identity collision.
  await form.getByRole('combobox', { name: 'STL units', exact: true }).selectOption('cm');
  const [submitted] = await Promise.all([
    page.waitForResponse(response => isRequest('/imports', 'POST')(response.request())),
    form.getByRole('button', { name: 'Import model', exact: true }).click(),
  ]);
  expect(submitted.status()).toBe(202);
  const payload = submitted.request().postData() || '';
  expect(payload).toContain(`name="sourceId"\r\n\r\n${b.id}`);
  expect(payload).toContain(`name="projectId"\r\n\r\n${projectId}`);
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(main.getByText('REV 2', { exact: true })).toBeVisible();

  const saved = await readJson<Project>(page, projectPath);
  expect(saved.source).toEqual(original.source);
  const expectedSha = sha256(cube.buffer);
  const newCreator = 'Later bookmark correction';
  await expect(await page.request.patch(`${API}/bookmarks/${b.id}`, {
    headers, data: { creator: newCreator, license: 'CC-BY-SA-4.0' },
  })).toBeOK();
  expect((await page.request.delete(`${API}/bookmarks/${b.id}`, { headers })).status()).toBe(204);

  await page.reload();
  await expect(main.getByRole('heading', { name: title, exact: true })).toBeVisible();
  await navigate(page, 'Library');
  const card = main.getByRole('article').filter({ has: page.getByRole('heading', { name: title, exact: true }) });
  await card.getByRole('button', { name: 'Details', exact: true }).click();
  const records = main.getByRole('region', { name: 'Original files and attribution', exact: true });
  await expect(records.getByText(/Original files in revision 2\./)).toBeVisible();
  const originals = records.getByRole('article');
  await expect(originals).toHaveCount(2);
  for (const { name, source, canonical } of [{ name: firstName, source: first, canonical: a.canonicalUrl },
    { name: secondName, source: second, canonical: b.canonicalUrl }]) {
    const file = originals.filter({ has: page.getByRole('heading', { name, exact: true }) });
    await expect(file.getByText(`Creator: ${source.creator} · Licence: ${source.license}`)).toBeVisible();
    await expect(file.getByText(`Licence evidence: ${source.licenseEvidence}`)).toBeVisible();
    await expect(file.getByRole('link', { name: canonical, exact: true })).toHaveAttribute('href', canonical);
    await expect(file.getByText(expectedSha, { exact: true })).toBeVisible();
  }
  await expect(records.getByText(newCreator, { exact: false })).toHaveCount(0);
  const downloads = records.getByRole('link', { name: 'Download original', exact: true });
  const urls = await downloads.evaluateAll(links => links.map(link => link.getAttribute('href')));
  expect(urls).toHaveLength(2);
  expect(new Set(urls).size).toBe(2);
  for (const href of urls) {
    expect(href).toMatch(/^\/api\/v1\/assets\/[0-9a-f]{32}$/);
    const bytes = await page.request.get(href!);
    await expect(bytes).toBeOK();
    expect(sha256(await bytes.body())).toBe(expectedSha);
  }
  expect(await readJson<Project>(page, projectPath)).toEqual(saved);
  await visualEvidence(page, info, 'two-original-attributions', [
    { name: 'Original files and attribution', locator: records },
    { name: 'Second saved original download', locator: downloads.nth(1), interactive: true },
  ]);
});

test('§10.4: an unavailable bookmark read does not block adding a local file', async ({ page, studio }) => {
  await bootstrap(page, studio);
  const projectId = await libraryImport(page, 'Local append without bookmarks');
  await page.route(url => url.origin === studio.origin && url.pathname === `${API}/bookmarks`,
    route => route.fulfill({ status: 503, json: { code: 'TEMPORARILY_UNAVAILABLE', message: 'Fixture unavailable' } }));
  await page.getByRole('main').getByRole('button', { name: 'Add files', exact: true }).click();
  const form = page.locator('form.upload');
  await expect(form.getByText(/Bookmarks couldn.t load. You can still import without one\./)).toBeVisible();
  await expect(form.getByRole('combobox', { name: 'Source bookmark (optional)', exact: true })).toHaveValue('');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(cube);
  await form.getByRole('combobox', { name: 'STL units', exact: true }).selectOption('cm');
  const [queued] = await Promise.all([
    page.waitForResponse(response => isRequest('/imports', 'POST')(response.request())),
    form.getByRole('button', { name: 'Import model', exact: true }).click(),
  ]);
  expect(queued.status()).toBe(202);
  expect(queued.request().postData() || '').not.toContain('name="sourceId"');
  await form.getByRole('button', { name: 'Open imported project', exact: true }).click({ timeout: 35_000 });
  await expect(page.getByText('REV 2', { exact: true })).toBeVisible();
  const originals = await readJson<components['schemas']['ProjectOriginals']>(page, `/projects/${projectId}/originals?revision=2`);
  expect(originals.items.map(item => item.source)).toEqual([null, null]);
});
