import { expect, test as base } from '@playwright/test';
import type { Page, Request } from '@playwright/test';
import { execFile, spawn, spawnSync } from 'node:child_process';
import { mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

export { expect };
export const API = '/api/v1';
export const owner = { username: 'e2e-owner', password: 'e2e-synthetic-only-20mm' };
const repo = resolve(__dirname, '../../..');
const isWindows = process.platform === 'win32';
const python = join(repo, '.venv', ...(isWindows ? ['Scripts', 'python.exe'] : ['bin', 'python']));

async function unusedPort(): Promise<number> {
  const server = createServer();
  return new Promise((resolvePort, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      server.close(error => error ? reject(error) : resolvePort((address as { port: number }).port));
    });
  });
}

type Fixture = 'default' | 'localSliceRetry' | 'wallCalibration';

function serverProcess(port: number, state: string, dist: string, fixture: Fixture, onLog: (text: string) => void) {
  const factory = fixture === 'wallCalibration' ? 'wall_calibration_fixture:create_app'
    : fixture === 'localSliceRetry' ? 'retry_fixture:create_app' : 'services.api.app:create_app';
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.toUpperCase() === 'STUDIO_E2E_WALL_CALIBRATION') delete env[key];
  }
  const child = spawn(python, [
    '-B', '-m', 'uvicorn', factory, '--factory', '--host', '127.0.0.1',
    '--port', String(port), '--no-access-log', '--timeout-graceful-shutdown', '3',
  ], {
    cwd: repo,
    env: {
      ...env,
      PYTHONPATH: join(__dirname, 'offline'), PYTHONNOUSERSITE: '1', PYTHONUTF8: '1',
      STUDIO_STATE: state, STUDIO_WEB: dist, STUDIO_ORIGIN: `http://127.0.0.1:${port}`,
      STUDIO_MODE: 'development', STUDIO_SIMULATOR: '1', STUDIO_EVENT_RETENTION_DAYS: '30',
      ...(fixture !== 'default' ? { STUDIO_E2E_TEMP_ROOT: dirname(state) } : {}),
      ...(fixture === 'wallCalibration' ? { STUDIO_E2E_WALL_CALIBRATION: '1' } : {}),
    },
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  let closed = false;
  let spawnError: Error | undefined;
  const record = (chunk: Buffer) => {
    log = (log + chunk.toString()).slice(-12_000);
    onLog(chunk.toString());
  };
  child.stdout.on('data', record);
  child.stderr.on('data', record);
  child.once('error', error => { spawnError = error; });
  const exit = new Promise<void>(done => child.once('close', () => { closed = true; done(); }));
  return {
    async ready() {
      const deadline = Date.now() + 25_000;
      while (!closed && Date.now() < deadline) {
        if (log.includes('STUDIO_E2E_LOOPBACK_ONLY') && log.includes(`Uvicorn running on http://127.0.0.1:${port}`)) {
          const res = await fetch(`http://127.0.0.1:${port}${API}/health`, { signal: AbortSignal.timeout(1_000) });
          if (res.ok && (await res.json()).status === 'ok') return;
        }
        await delay(100);
      }
      throw new Error(`Studio did not start using ${python}. ${spawnError?.message ?? ''}\n${log}`);
    },
    async stop() {
      if (closed) return;
      // The Windows venv launcher owns a Python child. Stop only this fixture's process tree.
      if (isWindows && child.pid) {
        spawnSync('taskkill.exe', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 5_000 });
      } else {
        child.kill('SIGTERM');
      }
      await Promise.race([exit, delay(5_000, undefined, { ref: false })]);
      if (!closed) {
        child.kill('SIGKILL');
        await Promise.race([exit, delay(2_000, undefined, { ref: false })]);
      }
      if (!closed) throw new Error('The Studio fixture process did not stop.');
    },
  };
}

export type SeededSlice = {
  id: string; projectId: string; revision: number; assetId: string; previewAssetId: string; artifactSha256: string;
  projectPlate: string; plate: number; filename: string; internalPath: string;
  scope: 'local-slice-review'; sliceFingerprint: string;
  provenance: { previewSha256: string; artifactSha256: string; schemaVersion: 1; synthetic: true };
  profile: { id: string; label: string; engine: string; variant: string; material: string; nozzleMm: number;
    plateType: string; layerHeightMm: number; profileHash: string };
  engine: { id: string; version: string; variant: string };
  filaments: Array<{ projectFilamentId: string; material: string; index: number; used: boolean; color: string }>;
  summary: { plate: number; layerCount: number; segmentCount: number; envelopeMm: number[];
    boundsMm: { min: number[]; max: number[] }; estimatedSeconds: number; estimatedGrams: number;
    usedFilaments: number[]; filaments: Array<{ filamentId: number; material: string }> };
  diagnostics: Record<string, never>;
};
export type SeededSlices = { original: SeededSlice; decoy: SeededSlice };
type SeededCompletion = { jobId: string; attemptId: string; intentId: string; intentFingerprint: string };
type SeededCompletedPrint = SeededSlices & { completion: SeededCompletion };

const exec = promisify(execFile);
function seedQueuedSlices(state: string, projectId: string): Promise<SeededSlices>;
function seedQueuedSlices(state: string, projectId: string, simulatorId: string): Promise<SeededCompletedPrint>;
async function seedQueuedSlices(state: string, projectId: string, simulatorId?: string): Promise<SeededSlices> {
  try {
    const { stdout } = await exec(python, [
      '-I', '-B', '-X', 'utf8', join(__dirname, 'seed-queued-slices.py'), state, projectId, ...(simulatorId ? [simulatorId] : []),
    ], {
      cwd: state, shell: false, windowsHide: true, timeout: 15_000, maxBuffer: 16 * 1024,
      env: { SystemRoot: process.env.SystemRoot, STUDIO_E2E_TEMP_ROOT: dirname(state) },
    });
    return JSON.parse(stdout) as SeededSlices;
  } catch {
    // execFile and JSON.parse errors can contain the child's output; never echo it.
    throw new Error(simulatorId ? 'Could not seed a matched completion for this Studio E2E simulator.'
      : 'Could not seed queued slices for this Studio E2E revision-1 project.');
  }
}

export type GenerationFeedbackStage = 'running' | 'collecting' | 'retained';
async function seedGenerationFeedback(state: string, stage: GenerationFeedbackStage): Promise<void> {
  try {
    await exec(python, [
      '-I', '-S', '-B', '-X', 'utf8', join(__dirname, 'seed-generation-feedback.py'), state, stage,
    ], {
      cwd: state, shell: false, windowsHide: true, timeout: 15_000, maxBuffer: 16 * 1024,
      env: { SystemRoot: process.env.SystemRoot, STUDIO_E2E_TEMP_ROOT: dirname(state) },
    });
  } catch {
    // Do not surface paths or database details from the child process.
    throw new Error(`Could not seed the ${stage} generation feedback snapshot in this disposable E2E fixture.`);
  }
}

type SeededLibraryPages = { matchId: string };
async function seedLibraryPages(state: string): Promise<SeededLibraryPages> {
  try {
    const { stdout } = await exec(python, [
      '-I', '-S', '-B', '-X', 'utf8', join(__dirname, 'seed-library-pages.py'), state,
    ], {
      cwd: state, shell: false, windowsHide: true, timeout: 15_000, maxBuffer: 16 * 1024,
      env: { SystemRoot: process.env.SystemRoot, STUDIO_E2E_TEMP_ROOT: dirname(state) },
    });
    return JSON.parse(stdout) as SeededLibraryPages;
  } catch {
    throw new Error('Could not seed project pages in this disposable Studio E2E fixture.');
  }
}

type WallCalibrationMode = 'initial' | 'reissued';
export type Studio = {
  origin: string; restart: () => Promise<void>; seedQueuedSlices: (projectId: string) => Promise<SeededSlices>;
  seedCompletedPrint: (projectId: string, simulatorId: string) => Promise<SeededCompletedPrint>;
  seedGenerationFeedback: (stage: GenerationFeedbackStage) => Promise<void>;
  seedLibraryPages: () => Promise<SeededLibraryPages>;
  setWallCalibration: (mode: WallCalibrationMode) => Promise<void>;
};
export const test = base.extend<{ studio: Studio; localSliceRetry: boolean; wallCalibration: boolean }>({
  localSliceRetry: [false, { option: true }],
  wallCalibration: [false, { option: true }],
  studio: async ({ localSliceRetry, wallCalibration }, use, testInfo) => {
    if (localSliceRetry && wallCalibration) throw new Error('The Studio E2E fixtures are mutually exclusive.');
    const fixture = wallCalibration ? 'wallCalibration' : localSliceRetry ? 'localSliceRetry' : 'default';
    const dist = process.env.STUDIO_E2E_WEB;
    if (!dist) throw new Error('The isolated E2E web build was not initialized.');
    const port = await unusedPort();
    const state = await mkdtemp(join(resolve(tmpdir()), 'se2e-'));
    let output = '';
    let attemptedEgress = false;
    const start = () => serverProcess(port, state, dist, fixture, text => {
      output = (output + text).slice(-25_000);
      attemptedEgress ||= output.includes('STUDIO_E2E_EGRESS_BLOCKED');
    });
    const setWallCalibration = async (mode: WallCalibrationMode) => {
      if (!wallCalibration || (mode !== 'initial' && mode !== 'reissued')) {
        throw new Error('Wall calibration modes are available only in the opted-in Studio E2E fixture.');
      }
      const file = join(state, 'wall-calibration-mode');
      // Keep concurrent readers on a complete mode value and never write into the shared temp parent.
      await writeFile(`${file}.next`, mode, { flag: 'wx' });
      await rename(`${file}.next`, file);
    };
    try {
      if (wallCalibration) await setWallCalibration('initial');
      let running = start();
      try {
        await running.ready();
        await use({
          origin: `http://127.0.0.1:${port}`,
          seedQueuedSlices: projectId => seedQueuedSlices(state, projectId),
          seedCompletedPrint: (projectId, simulatorId) => seedQueuedSlices(state, projectId, simulatorId),
          seedGenerationFeedback: stage => seedGenerationFeedback(state, stage),
          seedLibraryPages: () => seedLibraryPages(state),
          setWallCalibration,
          restart: async () => {
            await running.stop();
            running = start();
            await running.ready();
          },
        });
      } finally {
        await running.stop();
      }
    } finally {
      if (testInfo.status !== testInfo.expectedStatus || attemptedEgress) {
        await testInfo.attach('uvicorn', { body: output, contentType: 'text/plain' });
      }
      await rm(state, { recursive: true, force: true, maxRetries: 5 });
      expect(attemptedEgress, 'No Python backend egress attempted').toBe(false);
    }
  },
  baseURL: async ({ studio }, use) => use(studio.origin),
  context: async ({ context, studio }, use) => {
    const blocked: string[] = [];
    await context.route('**/*', async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin !== studio.origin) {
        blocked.push(url.origin);
        return route.abort('internetdisconnected');
      }
      if ((url.pathname === `${API}/printers` && request.method() === 'POST' && request.postDataJSON()?.adapter !== 'simulator') ||
          url.pathname.endsWith('/connection') && url.pathname.startsWith(`${API}/printers/`)) {
        blocked.push('non-simulator printer configuration');
        return route.abort('blockedbyclient');
      }
      return route.continue();
    });
    await context.routeWebSocket('**/*', async socket => {
      blocked.push(new URL(socket.url()).origin);
      await socket.close();
    });
    await use(context);
    expect(blocked, 'App makes only same-origin HTTP requests and uses no live hardware').toEqual([]);
  },
});

export async function bootstrap(page: Page, studio: Studio) {
  const result = await page.request.post(`${studio.origin}${API}/auth/setup`, { data: owner, headers: { Origin: studio.origin } });
  expect(result.status()).toBe(201);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Model library' })).toBeVisible();
}

export async function readJson<T>(page: Page, path: `/${string}`): Promise<T> {
  const result = await page.request.get(API + path);
  await expect(result).toBeOK();
  return result.json();
}

export function isRequest(path: `/${string}`, method: string) {
  return (request: Request) => request.method() === method && new URL(request.url()).pathname === API + path;
}
