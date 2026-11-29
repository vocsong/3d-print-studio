import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

export default function build() {
  const web = resolve(__dirname, '../../../apps/web');
  const dist = mkdtempSync(join(tmpdir(), 'studio-e2e-web-'));
  const cleanup = () => rmSync(dist, { recursive: true, force: true, maxRetries: 5 });
  try {
    const result = spawnSync(process.execPath, [join(web, 'node_modules/vite/bin/vite.js'), 'build', '--outDir', dist], {
      cwd: web, env: { ...process.env, NODE_ENV: 'production' }, stdio: 'inherit',
    });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error('Could not build the Studio SPA (see Vite output above).');
    process.env.STUDIO_E2E_WEB = dist;
    return cleanup;
  } catch (error) {
    cleanup();
    throw error;
  }
}
