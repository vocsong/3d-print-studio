import type { Locator } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, readJson, test } from './support/studio';
import { libraryImport, visualEvidence } from './support/ui';

type Schemas = components['schemas'];
type Entries = { min: number; max: number } | null;
type AdvancedReview = {
  sparseInfillPattern: 'grid' | 'gyroid' | null;
  nominalOuterWallWidthMm: number | null;
  initialLayerSpeedEntriesMmPerSecond: Entries;
  outerWallSpeedEntriesMmPerSecond: Entries;
  volumetricLimitEntriesMm3PerSecond: Entries;
  firstLayerNozzleC: number | null;
  laterLayerNozzleC: number | null;
  firstLayerBedC: number | null;
  laterLayerBedC: number | null;
  flowRatio: number | null;
};

// Deliberately allow pre-advanced advertisements as well as the display-only extension.
const legacy: Omit<Schemas['PreparationProfile'], 'advancedReview'> = {
  id: 'fixture-legacy', label: 'Older PLA preset', engine: 'fixture', variant: 'fixture-v1', profileHash: 'a'.repeat(64),
  machine: 'Fixture machine', material: 'PLA', bedType: 'Textured PEI', nozzleMm: 0.4, layerHeightMm: 0.2,
  presets: { process: 'Fixture standard' }, effectiveHashes: {}, sourceHashes: {}, usedFilaments: [1],
  upstreamFilamentId: 'fixture-filament', approvedFor: 'local-slice-review', buildEnvelopeMm: { min: [0, 0, 0], max: [256, 256, 256] },
  processReview: { firstLayerHeightMm: 0.2, wallLoops: 2, sparseInfillPercent: 15, supportsEnabled: false, brimPolicy: null },
};
const pla = {
  ...legacy, id: 'fixture-pla', label: 'Fixture PLA', profileHash: 'b'.repeat(64),
  advancedReview: {
    sparseInfillPattern: 'grid', nominalOuterWallWidthMm: 0.42, initialLayerSpeedEntriesMmPerSecond: { min: 50, max: 50 },
    outerWallSpeedEntriesMmPerSecond: { min: 200, max: 500 }, volumetricLimitEntriesMm3PerSecond: { min: 21, max: 40 },
    firstLayerNozzleC: 220, laterLayerNozzleC: 220, firstLayerBedC: 55, laterLayerBedC: 55, flowRatio: 0.98,
  } satisfies AdvancedReview,
};
const petg = {
  ...legacy, id: 'fixture-petg', label: 'Fixture PETG', material: 'PETG', profileHash: 'c'.repeat(64),
  advancedReview: { ...pla.advancedReview, sparseInfillPattern: 'gyroid', firstLayerNozzleC: 230, laterLayerNozzleC: 245,
    firstLayerBedC: 70, laterLayerBedC: 70, flowRatio: 0.95 } satisfies AdvancedReview,
};
const partial = {
  ...legacy, id: 'fixture-partial', label: 'Partly reported preset', profileHash: 'd'.repeat(64),
  advancedReview: { ...petg.advancedReview, firstLayerNozzleC: null, laterLayerBedC: null,
    outerWallSpeedEntriesMmPerSecond: null, flowRatio: null } satisfies AdvancedReview,
};

const plaRows = {
  'Infill pattern': 'Grid',
  'Nominal outer-wall width': '0.42 mm',
  'First-layer speed entries': '50 mm/s',
  'Outer-wall speed entries': '200–500 mm/s',
  'Volumetric limit entries': '21–40 mm³/s',
  'Nozzle preset targets': '220 °C first layer · 220 °C later layers',
  'Bed preset targets': '55 °C first layer · 55 °C later layers',
  'Flow multiplier': '0.98×',
};
const petgRows = {
  ...plaRows, 'Infill pattern': 'Gyroid', 'Nozzle preset targets': '230 °C first layer · 245 °C later layers',
  'Bed preset targets': '70 °C first layer · 70 °C later layers', 'Flow multiplier': '0.95×',
};

async function expectValues(panel: Locator, rows: Record<string, string>) {
  for (const [label, value] of Object.entries(rows)) {
    const row = panel.getByText(label, { exact: true }).locator('..');
    await expect(row.getByText(value, { exact: true }), label).toBeVisible();
  }
}

test('§12.2: Prepare reviews advanced preset values without changing the project or slicing', async ({ page, studio }, info) => {
  await bootstrap(page, studio);
  const project = await libraryImport(page, 'Advanced preset review fixture');
  const path = `/projects/${project}` as const;
  const before = await readJson<Schemas['Project']>(page, path);

  // Only the profile advertisement is synthetic. Refuse and record any write after import,
  // so a regression cannot start a slice, adjust the project, or reach a paid/hardware action.
  const writes: string[] = [];
  await page.route(`${studio.origin}${API}/**`, async route => {
    const request = route.request();
    if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return route.fallback();
    writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    await route.abort('blockedbyclient');
  });
  await page.route(`${studio.origin}${API}/profiles`, route => route.request().method() === 'GET'
    ? route.fulfill({ json: [pla, petg, legacy, partial] }) : route.fallback());

  await page.getByRole('button', { name: 'Prepare plate', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Prepare plate', exact: true })).toBeVisible();
  const selection = page.getByRole('combobox', { name: 'Effective profile', exact: true });
  await expect(selection).toHaveValue(pla.id);
  const review = page.locator('summary').filter({ hasText: /^Review effective settings$/ });
  const advanced = review.locator('..').locator('summary').filter({ hasText: /^Advanced preset values$/ });
  const panel = advanced.locator('..');
  await review.click();
  await expect(advanced).toBeVisible();
  await expect(panel).toHaveJSProperty('open', false);
  await advanced.click();
  await expect(panel).toHaveJSProperty('open', true);

  await test.step('Show PLA facts and explain the limits of the advertised entries', async () => {
    await expectValues(panel, plaRows);
    await expect(panel).toContainText(/preset entries/i);
    await expect(panel).toContainText(/not achieved speed or flow/i);
    await expect(panel).toContainText(/(?:not|nor)[^.]*editable ranges/i);
    await expect(panel).toContainText(/no array index is (?:guessed|assumed|selected)/i);
    await expect(panel.locator('input, select, textarea, button, [contenteditable]:not([contenteditable="false"])')).toHaveCount(0);
  });

  await test.step('Keep the review readable and current as material changes', async () => {
    await selection.selectOption(petg.id);
    await expectValues(panel, petgRows);
    for (const value of Object.values(plaRows).filter(value => !Object.values(petgRows).includes(value))) {
      await expect(panel.getByText(value, { exact: true })).toHaveCount(0);
    }
    await visualEvidence(page, info, 'advanced-preset-petg', [
      { name: 'Effective profile', locator: selection },
      { name: 'Advanced preset values', locator: advanced },
      { name: 'Two stage nozzle targets', locator: panel.getByText(petgRows['Nozzle preset targets'], { exact: true }) },
    ]);
  });

  await test.step('Older or incomplete advertisements do not borrow previous values', async () => {
    await selection.selectOption(legacy.id);
    await expectValues(panel, Object.fromEntries(Object.keys(plaRows).map(label => [label, 'Unknown'])));
    for (const value of new Set([...Object.values(plaRows), ...Object.values(petgRows)])) {
      await expect(panel.getByText(value, { exact: true })).toHaveCount(0);
    }
    await selection.selectOption(partial.id);
    await expectValues(panel, { ...petgRows, 'Outer-wall speed entries': 'Unknown', 'Flow multiplier': 'Unknown',
      'Nozzle preset targets': 'Unknown first layer · 245 °C later layers',
      'Bed preset targets': '70 °C first layer · Unknown later layers' });
  });

  await advanced.click();
  await expect(panel).toHaveJSProperty('open', false);
  expect(await readJson<Schemas['Project']>(page, path)).toEqual(before);
  const jobs = await readJson<Schemas['Job'][]>(page, '/jobs');
  expect(jobs.filter(job => job.kind === 'slice')).toEqual([]);
  expect(writes, 'Prepare review and profile selection must not send mutation or slice requests').toEqual([]);
});
