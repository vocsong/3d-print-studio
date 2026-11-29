import type { Locator, Page } from '@playwright/test';
import { API, bootstrap, expect, isRequest, readJson, test } from './support/studio';
import { navigate } from './support/ui';

const settingsPath = '/ai/generation';
const stagePath = '/ai/generation/image';
const estimatePath = '/generations/estimate';
const jobsPath = '/generations';
type Estimate = { estimateId: string; estimate: { credits: number; model: string; kind: string }; transfer: { provider: string; data: string } };

function gate() {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  return { wait, release };
}

async function interceptApprovals(page: Page, origin: string, receipt?: Promise<void>) {
  const attempts: { body: unknown; idempotencyKey: string | undefined }[] = [];
  await page.route(url => url.origin === origin && [API + jobsPath, API + jobsPath + '/'].includes(url.pathname), async route => {
    const request = route.request();
    if (request.method() !== 'POST') return route.fallback();
    attempts.push({ body: request.postDataJSON(), idempotencyKey: request.headers()['idempotency-key'] });
    await receipt;
    // Never forward a paid approval. Simulate an unconfirmed browser receipt.
    await route.abort('connectionreset');
  });
  return attempts;
}

async function configure(page: Page, origin: string, enabled: boolean, apiKey?: string) {
  const response = await page.request.put(origin + API + settingsPath, {
    maxRedirects: 0, headers: { Origin: origin }, data: { enabled, apiKey },
  });
  await expect(response).toBeOK();
  return await response.json() as { enabled: boolean; keyConfigured: boolean; models: { text: string[] } };
}

async function openGeneration(page: Page, studio: Parameters<typeof bootstrap>[1]) {
  await bootstrap(page, studio);
  // Enables the real local estimate route; not a Meshy credential.
  const config = await configure(page, studio.origin, true, 'e2e-synthetic-generation-only');
  await navigate(page, 'Discover');
  await page.getByRole('button', { name: 'Generate', exact: true }).click();
  const approval = page.locator('[aria-label="Credit approval"]');
  return {
    models: config.models.text,
    prompt: page.getByRole('textbox', { name: 'Prompt' }),
    model: page.getByRole('combobox', { name: 'Model', exact: true }),
    mode: page.getByRole('combobox', { name: 'Mode', exact: true }),
    image: page.getByLabel(/PNG or JPEG/),
    texture: page.getByRole('checkbox', { name: 'Request a textured result' }),
    review: page.getByRole('button', { name: 'Review credit estimate', exact: true }),
    approval, consent: approval.getByRole('checkbox'),
    submit: page.getByRole('button', { name: 'Approve and submit paid task', exact: true }),
  };
}

async function getEstimate(page: Page, review: Locator) {
  const pending = page.waitForResponse(r => isRequest(estimatePath, 'POST')(r.request()));
  await review.click();
  const response = await pending;
  expect(response.status()).toBe(200);
  return { quote: await response.json() as Estimate, request: response.request().postDataJSON() };
}

async function deferLocalPost(page: Page, origin: string, path: typeof stagePath | typeof estimatePath) {
  const url = origin + API + path;
  const delivery = gate();
  let status: number | undefined;
  await page.route(url, async route => {
    const response = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
    status = response.status();
    await delivery.wait;
    await route.fulfill({ response });
  }, { times: 1 });
  return {
    status: () => status,
    release: delivery.release,
    async deliver() {
      const pending = page.waitForResponse(r => r.url() === url && isRequest(path, 'POST')(r.request()));
      delivery.release();
      return await pending;
    },
  };
}

async function png(page: Page, name: string, color: string) {
  const base64 = await page.evaluate(fill => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 32;
    const context = canvas.getContext('2d')!;
    context.fillStyle = fill;
    context.fillRect(0, 0, 32, 32);
    return canvas.toDataURL('image/png').split(',')[1];
  }, color);
  return { name, mimeType: 'image/png', buffer: Buffer.from(base64, 'base64') };
}

for (const field of ['prompt', 'model', 'mode'] as const) {
  test(`a late local text estimate cannot restore approval after a ${field} change`, async ({ page, studio }) => {
    const attempts = await interceptApprovals(page, studio.origin);
    const ui = await openGeneration(page, studio);
    const original = 'Synthetic decorative cube';
    const current = 'Synthetic decorative sphere';
    await ui.prompt.fill(original);
    const model = await ui.model.inputValue();
    const delayed = await deferLocalPost(page, studio.origin, estimatePath);
    try {
      await ui.review.click();
      await expect.poll(delayed.status).toBe(200);
      await expect(ui.review).toBeDisabled();
      if (field === 'prompt') await ui.prompt.fill(current);
      if (field === 'model') await ui.model.selectOption(ui.models.find(choice => choice !== model)!);
      if (field === 'mode') await ui.mode.selectOption('image');
      const late = await delayed.deliver();
      expect(late.status()).toBe(200);
      expect(late.request().postDataJSON()).toMatchObject({ kind: 'text', model, prompt: original });
      const old = await late.json() as Estimate;
      await expect(ui.review).toBeEnabled(); // The browser has processed the released response.
      await expect(ui.approval, `No approval for the late estimate after the ${field} change`).toHaveCount(0);

      if (field === 'mode') {
        await ui.mode.selectOption('text');
        await ui.prompt.fill(original);
      }
      const fresh = await getEstimate(page, ui.review);
      expect(fresh.request).toMatchObject({ kind: 'text', model: await ui.model.inputValue(), prompt: field === 'prompt' ? current : original });
      expect(fresh.quote.estimateId).not.toBe(old.estimateId);
      await expect(ui.approval).toBeVisible();
      await expect(ui.consent).not.toBeChecked();
      await expect(ui.submit).toBeDisabled();
      expect(attempts).toEqual([]);
    } finally {
      delayed.release();
    }
  });
}

for (const { path, change } of [
  { path: stagePath, change: 'image' }, { path: estimatePath, change: 'image' }, { path: estimatePath, change: 'texture' },
] as const) {
  test(`a late local ${path === stagePath ? 'image staging result' : 'image estimate'} cannot restore approval after the ${change} changes`, async ({ page, studio }) => {
    const attempts = await interceptApprovals(page, studio.origin);
    const ui = await openGeneration(page, studio);
    const first = await png(page, 'fixture-red.png', '#aa3322');
    const second = await png(page, 'fixture-blue.png', '#2233bb');
    await ui.mode.selectOption('image');
    await ui.image.setInputFiles(first);
    const delayed = await deferLocalPost(page, studio.origin, path);
    const imageEstimates: unknown[] = [];
    page.on('request', request => { if (isRequest(estimatePath, 'POST')(request)) imageEstimates.push(request.postDataJSON()); });
    try {
      await ui.review.click();
      const status = path === stagePath ? 201 : 200;
      await expect.poll(delayed.status).toBe(status);
      await expect(ui.review).toBeDisabled();
      if (change === 'image') await ui.image.setInputFiles(second);
      else await ui.texture.check();
      const late = await delayed.deliver();
      expect(late.status()).toBe(status);
      await expect(ui.review).toBeEnabled();
      await expect(ui.approval, `No approval after the delayed ${path} response`).toHaveCount(0);
      expect(imageEstimates, 'An obsolete stage must not start an estimate').toHaveLength(path === stagePath ? 0 : 1);

      const oldAsset = path === stagePath ? (await late.json()).assetId : late.request().postDataJSON().imageAssetId;
      const fresh = await getEstimate(page, ui.review);
      expect(fresh.request).toMatchObject({ kind: 'image', texture: change === 'texture', imageAssetId: expect.any(String) });
      if (change === 'image') expect(fresh.request.imageAssetId).not.toBe(oldAsset);
      expect(fresh.quote.transfer).toEqual({ provider: 'meshy', data: 'selected_image_bytes' });
      await expect(ui.approval).toContainText('selected image bytes');
      await expect(ui.approval).toContainText(change === 'texture' ? 'Textured result' : 'Geometry only');
      await expect(ui.submit).toBeDisabled();
      expect(attempts).toEqual([]);
    } finally {
      delayed.release();
    }
  });
}

for (const block of ['disabled', 'restore hold'] as const) {
  test(`${block} clears checked and in-flight reviews without reviving them when allowed again`, async ({ page, studio }) => {
    const attempts = await interceptApprovals(page, studio.origin);
    let held = false;
    if (block === 'restore hold') {
      await page.route(studio.origin + API + settingsPath, async route => {
        if (!held || route.request().method() !== 'GET') return route.fallback();
        const response = await route.fetch({ maxRedirects: 0, maxRetries: 0 });
        await route.fulfill({ response, json: { ...await response.json(), restoreHold: true } });
      });
    }
    const setBlocked = async (blocked: boolean) => {
      if (block === 'restore hold') held = blocked;
      else expect((await configure(page, studio.origin, !blocked)).enabled).toBe(!blocked);
    };
    const blockedNotice = page.getByText(block === 'restore hold' ? /Provider submissions stay held after restore/ : /Connect Meshy in Settings/);
    const ui = await openGeneration(page, studio);
    await ui.prompt.fill('Synthetic cube pending a settings update');
    await getEstimate(page, ui.review);
    await ui.consent.check();
    await expect(ui.submit).toBeEnabled();
    await setBlocked(true);
    await expect(blockedNotice).toBeVisible();
    await expect(ui.submit).toHaveCount(0);
    await expect(ui.approval).toHaveCount(0);
    await setBlocked(false);
    await expect(ui.review).toBeEnabled();
    await expect(ui.approval).toHaveCount(0);

    await ui.prompt.fill('Synthetic cube with a reply in flight');
    const delayed = await deferLocalPost(page, studio.origin, estimatePath);
    try {
      await ui.review.click();
      await expect.poll(delayed.status).toBe(200);
      await setBlocked(true);
      await expect(blockedNotice).toBeVisible();
      await setBlocked(false);
      await expect(ui.review).toBeVisible();
      expect((await delayed.deliver()).status()).toBe(200);
      await expect(ui.review).toBeEnabled();
      await expect(ui.approval).toHaveCount(0);
      expect(attempts).toEqual([]);
    } finally {
      delayed.release();
    }
  });
}

test('approval checks current local settings before sending the paid POST', async ({ page, studio }) => {
  const attempts = await interceptApprovals(page, studio.origin);
  const ui = await openGeneration(page, studio);
  await ui.prompt.fill('Synthetic cube for the approval-time settings check');
  await getEstimate(page, ui.review);
  await ui.consent.check();
  const settings = gate();
  let rechecked = false;
  await page.route(studio.origin + API + settingsPath, async route => {
    if (route.request().method() !== 'GET') return route.fallback();
    rechecked = true;
    await settings.wait;
    await route.continue();
  });
  try {
    await ui.submit.click();
    await expect.poll(() => rechecked).toBe(true);
    expect(attempts, 'No POST while the settings check is pending').toEqual([]);
    await configure(page, studio.origin, false);
    settings.release();
    await expect(page.getByText(/Connect Meshy in Settings/)).toBeVisible();
    await expect(ui.submit).toHaveCount(0);
    expect(attempts).toEqual([]);
  } finally {
    settings.release();
  }
});

test('one exact approval is consumed even when its receipt is unconfirmed', async ({ page, studio }) => {
  const receipt = gate();
  const attempts = await interceptApprovals(page, studio.origin, receipt.wait);
  const ui = await openGeneration(page, studio);
  await ui.prompt.fill('Synthetic original input');
  await getEstimate(page, ui.review);
  await ui.consent.check();
  await ui.prompt.fill('Synthetic reviewed input');
  await expect(ui.approval).toHaveCount(0);
  const { quote, request } = await getEstimate(page, ui.review);
  expect(request.prompt).toBe('Synthetic reviewed input');
  await expect(ui.approval).toContainText('Meshy (api.meshy.ai)');
  await expect(ui.approval).toContainText('text prompt');
  await expect(page.getByText('Closing this page does not cancel a generation job. Studio does not offer a cancel action here.', { exact: true })).toBeVisible();
  await expect(ui.approval).toContainText(quote.estimate.model);
  await expect(ui.approval.getByText(String(quote.estimate.credits), { exact: true })).toBeVisible();
  await expect(ui.consent).not.toBeChecked();
  await expect(ui.submit).toBeDisabled();
  await ui.consent.check();

  let showLedger = false;
  const job = { estimate: quote.estimate, progress: null, updatedAt: new Date().toISOString(), artifacts: [] };
  await page.route(studio.origin + API + jobsPath, async route => {
    if (!showLedger || route.request().method() !== 'GET') return route.fallback();
    // Presentation fixture only: the real loopback backend never receives the approval.
    await route.fulfill({ json: { generations: [
      { ...job, id: 'job-unknown', state: 'submission_unknown', reservedCredits: quote.estimate.credits, actualCredits: null, errorCode: 'GENERATION_SUBMISSION_UNKNOWN' },
      { ...job, id: 'job-retained', state: 'retained', reservedCredits: 0, actualCredits: 7, errorCode: null },
    ] } });
  });
  try {
    await ui.submit.evaluate((button: HTMLButtonElement) => { button.click(); button.click(); });
    await expect.poll(() => attempts.length).toBe(1);
    expect(attempts).toEqual([{
      body: { estimateId: quote.estimateId, approved: true, approvedCredits: quote.estimate.credits },
      idempotencyKey: expect.stringMatching(/^[a-f0-9-]{36}$/),
    }]);
    await expect(ui.approval).toHaveCount(0);
    showLedger = true;
    receipt.release();
    await expect(page.getByRole('alert')).toContainText('won’t retry this approval');
    const unknown = page.getByRole('article').filter({ has: page.getByRole('status').getByText('Submission unconfirmed', { exact: true }) });
    await expect(unknown).toContainText(`Estimated: ${quote.estimate.credits} credits`);
    await expect(unknown).toContainText(`Reserved locally: ${quote.estimate.credits} credits`);
    await expect(unknown).toContainText('Reported actual: unknown');
    const retained = page.getByRole('article').filter({ has: page.getByRole('status').getByText('Files retained', { exact: true }) });
    await expect(retained).toContainText('Reserved locally: 0 credits');
    await expect(retained).toContainText('Reported actual: 7 credits');
    await expect(ui.review).toBeEnabled();
    await expect(ui.submit).toHaveCount(0);
    const fresh = await getEstimate(page, ui.review);
    expect(fresh.quote.estimateId).not.toBe(quote.estimateId);
    await expect(ui.consent).not.toBeChecked();
    await expect(ui.submit).toBeDisabled();
    expect(await readJson(page, jobsPath)).toEqual({ generations: [] });
    expect(attempts).toHaveLength(1);
  } finally {
    receipt.release();
  }
});
