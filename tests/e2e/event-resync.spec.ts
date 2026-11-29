import type { Page, Request } from '@playwright/test';
import { once } from 'node:events';
import { createServer } from 'node:http';
import type { ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { setTimeout as delay } from 'node:timers/promises';
import { cube } from './support/cube';
import { API, bootstrap, expect, isRequest, test } from './support/studio';

const events = `${API}/events`;
const retryMs = 250;

async function eventFeed(page: Page, studioOrigin: string) {
  const origin = new URL(studioOrigin);
  if (origin.protocol !== 'http:' || origin.hostname !== '127.0.0.1' || !origin.port || origin.origin !== studioOrigin) {
    throw new Error('The event fixture requires the private loopback Studio origin.');
  }
  const requests: string[] = [];
  const streams: { response: ServerResponse; lastEventId: string | null }[] = [];
  const server = createServer((request, response) => {
    if (request.method !== 'GET' || request.url !== events) {
      response.writeHead(404).end();
      return;
    }
    streams.push({ response, lastEventId: String(request.headers['last-event-id'] ?? '') || null });
    response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' });
    response.write(`retry: ${retryMs}\n: ready\n\n`);
  });
  await once(server.listen(0, '127.0.0.1'), 'listening');
  const fixtureUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}${events}`;
  let stopping = false;
  async function stop() {
    stopping = true;
    const closed = once(server, 'close');
    server.close();
    server.closeAllConnections();
    await closed;
  }
  try {
    // route.fulfill buffers and ends the body. Rewrite just this native EventSource GET to a
    // private byte feed so the original stream stays open until the browser closes it.
    await page.route(url => url.origin === studioOrigin && url.pathname === events, route => {
      const request = route.request();
      if (request.method() !== 'GET' || request.resourceType() !== 'eventsource') return route.fallback();
      if (stopping) return route.abort();
      requests.push(request.url());
      return route.continue({ url: fixtureUrl });
    });
  } catch (error) {
    await stop();
    throw error;
  }
  return { requests, streams, stop };
}

test('SSE §19.4: a retention resync refreshes project and job snapshots and opens one fresh stream', async ({ page, studio }) => {
  const feed = await eventFeed(page, studio.origin);
  try {
    await bootstrap(page, studio);
    const streamUrl = studio.origin + events;
    await expect.poll(() => feed.streams.length).toBe(1);
    expect(feed.requests).toEqual([streamUrl]);
    const first = feed.streams[0].response;
    const title = 'Retained cube';
    const updatedTitle = 'Renamed after retention';
    const card = (name: string) => page.getByRole('heading', { name, exact: true });
    await expect(page.getByText('No projects found', { exact: true })).toBeVisible();

    // Keep the finished import form mounted: its real job detail and the Library's project
    // list both stay active, but neither polls once the import is complete.
    await page.getByRole('button', { name: 'Import model', exact: true }).click();
    const form = page.locator('form.upload');
    await form.getByLabel('Choose a model file').setInputFiles(cube);
    await form.getByRole('textbox', { name: 'Project name' }).fill(title);
    const queued = page.waitForResponse(response => isRequest('/imports', 'POST')(response.request()));
    await form.getByRole('button', { name: 'Import model', exact: true }).click();
    const accepted = await queued;
    expect(accepted.status()).toBe(202);
    const { id: jobId } = await accepted.json() as { id: string };
    const completed = form.getByRole('button', { name: 'Open imported project', exact: true });
    await expect(completed).toBeVisible({ timeout: 35_000 });

    const jobPath = `/jobs/${jobId}` as const;
    const job = await page.request.get(studio.origin + API + jobPath, { maxRedirects: 0 });
    await expect(job).toBeOK();
    const { result: { projectId } } = await job.json() as { result: { projectId: string } };
    const projectUrl = `${studio.origin}${API}/projects/${projectId}`;
    await expect(card(title)).toHaveCount(0);
    // Seed a nonzero seen cursor and prove the browser processed it by observing the real card.
    first.write(`id: 101\ndata: ${JSON.stringify({ entityType: 'project', entityId: projectId, type: 'project.created' })}\n\n`);
    await expect(card(title)).toBeVisible();

    const isSnapshot = (path: `/${string}`, request: Request) =>
      new URL(request.url()).origin === studio.origin && isRequest(path, 'GET')(request);
    const beforeResync: string[] = [];
    const trackSnapshots = (request: Request) => {
      if (isSnapshot('/projects/library', request) || isSnapshot(jobPath, request)) beforeResync.push(request.url());
    };
    page.on('request', trackSnapshots);
    const updated = await page.request.patch(projectUrl, {
      headers: { Origin: studio.origin }, data: { title: updatedTitle, expectedMetaVersion: 1 }, maxRedirects: 0,
    });
    await expect(updated).toBeOK();
    expect(await updated.json()).toMatchObject({ id: projectId, title: updatedTitle, metaVersion: 2 });
    await expect(card(title)).toBeVisible();
    await expect(card(updatedTitle)).toHaveCount(0);
    expect(beforeResync, 'No snapshot refetch while the ordinary update event is held').toEqual([]);
    page.off('request', trackSnapshots);

    const [projects, refreshedJob] = await test.step('Send the named frame without ending the stream', async () => {
      expect(first.destroyed).toBe(false);
      const pending = [
        page.waitForResponse(response => isSnapshot('/projects/library', response.request())),
        page.waitForResponse(response => isSnapshot(jobPath, response.request())),
      ] as const;
      first.write('event: resync_required\ndata: {"code":"EVENT_RESYNC_REQUIRED"}\n\n');
      return Promise.all(pending);
    });
    expect(projects.status()).toBe(200);
    expect(await projects.json()).toMatchObject({ items: [expect.objectContaining({ id: projectId, title: updatedTitle })], nextCursor: null });
    expect(refreshedJob.status()).toBe(200);
    expect(await refreshedJob.json()).toMatchObject({ id: jobId, state: 'completed', result: { projectId } });
    await expect(card(updatedTitle)).toBeVisible();
    await expect(card(title)).toHaveCount(0);
    await expect(completed).toBeVisible();

    const closedStreams = () => feed.streams.map(({ response }) => response.destroyed);
    await expect.poll(closedStreams, { message: 'The browser closes the original and leaves the replacement open' }).toEqual([true, false]);
    // Observe beyond the native retry interval to catch a stray auto-resume of the old stream.
    await delay(2 * retryMs);
    expect(feed.requests, 'Only one replacement, with no query cursor').toEqual([streamUrl, streamUrl]);
    expect(feed.streams.map(({ lastEventId }) => lastEventId), 'No Last-Event-ID on the replacement').toEqual([null, null]);
    expect(closedStreams()).toEqual([true, false]);
  } finally {
    await feed.stop();
  }
});

for (const notice of ['project event', 'retention resync']) test(`SSE: a ${notice} replaces a held first read for the same Library search`, async ({ page, studio }) => {
  const feed = await eventFeed(page, studio.origin);
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  try {
    await bootstrap(page, studio);
    await expect.poll(() => feed.streams.length).toBe(1);
    const stream = feed.streams[0].response;
    await expect(page.getByText('No projects found', { exact: true })).toBeVisible();

    const oldTitle = 'Straße before edit';
    const newTitle = 'Straße after edit';
    const projectsUrl = `${studio.origin}${API}/projects`;
    const write = { headers: { Origin: studio.origin }, maxRedirects: 0 };
    const created = await page.request.post(projectsUrl, { ...write, data: { title: oldTitle } });
    expect(created.status()).toBe(201);
    const { id: projectId } = await created.json() as { id: string };

    // This search hasn't been visited, and the folded term matches both titles.
    const term = 'STRASSE';
    const params = new URLSearchParams({ q: term, collection: '', tag: '' });
    const libraryUrl = `${projectsUrl}/library?${params}`;
    const isRead = (request: Request) => request.method() === 'GET' && request.url() === libraryUrl;
    const reads: Request[] = [];
    page.on('request', request => { if (isRead(request)) reads.push(request); });
    let held: unknown;
    await page.route(libraryUrl, async route => {
      if (!isRead(route.request())) return route.fallback();
      const response = await route.fetch({ maxRedirects: 0, maxRetries: 0, timeout: 12_000 });
      try {
        expect(response.status()).toBe(200);
        held = await response.json();
        await hold;
        await route.fulfill({ response });
      } finally { await response.dispose(); }
    }, { times: 1 });

    // Keep only this first transport deliverable after query cancellation so the stale
    // body actually reaches the browser. All subsequent fetches use the original signal.
    await page.evaluate(url => {
      const fetch = window.fetch;
      window.fetch = (input, init) => {
        const target = new URL(input instanceof Request ? input.url : input, location.href);
        const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
        if (target.href !== url || method !== 'GET') return fetch(input, init);
        window.fetch = fetch;
        return fetch(input, { ...init, signal: new AbortController().signal });
      };
    }, libraryUrl);

    const main = page.getByRole('main');
    const search = main.getByRole('searchbox', { name: 'Search library', exact: true });
    const titles = main.getByRole('article').getByRole('heading', { level: 2 });
    await search.fill(term);
    await expect.poll(() => held, { message: 'The first real search reply is held before the edit' })
      .toMatchObject({ items: [{ id: projectId, title: oldTitle, metaVersion: 1 }], nextCursor: null });
    await expect(main.getByText('Reading Library…', { exact: true })).toBeVisible();
    await expect(titles).toHaveCount(0);

    const updated = await page.request.patch(`${projectsUrl}/${projectId}`, {
      ...write, data: { title: newTitle, expectedMetaVersion: 1 },
    });
    await expect(updated).toBeOK();
    expect(await updated.json()).toMatchObject({ id: projectId, title: newTitle, metaVersion: 2 });
    expect(reads, 'No replacement read before the project event').toHaveLength(1);
    const [firstRead] = reads;

    const fresh = await test.step('Receive a new exact search reply while the first is still held', async () => {
      const pending = page.waitForResponse(response => isRead(response.request()) && response.request() !== firstRead, { timeout: 12_000 });
      expect(stream.destroyed).toBe(false);
      if (notice === 'project event') {
        stream.write(`id: 101\ndata: ${JSON.stringify({ entityType: 'project', entityId: projectId, type: 'project.metadata_changed' })}\n\n`);
      } else {
        stream.write('event: resync_required\ndata: {"code":"EVENT_RESYNC_REQUIRED"}\n\n');
      }
      return pending;
    });
    expect(fresh.status()).toBe(200);
    expect(await fresh.json()).toMatchObject({ items: [{ id: projectId, title: newTitle, metaVersion: 2 }], nextCursor: null });
    await expect(titles).toHaveText([newTitle]);

    const late = page.waitForResponse(response => response.request() === firstRead, { timeout: 12_000 });
    release();
    expect(await (await late).json()).toEqual(held);
    // Allow the app to consume the late body and render, not just receive response headers.
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await expect(search).toHaveValue(term);
    await expect(titles).toHaveText([newTitle]);
    expect(reads).toHaveLength(2);
  } finally {
    release();
    await feed.stop();
  }
});
