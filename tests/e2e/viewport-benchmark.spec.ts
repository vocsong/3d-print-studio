import type { Response } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { arch, cpus, platform, release, tmpdir, totalmem, version } from 'node:os';
import { join, resolve } from 'node:path';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, bootstrap, expect, readJson, test } from './support/studio';
import { installViewportProbe } from './support/viewport-benchmark';

const repo = resolve(__dirname, '../..');
const generator = 'scripts/benchmark-fixtures';
const manifest = 'tests/fixtures/benchmarks/fixtures.json';
const chromeArgs = [
  '--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader',
  '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
  '--proxy-server=http://127.0.0.1:1', '--proxy-bypass-list=127.0.0.1',
];
const warmupMs = 1000, measureMs = 4000, targetFps = 30;
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const round = (value: number) => Number(value.toFixed(2));
type Project = components['schemas']['Project'];
type Recipe = { recipe: string; licence: string; cases: Array<{
  id: string; subdivisions: number; objects: Array<{ sizeMm: number[]; originMm: number[] }>;
}> };

test.skip(process.env.STUDIO_E2E_VIEWPORT_BENCHMARK !== '1', 'Opt in to the isolated viewport benchmark');
test.use({ channel: 'chrome', headless: true, launchOptions: { args: chromeArgs }, trace: 'off', screenshot: 'off', video: 'off' });
test.describe.configure({ retries: 0 });

async function mediumFixture() {
  const tmp = await mkdtemp(join(tmpdir(), 'studio-viewport-fixture-'));
  try {
    const file = join(tmp, 'medium.3mf');
    const python = join(repo, '.venv', ...(process.platform === 'win32' ? ['Scripts', 'python.exe'] : ['bin', 'python']));
    // Import only the shared deterministic generator; don't run any Python benchmarks.
    const pythonVersion = execFileSync(python, ['-IB', '-c', `
import json, runpy, sys
from pathlib import Path
recipe = runpy.run_path(sys.argv[1])
manifest = json.loads(recipe['MANIFEST'].read_text(encoding='utf-8'))
recipe['make_fixture'](next(c for c in manifest['cases'] if c['id'] == 'medium'), Path(sys.argv[2]))
print(sys.version.split()[0])
`, join(repo, generator), file], { cwd: repo, encoding: 'utf8', windowsHide: true, timeout: 10_000 }).trim();
    const { recipe, licence, cases } = JSON.parse(await readFile(join(repo, manifest), 'utf8')) as Recipe;
    const { subdivisions, objects } = cases.find(c => c.id === 'medium')!;
    return { bytes: await readFile(file), pythonVersion, recipe, licence, subdivisions, objects };
  } finally {
    await rm(tmp, { recursive: true, force: true });
  }
}

async function validatePreview(reply: Response, triangles: number) {
  expect(reply.status()).toBe(200);
  expect(reply.request().method()).toBe('GET');
  expect(reply.headers()['content-type']).toBe('model/gltf-binary');
  const bytes = await reply.body();
  const hash = sha256(bytes);
  // Published asset IDs are opaque; the derived filename still carries the content hash.
  expect(reply.headers()['content-disposition']).toContain(`preview-${hash}.glb`);
  expect(bytes.toString('ascii', 0, 4)).toBe('glTF');
  expect(bytes.readUInt32LE(4)).toBe(2);
  expect(bytes.readUInt32LE(8)).toBe(bytes.length);
  expect(bytes.toString('ascii', 16, 20)).toBe('JSON');
  const gltf = JSON.parse(bytes.toString('utf8', 20, 20 + bytes.readUInt32LE(12)));
  expect(gltf.meshes).toHaveLength(1);
  expect(gltf.meshes[0].primitives).toHaveLength(1);
  const mesh = gltf.meshes[0].primitives[0];
  expect(mesh.mode).toBe(4);
  expect(mesh.indices).toBeUndefined();
  expect(gltf.accessors[mesh.attributes.POSITION].count).toBe(3 * triangles);
  return { bytes: bytes.length, triangles, sha256: hash };
}

test('O03 / §20: medium Studio viewport orbit benchmark', async ({ page, context, browser, studio, isMobile, hasTouch }, info) => {
  expect(info.config.workers, 'Run this benchmark by itself with --workers=1').toBe(1);
  expect(['desktop', 'phone']).toContain(info.project.name);
  const phone = info.project.name === 'phone';
  expect([isMobile, hasTouch]).toEqual([phone, phone]);

  const { bytes, pythonVersion, recipe, licence, subdivisions, objects } = await mediumFixture();
  const trianglesPerObject = 12 * subdivisions ** 2;
  await bootstrap(page, studio);
  const created = await page.request.post(`${studio.origin}${API}/printers`, {
    data: { name: 'Viewport benchmark simulator', adapter: 'simulator' }, headers: { Origin: studio.origin }, maxRedirects: 0,
  });
  expect(created.status()).toBe(201);
  const simulator = { adapter: 'simulator', identity: { model: 'P2S Simulator', firmware: 'sim-1', verified: true } };
  expect(await readJson<{ items: unknown[] }>(page, '/printers')).toMatchObject({ items: [simulator] });

  const previews = new Map<string, Response>();
  page.on('response', response => {
    const url = new URL(response.url());
    if (url.origin === studio.origin && url.pathname.startsWith(`${API}/assets/`)) {
      previews.set(url.pathname.split('/').at(-1)!, response);
    }
  });
  const title = 'Synthetic medium viewport benchmark';
  const main = page.getByRole('main');
  await main.getByRole('button', { name: 'Import model', exact: true }).click();
  const form = main.locator('form.upload');
  await form.getByLabel('Choose a model file', { exact: false }).setInputFiles({ name: 'medium.3mf', mimeType: 'model/3mf', buffer: bytes });
  await form.getByRole('textbox', { name: 'Project name' }).fill(title);
  await form.getByRole('button', { name: 'Import model', exact: true }).click();
  const open = form.getByRole('button', { name: 'Open imported project', exact: true });
  await expect(open).toBeVisible({ timeout: 35_000 });
  await open.click();
  await expect(main.getByRole('heading', { name: title, exact: true })).toBeVisible();
  const projectId = new URL(page.url()).hash.split('/').at(-1)!;
  const { currentRevision, scene } = await readJson<Project>(page, `/projects/${projectId}`);
  expect(currentRevision).toBe(1);
  expect(scene.plates).toHaveLength(1);
  expect(scene.plates[0].objectIds).toEqual(scene.objects.map(o => o.objectId));
  const bounds = objects.map(({ originMm, sizeMm }) => [originMm, originMm.map((v, i) => v + sizeMm[i])]);
  expect(scene.objects).toMatchObject(objects.map(({ sizeMm }, i) => ({
    dimensions: sizeMm, bounds: bounds[i], geometryReport: { triangles: trianglesPerObject },
  })));
  const previewIds = scene.objects.map(o => o.previewAssetId);
  expect(new Set(previewIds).size).toBe(objects.length);
  await expect.poll(() => previewIds.every(id => previews.has(id)), { message: 'Studio must fetch both revision preview assets' }).toBe(true);
  const glbs = await Promise.all(previewIds.map(id => validatePreview(previews.get(id)!, trianglesPerObject)));

  const canvas = page.getByLabel('Interactive 3D model view', { exact: true });
  await expect(canvas).toBeVisible();
  await expect(page.getByText('MODEL VIEW', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Move on plate' })).toHaveAttribute('aria-pressed', 'false');
  await canvas.evaluate(installViewportProbe, { objects: objects.length, trianglesPerObject });
  await page.getByRole('button', { name: 'Fit objects' }).click();
  await expect.poll(() => canvas.evaluate(c => (c as HTMLCanvasElement).studioBenchmark!.ready()), {
    message: 'Both imported GLBs must submit their full geometry before timing',
  }).toBe(true);
  await canvas.scrollIntoViewIfNeeded();
  const graphics = await canvas.evaluate(c => (c as HTMLCanvasElement).studioBenchmark!.environment());
  expect(graphics.renderer, 'Identify the actual software WebGL backend').toMatch(/SwiftShader/i);
  expect(graphics.coarsePointer).toBe(phone);
  const point = await canvas.evaluate(c => {
    const r = c.getBoundingClientRect();
    const x = Math.round((Math.max(r.left, 0) + Math.min(r.right, innerWidth)) / 2);
    const y = Math.round((Math.max(r.top, 0) + Math.min(r.bottom, innerHeight)) / 2);
    if (document.elementFromPoint(x, y) !== c) throw new Error('Orbit start must hit the visible Studio canvas');
    return { x, y };
  });
  const touch = phone ? await context.newCDPSession(page) : undefined;
  if (touch) await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [point] });
  else { await page.mouse.move(point.x, point.y); await page.mouse.down(); }
  const sample = await canvas.evaluate((c, args) => (c as HTMLCanvasElement).studioBenchmark!.orbit(...args),
    [warmupMs, measureMs, phone ? 'touch' : 'mouse'] as const).finally(async () => {
      if (touch) { await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); await touch.detach(); }
      else await page.mouse.up();
    });
  const { submissionOffsetsMs: offsets, ...gesture } = sample;
  const perSecond = Array.from({ length: measureMs / 1000 }, (_, i) => offsets.filter(t => Math.floor(t / 1000) === i).length);
  expect(gesture.incompleteOrbitCallbacks, 'Measured orbit callbacks must submit both full GLBs').toBe(0);
  expect(Math.min(...perSecond), 'Full-scene submissions must persist through all four seconds').toBeGreaterThan(0);
  const intervals = offsets.slice(1).map((time, i) => time - offsets[i]).sort((a, b) => a - b);
  const percentile = (q: number) => round(intervals[Math.ceil(intervals.length * q) - 1]);
  const rate = offsets.length / (measureMs / 1000);

  const files = [generator, manifest, 'apps/web/src/Viewport.tsx', 'apps/web/package-lock.json',
    'tests/e2e/playwright.config.ts', 'tests/e2e/support/studio.ts', 'tests/e2e/support/viewport-benchmark.ts',
    'tests/e2e/viewport-benchmark.spec.ts'];
  const sourceFilesSha256 = Object.fromEntries(await Promise.all(files.map(async file => [file, sha256(await readFile(join(repo, file)))])));
  const web = JSON.parse(await readFile(join(repo, 'apps/web/package.json'), 'utf8'));
  const cpusInfo = cpus();
  const report = {
    schemaVersion: 1, recordedAtUtc: new Date().toISOString(),
    environment: {
      platform: platform(), os: version(), osRelease: release(), arch: arch(), cpu: cpusInfo[0]?.model,
      logicalCpus: cpusInfo.length, ramBytes: totalmem(), node: process.version, python: pythonVersion,
      playwright: web.devDependencies['@playwright/test'], three: web.dependencies.three,
      project: info.project.name, device: phone ? 'Pixel 7 emulation' : 'Desktop Chrome', isMobile, hasTouch,
      channel: 'chrome', chrome: browser.version(), headless: true, chromeArgs, graphicsBackend: 'software (SwiftShader)', ...graphics,
    },
    studio: { mode: 'development', printer: simulator, loopbackOnly: true },
    fixture: {
      id: 'medium', recipe, licence, subdivisions, plates: scene.plates.length, objects: objects.length, objectBoundsMm: bounds,
      triangles: objects.length * trianglesPerObject, inputBytes: bytes.length, inputSha256: sha256(bytes), glbs,
    },
    metric: 'Full-geometry WebGL draw submissions in orbit-triggered rAF callbacks; not GPU completion or display FPS',
    gesture,
    result: {
      fullSceneSubmissions: offsets.length, submissionsInEachSecond: perSecond, submissionsPerSecond: round(rate),
      interSubmissionMs: { samples: intervals.length, p50: percentile(0.50), p95: percentile(0.95), max: round(intervals.at(-1)!) },
      referenceFps: targetFps, referenceIntervalMs: round(1000 / targetFps), deltaFrom30PerSecond: round(rate - targetFps),
    },
    sourceFilesSha256,
  };
  await writeFile(info.outputPath('viewport.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(`${info.project.name}: ${offsets.length} full-scene submissions / ${measureMs} ms = ${round(rate)}/s (30 fps reference; software submissions only)`);
});
