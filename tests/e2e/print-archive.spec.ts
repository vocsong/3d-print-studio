import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { navigate, visualEvidence } from './support/ui';

type Schemas = components['schemas'];
const archivePath = '/print-archive';
const archiveApi = API + archivePath;
const isArchiveList = isRequest(archivePath, 'GET');
const isArchiveUpload = isRequest(archivePath, 'POST');
const fixture = {
  name: `archive-fixture-${'x'.repeat(88)}.gcode`,
  mimeType: 'application/octet-stream',
  // Mixed line endings and UTF-8 exercise opaque retention. Every line is a comment.
  buffer: Buffer.from('; Synthetic archive fixture\r\n; No printer commands — archive only.\n', 'utf8'),
};
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');

test('History retains an unverified print file privately, only on explicit archive', async ({ page, context, studio, playwright }, info) => {
  const writes: string[] = [];
  const unexpectedReads: string[] = [];
  let archiveOpen = false;
  let allowUpload = false;
  let downloadPath: string | undefined;
  // Keep the fixture's loopback guard in the routing chain. Never let a second
  // upload, an implicit upload, or any other browser API mutation reach Studio.
  await context.route(url => url.origin === studio.origin && url.pathname.startsWith(`${API}/`), route => {
    const request = route.request();
    const { pathname } = new URL(request.url());
    const method = request.method();
    if (!['GET', 'HEAD', 'OPTIONS'].includes(method)) {
      writes.push(`${method} ${pathname}`);
      if (!allowUpload || !isArchiveUpload(request)) return route.abort('blockedbyclient');
      allowUpload = false;
    } else if ((pathname === archiveApi && !archiveOpen) ||
      (pathname.startsWith(`${API}/assets/`) && pathname !== downloadPath)) {
      unexpectedReads.push(`${method} ${pathname}`);
      return route.abort('blockedbyclient');
    }
    return route.fallback();
  });

  const main = page.getByRole('main');
  const open = main.getByRole('button', { name: 'Open print file archive', exact: true });
  const close = main.getByRole('button', { name: 'Close print file archive', exact: true });
  const archive = main.getByRole('region', { name: 'Print file archive', exact: true });
  const chooser = archive.getByLabel('Choose a print file', { exact: true });
  const submit = archive.getByRole('button', { name: 'Archive file', exact: true });
  const download = archive.getByRole('link', { name: 'Download archived file', exact: true });
  const onlyArchiveWrite = [`POST ${archiveApi}`];
  const expectNoPrefetch = () => expect(unexpectedReads, 'No archive list while closed or asset read before download').toEqual([]);
  async function expectClosed() {
    await expect(open).toBeVisible();
    await expect(chooser).toBeHidden();
    await expect(download).toHaveCount(0);
  }
  async function openArchive(list: Schemas['PrintArchivePage']) {
    archiveOpen = true;
    const [response] = await Promise.all([
      page.waitForResponse(response => isArchiveList(response.request())),
      open.click(),
    ]);
    expect(response.status()).toBe(200);
    expect(await response.json()).toEqual(list);
    await expect(archive.getByRole('heading', { name: 'Print file archive', exact: true })).toBeVisible();
    await expect(archive.getByText('Archive only', { exact: true })).toBeVisible();
    await expect(archive.getByText('Not verified for printing', { exact: true })).toBeVisible();
  }

  await test.step('History stays closed and opening loads only archive metadata', async () => {
    await bootstrap(page, studio);
    await navigate(page, 'History');
    await expect(main.getByRole('heading', { name: 'History', exact: true })).toBeVisible();
    await expectClosed();
    expectNoPrefetch();
    await openArchive({ items: [], nextBefore: null });
    await expect(download).toHaveCount(0);
  });

  const digest = sha256(fixture.buffer);
  const item = await test.step('Only Archive file sends multipart bytes to the real backend', async () => {
    await chooser.setInputFiles(fixture);
    await expect(submit).toBeEnabled();
    expect(writes, 'Opening, loading, and choosing a file make no writes').toEqual([]);
    allowUpload = true;
    const [response] = await Promise.all([
      page.waitForResponse(response => isArchiveUpload(response.request())),
      submit.click(),
    ]);
    expect(response.status()).toBe(201);
    const request = response.request();
    expect(await request.headerValue('content-type')).toMatch(/^multipart\/form-data;\s*boundary=/i);
    // DevTools can omit file contents from the request capture. Check the part
    // headers here and hash the bytes from the real download below.
    const parts = (request.postData() ?? '').match(/^Content-Disposition: form-data;[^\r\n]+/gm);
    expect(parts).toEqual([`Content-Disposition: form-data; name="file"; filename="${fixture.name}"`]);
    const saved: Schemas['ArchivedPrintFile'] = await response.json();
    expect(saved).toMatchObject({ assetId: expect.stringMatching(/^[0-9a-f]{32}$/), filename: fixture.name,
      sha256: digest, bytes: fixture.buffer.length, kind: 'external_print_archive', format: 'gcode' });
    expect(Number.isFinite(Date.parse(saved.createdAt)), 'Receipt has a valid createdAt').toBe(true);
    expect(writes).toEqual(onlyArchiveWrite);
    return saved;
  });

  const href = `${API}/assets/${item.assetId}`;
  await test.step('Close without submitting the next selection; reload and reopen read-only', async () => {
    await expect(download).toHaveAttribute('href', href);
    await chooser.setInputFiles({ ...fixture, name: 'unsubmitted-fixture.gcode' });
    archiveOpen = false;
    await close.click();
    await expectClosed();
    expect(writes, 'Selecting again and closing do not submit').toEqual(onlyArchiveWrite);

    await page.reload();
    await expectClosed();
    expectNoPrefetch();
    await openArchive({ items: [item], nextBefore: null });
    await expect(download).toHaveAttribute('href', href);
    for (const name of ['Review toolpaths', 'Review printer and AMS', 'Start simulated print']) {
      const options = { name, exact: true };
      await expect(main.getByRole('button', options).or(main.getByRole('link', options))).toHaveCount(0);
    }
    expect(writes, 'Reloading and reopening do not submit').toEqual(onlyArchiveWrite);
  });

  await test.step('Only an explicit download reads the retained asset', async () => {
    await visualEvidence(page, info, 'print-file-archive', [
      { name: 'Print file archive', locator: archive },
      { name: 'Long archived filename', locator: archive.getByText(fixture.name, { exact: true }) },
      { name: 'Archived SHA-256', locator: archive.getByText(digest, { exact: true }) },
      { name: 'Download archived file', locator: download, interactive: true },
    ]);
    expectNoPrefetch();
    downloadPath = href;
    const [file] = await Promise.all([page.waitForEvent('download'), download.click()]);
    expect(file.url()).toBe(studio.origin + href);
    expect(file.suggestedFilename()).toBe(fixture.name);
    expect(sha256(await readFile(await file.path()))).toBe(digest);

    const guest = await playwright.request.newContext({ baseURL: studio.origin });
    try {
      for (const path of [archiveApi, href]) {
        expect((await guest.get(path, { maxRedirects: 0 })).status(), `Signed-out GET ${path}`).toBe(401);
      }
    } finally {
      await guest.dispose();
    }
  });

  expect(await readJson(page, '/projects'), 'Archiving creates no project').toEqual([]);
  expect(await readJson(page, '/jobs'), 'Archiving queues no job').toEqual([]);
  // A print intent requires a persisted printer as well as a slice job; neither exists.
  expect(await readJson(page, '/printers')).toEqual({ items: [] });
  expect(writes, 'Exactly one explicit archive POST; no print-intent or other writes').toEqual(onlyArchiveWrite);
  expectNoPrefetch();
});
