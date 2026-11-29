import type { Locator } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, expect, isRequest, owner, readJson, test } from './support/studio';
import { navigate } from './support/ui';

type Report = components['schemas']['DiagnosticsReport'];
type Timing = Report['serviceTiming'];
type BrowserReport = Omit<Report, 'serviceTiming'> & { serviceTiming?: Timing };

const observedAt = '2026-11-28T12:00:00.000Z';
const gap = { seconds: 75, observedAt };
const scenarios = [
  { timing: { state: 'sampling', lastGap: null }, text: 'Waiting for the first timer check.' },
  { timing: { state: 'no_gap_observed', lastGap: null }, text: 'No gap of 30 seconds or longer observed since Studio started.' },
  { timing: { state: 'gap_observed', lastGap: { ...gap, clock: 'monotonic' } }, text: '75 seconds between service timer checks.' },
  { timing: { state: 'gap_observed', lastGap: { ...gap, clock: 'wall' } }, text: 'Wall clock advanced by 75 seconds between checks.' },
  { timing: undefined, text: 'Service timing is not available.' },
] as const satisfies readonly { timing: Timing | undefined; text: string }[];

// Relative paths keep native engines unavailable even when installed on the test host.
const slicerPaths = new Map<string, string | undefined>();
test.beforeAll(() => {
  for (const key of ['STUDIO_BAMBU_BIN', 'STUDIO_ORCA_BIN']) {
    slicerPaths.set(key, process.env[key]);
    process.env[key] = 'no-native-engine-for-service-timing';
  }
});
test.afterAll(() => {
  for (const [key, value] of slicerPaths) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
});

test('§6.3: Settings refresh shows service timing without starting work', async ({ context, isMobile, page, request, studio }) => {
  // Seed the private loopback service without sharing the setup session with the browser.
  const setup = await request.post(`${studio.origin}${API}/auth/setup`, { data: owner, headers: { Origin: studio.origin }, maxRedirects: 0 });
  expect(setup.status()).toBe(201);

  const blocked: string[] = [];
  const isLogin = isRequest('/auth/login', 'POST');
  let signingIn = false;
  await context.route(`${studio.origin}${API}/**`, route => {
    const req = route.request();
    if (signingIn && isLogin(req)) {
      signingIn = false;
      return route.fallback();
    }
    if (['GET', 'HEAD', 'OPTIONS'].includes(req.method())) return route.fallback();
    blocked.push(`${req.method()} ${new URL(req.url()).pathname}`);
    return route.abort('blockedbyclient');
  });

  const [sampling, ...refreshed] = scenarios;
  let timing: Timing | undefined = sampling.timing;
  let failRefresh = false;
  const isDiagnosticsGet = isRequest('/diagnostics', 'GET');
  await page.route(url => url.origin === studio.origin && url.pathname === `${API}/diagnostics`, async route => {
    if (!isDiagnosticsGet(route.request())) return route.fallback();
    if (failRefresh) return route.fulfill({ status: 503, json: { code: 'FIXTURE_UNAVAILABLE', message: 'Diagnostics refresh failed.' } });
    const fixture = timing;
    const original = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
    if (original.status() !== 200) return route.fulfill({ response: original });
    // Timing is the only synthetic field. Keep the real authenticated report (including local status).
    const report = await original.json() as BrowserReport;
    if (fixture === undefined) delete report.serviceTiming;
    else report.serviceTiming = fixture;
    const headers = original.headers();
    delete headers['content-length'];
    return route.fulfill({ response: original, headers, json: report });
  });

  const activate = (control: Locator) => isMobile ? control.tap() : control.click();
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Back to the workshop', exact: true })).toBeVisible();
  await page.getByLabel('Username', { exact: true }).fill(owner.username);
  await page.getByLabel('Password', { exact: true }).fill(owner.password);
  signingIn = true;
  const [login] = await Promise.all([
    page.waitForResponse(r => isLogin(r.request())),
    activate(page.getByRole('button', { name: 'Sign in', exact: true })),
  ]);
  expect(login.status()).toBe(200);
  await expect(page.getByRole('heading', { name: 'Model library', exact: true })).toBeVisible();

  const diagnostics = page.getByRole('region', { name: 'Diagnostics', exact: true });
  const heading = diagnostics.getByRole('heading', { name: 'Service timer', exact: true });
  const refresh = diagnostics.getByRole('button', { name: 'Refresh diagnostics', exact: true });
  const stamp = diagnostics.locator(`time[datetime="${observedAt}"]`);

  async function expectTimingAfter(scenario: (typeof scenarios)[number], action: () => Promise<void>, timeout: number) {
    const [response] = await Promise.all([page.waitForResponse(r => isDiagnosticsGet(r.request()), { timeout }), action()]);
    expect(response.status()).toBe(200);
    const report = await response.json() as BrowserReport;
    if (scenario.timing === undefined) expect(report).not.toHaveProperty('serviceTiming');
    else expect(report.serviceTiming).toEqual(scenario.timing);

    await expect(heading).toBeVisible();
    await expect(diagnostics.getByText(scenario.text, { exact: true })).toBeVisible();
    await expect(diagnostics.getByText(/^This does not confirm sleep or wake\./)).toBeVisible();
    for (const other of scenarios.filter(other => other !== scenario)) {
      await expect(diagnostics.getByText(other.text, { exact: true })).toHaveCount(0);
    }
    if (scenario.timing?.lastGap) await expect(stamp).toBeVisible();
    else await expect(stamp).toHaveCount(0);
  }

  await test.step('Open Settings and show the initial sampling state', async () => {
    await expectTimingAfter(sampling, () => navigate(page, 'Settings'), 12_000);
  });
  for (const scenario of refreshed) {
    await test.step(`Refresh diagnostics: ${scenario.text}`, async () => {
      await expect(refresh).toBeEnabled();
      timing = scenario.timing;
      // Require an immediate read from the control, not the panel's 10-second poll.
      await expectTimingAfter(scenario, () => activate(refresh), 5_000);
    });
    if (scenario.timing?.lastGap?.clock === 'wall') {
      await test.step('An unavailable refresh cannot present the previous gap as current', async () => {
        await expect(refresh).toBeEnabled();
        failRefresh = true;
        const [response] = await Promise.all([page.waitForResponse(r => isDiagnosticsGet(r.request())), activate(refresh)]);
        expect(response.status()).toBe(503);
        await expect(diagnostics.getByRole('alert').filter({ hasText: 'Diagnostics refresh failed.' })).toBeVisible();
        await expect(diagnostics.getByText('Service timing could not be refreshed.', { exact: true })).toBeVisible({ timeout: 2_000 });
        await expect(diagnostics.getByText(scenario.text, { exact: true })).toHaveCount(0);
        await expect(stamp).toHaveCount(0);
        failRefresh = false;
      });
    }
  }

  const real = await readJson<Report>(page, '/diagnostics');
  expect(real.jobs, 'No support bundle, slicing, or other local job was queued').toEqual({});
  expect(real.printers, 'No printers were configured').toEqual([]);
  expect(real.providers.filter(p => p.state !== 'disabled' && p.state !== 'assisted_only'), 'No provider was enabled').toEqual([]);
  expect(await readJson(page, '/profiles'), 'No native slicer profiles are available').toEqual([]);
  expect(blocked, 'No mutation requests except owner sign-in').toEqual([]);
});
