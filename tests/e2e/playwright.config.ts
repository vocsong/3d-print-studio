import { defineConfig, devices } from '@playwright/test';
import { join } from 'node:path';

const channel = process.env.STUDIO_E2E_CHANNEL;
if (channel && !['chrome', 'msedge', 'chromium'].includes(channel)) {
  throw new Error('STUDIO_E2E_CHANNEL must be chrome, msedge, or chromium.');
}

export default defineConfig({
  testDir: '.',
  globalSetup: './support/build.ts',
  outputDir: join(__dirname, 'test-results'),
  reporter: [['list'], ['html', { outputFolder: join(__dirname, 'playwright-report'), open: 'never' }]],
  timeout: 75_000,
  expect: { timeout: 12_000 },
  workers: 2,
  use: {
    browserName: 'chromium',
    actionTimeout: 12_000,
    channel,
    serviceWorkers: 'block',
    locale: 'en-SG',
    timezoneId: 'Asia/Singapore',
    contextOptions: { reducedMotion: 'reduce' },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    launchOptions: {
      args: ['--enable-unsafe-swiftshader', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'],
    },
  },
  projects: [
    { name: 'desktop', testIgnore: '**/native.spec.ts', use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } } },
    { name: 'phone', testIgnore: ['**/native.spec.ts', '**/maintenance.spec.ts', '**/placement.spec.ts'], use: { ...devices['Pixel 7'] } },
    { name: 'native', testMatch: '**/native.spec.ts', use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } } },
  ],
});
