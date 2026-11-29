import type { Page } from '@playwright/test';
import type { components } from '../../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API } from './studio';

type Job = components['schemas']['Job'];
export const historyJobsPath = '/jobs?view=history';

export async function routeHistoryJobs(page: Page, origin: string, snapshot: () => readonly Job[]) {
  await page.route(url => url.href === origin + API + historyJobsPath, route => route.request().method() === 'GET'
    ? route.fulfill({ json: snapshot() }) : route.fallback());
}

export function compactSlice(job: Job): Job {
  const { previewAssetId, assetId, filename } = job.result ?? {};
  return { ...job, result: { previewAssetId, assetId, filename } };
}

export async function routeJobDetails(page: Page, origin: string, jobs: readonly Job[]) {
  for (const job of jobs) {
    await page.route(`${origin}${API}/jobs/${job.id}`, route => route.request().method() === 'GET'
      ? route.fulfill({ json: job }) : route.fallback());
  }
}
