import type { Locator, Page, TestInfo } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import { cube } from './cube';
import { expect, isRequest } from './studio';

export async function nav(page: Page) {
  const menu = page.getByRole('button', { name: 'Open navigation', exact: true });
  if (await menu.isVisible()) await menu.click();
  const links = page.getByRole('navigation', { name: 'Studio navigation' });
  await expect(links).toBeVisible();
  return links;
}

export async function navigate(page: Page, name: string) {
  const links = await nav(page);
  await links.getByRole('link', { name, exact: true }).click();
}

export async function importCube(form: Locator, title: string) {
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles(cube);
  await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  const open = form.getByRole('button', { name: 'Open imported project', exact: true });
  await expect(open).toBeVisible({ timeout: 35_000 });
  await open.click();
}

export async function libraryImport(page: Page, title: string) {
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Import model', exact: true }).click();
  await importCube(main.locator('form.upload'), title);
  await expect(main.getByRole('heading', { name: title, exact: true })).toBeVisible();
  await expect(main.getByText('20 × 20 × 20', { exact: true })).toBeVisible();
  return new URL(page.url()).hash.split('/').at(-1)!;
}

export async function previewEdit(page: Page, trigger: Locator, revision: number, source: 'user' | 'ai') {
  const project = new URL(page.url()).hash.split('/').at(-1)!;
  const response = page.waitForResponse(r => isRequest(`/projects/${project}/operations/preview`, 'POST')(r.request()));
  await trigger.click();
  const queued = await response;
  expect(queued.status()).toBe(202);
  expect(queued.request().postDataJSON()).toMatchObject({ source, expectedRevision: revision, operation: 'scale' });
  await expect(page.getByText('REVIEW EXACT CHANGES')).toBeVisible({ timeout: 35_000 });
  await expect(page.getByRole('button', { name: 'Apply edit', exact: true })).toBeEnabled();
  await expect(page.getByText(`REV ${revision}`, { exact: true })).toBeVisible();
  return (await queued.json() as { id: string }).id;
}

type Target = { name: string; locator: Locator; interactive?: boolean };

/** Check rendered CSS pixels/occlusion, not only presence in the accessibility tree. */
export async function visualEvidence(page: Page, info: TestInfo, name: string, targets: Target[]) {
  const measurements = [];
  for (const { name: label, locator, interactive = false } of targets) {
    await expect(locator, label).toBeVisible();
    await locator.scrollIntoViewIfNeeded();
    const bounds = await locator.evaluate(el => {
      const { x, y, width, height } = el.getBoundingClientRect();
      const viewport = window.visualViewport!;
      const center = document.elementFromPoint(x + width / 2, y + height / 2);
      return { x, y, width, height, viewportWidth: viewport.width, viewportHeight: viewport.height,
        hit: !!center && el.contains(center) };
    });
    measurements.push({ label, interactive, ...bounds });
  }
  const documentMetrics = await page.evaluate(() => {
    const doc = document.documentElement;
    const navigation = performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined;
    return { width: doc.clientWidth, height: doc.clientHeight, scrollWidth: doc.scrollWidth, scrollHeight: doc.scrollHeight,
      dpr: devicePixelRatio, scale: window.visualViewport?.scale,
      navigation: navigation && { responseStart: Math.round(navigation.responseStart), domContentLoaded: Math.round(navigation.domContentLoadedEventEnd) } };
  });
  await page.evaluate(() => window.scrollTo(0, 0));
  const image = info.outputPath(`${name}.png`);
  await page.screenshot({ path: image, scale: 'css', animations: 'disabled', fullPage: true });
  await info.attach(name, { path: image, contentType: 'image/png' });
  const extents = info.outputPath(`${name}-extents.json`);
  await writeFile(extents, JSON.stringify({ document: documentMetrics, targets: measurements }, null, 2));
  await info.attach(`${name}-extents`, { path: extents, contentType: 'application/json' });
  await info.attach(`${name}-aria`, { body: await page.getByRole('main').ariaSnapshot(), contentType: 'text/plain' });
  expect(documentMetrics.scrollWidth, `${name}: no document overflow`).toBeLessThanOrEqual(documentMetrics.width + 1);
  for (const box of measurements) {
    expect(box.x, `${box.label}: left edge`).toBeGreaterThanOrEqual(-1);
    expect(box.x + box.width, `${box.label}: right edge`).toBeLessThanOrEqual(box.viewportWidth + 1);
    if (box.interactive) {
      expect(box.width, `${box.label}: width (CSS px)`).toBeGreaterThanOrEqual(24);
      expect(box.height, `${box.label}: height (CSS px)`).toBeGreaterThanOrEqual(24);
      expect(box.y, `${box.label}: visible top after scroll`).toBeGreaterThanOrEqual(-1);
      expect(box.y + box.height, `${box.label}: visible bottom after scroll`).toBeLessThanOrEqual(box.viewportHeight + 1);
      expect(box.hit, `${box.label}: unobscured center`).toBe(true);
    }
  }
}
