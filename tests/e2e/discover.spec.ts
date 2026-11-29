import { createHash } from 'node:crypto';
import { bootstrap, expect, readJson, test } from './support/studio';
import { cube } from './support/cube';
import { importCube, navigate, visualEvidence } from './support/ui';

// Recognizable URL shapes only; never navigated to or fetched. These names/IDs are fixtures.
const sources = [
  ['MakerWorld', 'makerworld', 'https://makerworld.com/de/models/9999998701-e2e?tracking=fixture#drop', 'https://makerworld.com/en/models/9999998701'],
  ['Printables', 'printables', 'https://printables.com/model/9999998702-e2e/files?tracking=fixture', 'https://www.printables.com/model/9999998702'],
  ['Thingiverse', 'thingiverse', 'https://thingiverse.com/thing:9999998703/files#drop', 'https://www.thingiverse.com/thing:9999998703'],
  ['Cults3D', 'cults3d', 'https://cults3d.com/fr/3d-model/tool/studio-e2e-cube?tracking=fixture', 'https://cults3d.com/en/3d-model/tool/studio-e2e-cube'],
  ['MyMiniFactory', 'myminifactory', 'https://myminifactory.com/object/3d-print-studio-e2e-9999998705#drop', 'https://www.myminifactory.com/object/3d-print-studio-e2e-9999998705'],
  ['Thangs', 'thangs', 'https://thangs.com/designer/studio-e2e/3d-model/Synthetic%20Cube-9999998706?tracking=fixture', 'https://thangs.com/designer/studio-e2e/3d-model/Synthetic%20Cube-9999998706'],
] as const;

const token = 'Synthetic offline cube';

test('T20/T26: six public link routes, local-only search and assisted import with provenance', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  await navigate(page, 'Discover');
  const main = page.getByRole('main');
  const url = main.getByLabel('Model page URL');
  const title = main.getByLabel('Title (optional)');
  const save = main.getByRole('button', { name: 'Save bookmark', exact: true });
  const assisted = main.getByRole('region', { name: 'Assisted model import' });

  const capabilities = await readJson<{ sources: Array<{ name: string; id: string; keyConfigured: boolean; directDownload: boolean; accessRoute: string }>; brave: { keyConfigured: boolean; approved: boolean } }>(page, '/sources');
  expect(capabilities.sources).toHaveLength(6);
  expect(capabilities.brave).toMatchObject({ keyConfigured: false, approved: false });
  for (const [name, id, input, canonical] of sources) {
    await test.step(`${name}: opens original and requires a local upload`, async () => {
      expect(capabilities.sources).toContainEqual(expect.objectContaining({ id, name, keyConfigured: false, directDownload: false, accessRoute: 'assisted_import' }));
      const card = main.getByRole('article').filter({ has: page.getByRole('heading', { name, exact: true }) });
      await expect(card.getByText('Assisted import', { exact: true })).toBeVisible();
      await expect(card.getByText(`Native search: ${id === 'myminifactory' ? 'connect account' : 'not supported'}.`, { exact: true })).toBeVisible();
      await url.fill(input);
      await title.fill(`${token} ${name}`);
      await save.click();
      await expect(assisted.getByText(`${token} ${name}: assisted import`, { exact: true })).toBeVisible();
      await expect(assisted.getByText('This is not a direct-download connection.', { exact: false })).toBeVisible();
      await expect(assisted.getByRole('link', { name: 'Open original model page' })).toHaveAttribute('href', canonical);
      await expect(assisted.getByLabel('Choose a model file', { exact: false })).toBeVisible();
      await assisted.getByRole('button', { name: 'Close', exact: true }).click();
    });
  }

  await main.getByRole('searchbox', { name: 'Find models' }).fill(token);
  await main.getByRole('button', { name: 'Search', exact: true }).click();
  await expect(main.getByText('6 matching bookmark(s).', { exact: false })).toBeVisible();
  await expect(main.getByText('Partial coverage.', { exact: false })).toBeVisible();
  await main.getByText('Show per-source search coverage', { exact: true }).click();
  const coverage = main.locator('details').filter({ hasText: 'Show per-source search coverage' });
  for (const [name, id] of sources) {
    const row = coverage.locator('.timeline-row').filter({ has: page.getByText(name, { exact: true }) });
    await expect(row).toContainText(`Native: ${id === 'myminifactory' ? 'not configured' : 'not supported'} · Web index: not configured`);
    const items = main.getByRole('article').filter({ has: page.getByRole('heading', { name: `${token} ${name}`, exact: true }) });
    await expect(items.filter({ has: page.getByText('local', { exact: true }) }).getByRole('button', { name: 'Import acquired file', exact: true })).toBeVisible();
  }

  const saved = main.getByRole('article').filter({ has: page.getByRole('heading', { name: `${token} MakerWorld`, exact: true }) });
  await saved.filter({ has: page.getByText('local', { exact: true }) }).getByRole('button', { name: 'Import acquired file' }).click();
  const creator = 'Studio E2E fixture';
  await assisted.getByLabel('Creator', { exact: true }).fill(creator);
  await assisted.getByLabel('Declared licence', { exact: true }).fill('CC0-1.0');
  await assisted.getByLabel('Licence evidence', { exact: true }).fill('Synthetic geometry authored for this test; no source bytes retrieved.');
  await assisted.getByRole('button', { name: 'Save provenance', exact: true }).click();
  await expect(saved.filter({ hasNot: page.getByText('local', { exact: true }) })).toContainText(`${creator} · CC0-1.0`);
  await visualEvidence(page, info, 'discover-assisted-import', [
    { name: 'Model page URL', locator: url, interactive: true },
    { name: 'Save bookmark', locator: save, interactive: true },
    { name: 'Import acquired model', locator: assisted.getByRole('button', { name: 'Import model', exact: true }), interactive: true },
  ]);
  const imported = 'Assisted cube 20 mm';
  await importCube(assisted.locator('form.upload'), imported);
  await expect(main.getByRole('heading', { name: imported, exact: true })).toBeVisible();
  await expect(main.getByText('20 × 20 × 20', { exact: true })).toBeVisible();
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const project = await readJson<{ source: Record<string, unknown> }>(page, `/projects/${projectId}`);
  expect(project.source).toMatchObject({ provider: 'makerworld', canonicalUrl: sources[0][3], creator, license: 'CC0-1.0', accessRoute: 'assisted_import',
    acquiredAt: expect.any(String), fileSha256: createHash('sha256').update(cube.buffer).digest('hex') });
  await navigate(page, 'Library');
  const projectCard = main.getByRole('article').filter({ has: page.getByRole('heading', { name: imported, exact: true }) });
  await projectCard.getByRole('button', { name: 'Details', exact: true }).click();
  await expect(main.getByText('Source and licence', { exact: true })).toBeVisible();
  await expect(main.getByText(sources[0][3], { exact: false })).toBeVisible();
});
