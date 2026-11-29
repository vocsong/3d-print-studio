import type { Locator, Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, expect, isRequest, owner, test, type Studio } from './support/studio';

const libraryPath = '/projects/library';
const oldTitle = 'Straße fixture';
const noiseTitle = (n: number) => `Noise fixture ${String(n).padStart(4, '0')}`;
const noisePage = (newest: number) => Array.from({ length: 48 }, (_, i) => noiseTitle(newest - i));
const unfiltered = { q: '', collection: '', tag: '' };
const retained = { q: 'STRASSE FIXTURE', collection: 'Kept fixtures', tag: 'retained' };
const isLibraryRead = isRequest(libraryPath, 'GET');

type Batch = components['schemas']['ProjectLibraryPage'];
type Filters = typeof unfiltered;
type Cursor = Batch['nextCursor'];
type LibraryQuery = Filters & { cursor: Cursor };
type Action = () => void | Promise<unknown>;

function query(url: URL): LibraryQuery {
  const params = url.searchParams;
  return { q: params.get('q') ?? '', collection: params.get('collection') ?? '', tag: params.get('tag') ?? '', cursor: params.get('cursor') };
}

function sameFilters(a: Filters, b: Filters) {
  return a.q === b.q && a.collection === b.collection && a.tag === b.tag;
}

function isPage(url: URL, origin: string, filters: Filters, cursor: Cursor) {
  const actual = query(url);
  return url.origin === origin && url.pathname === API + libraryPath && sameFilters(actual, filters) && actual.cursor === cursor;
}

function libraryUi(page: Page, isMobile: boolean) {
  const main = page.getByRole('main');
  const button = (name: string) => main.getByRole('button', { name, exact: true });
  return {
    heading: main.getByRole('heading', { name: 'Model library', exact: true }),
    titles: main.getByRole('article').getByRole('heading', { level: 2 }),
    search: main.getByRole('searchbox', { name: 'Search library', exact: true }),
    collection: main.getByRole('textbox', { name: 'Collection', exact: true }),
    tag: main.getByRole('textbox', { name: 'Tag', exact: true }),
    emptyBatch: main.getByText('No matches in this batch', { exact: true }),
    noProjects: main.getByText('No projects found', { exact: true }),
    showOlder: button('Show older projects'), searchOlder: button('Search older projects'), back: button('Back to newest'),
    press: (control: Locator) => isMobile ? control.tap() : control.click(),
  };
}

async function openLibrary(page: Page, studio: Studio, isMobile: boolean) {
  const { origin } = studio;
  const blocked: string[] = [];
  const queries: LibraryQuery[] = [];
  const allowed = new Set(['/auth/session', '/events', libraryPath].map(path => API + path));
  // Leave the shared fixture's loopback guard in place. No browser write, provider, or other API read is forwarded.
  await page.context().route(url => url.origin === origin && url.pathname.startsWith(`${API}/`), route => {
    const { pathname } = new URL(route.request().url());
    const method = route.request().method();
    if (method === 'GET' && allowed.has(pathname)) return route.fallback();
    blocked.push(`${method} ${pathname}`);
    return route.abort('blockedbyclient');
  });
  page.on('request', request => {
    const url = new URL(request.url());
    if (url.origin === origin && isLibraryRead(request)) queries.push(query(url));
  });

  // Only setup writes: the synthetic loopback owner, then offline SQLite fixtures before the page opens.
  const setup = await page.request.post(`${origin}${API}/auth/setup`, {
    data: owner, headers: { Origin: origin }, maxRedirects: 0,
  });
  expect(setup.status()).toBe(201);
  const { matchId } = await studio.seedLibraryPages();
  const ui = libraryUi(page, isMobile);
  const read = async (filters: Filters, cursor: Cursor, action: Action) => {
    const [response] = await Promise.all([
      page.waitForResponse(r => isLibraryRead(r.request()) && isPage(new URL(r.url()), origin, filters, cursor), { timeout: 12_000 }),
      action(),
    ]);
    expect(response.status()).toBe(200);
    return await response.json() as Batch;
  };
  const newest = await read(unfiltered, null, () => page.goto('/'));
  await expect(ui.heading).toBeVisible();
  return { ui, read, newest, matchId, blocked, cursors: (filters: Filters) => queries.filter(r => sameFilters(r, filters)).map(r => r.cursor) };
}

type Library = Awaited<ReturnType<typeof openLibrary>>;

function nextCursor(batch: Batch) {
  expect(batch.nextCursor, 'Opaque continuation').toEqual(expect.stringMatching(/\S/));
  return batch.nextCursor!;
}

async function expectEmptyBatch(ui: Library['ui'], batch: Batch, older: boolean) {
  expect(batch.items).toEqual([]);
  const next = nextCursor(batch);
  await expect(ui.emptyBatch).toBeVisible();
  await expect(ui.noProjects).toHaveCount(0);
  await expect(ui.titles).toHaveCount(0);
  await expect(ui.showOlder).toHaveCount(0);
  await expect(ui.searchOlder).toBeVisible();
  if (older) await expect(ui.back).toBeVisible();
  else await expect(ui.back).toHaveCount(0);
  return next;
}

async function throughEmptyBatches({ ui, read, cursors }: Library, filters: Filters) {
  const first = await read(filters, null, () => ui.search.fill(filters.q));
  const cursor = await expectEmptyBatch(ui, first, false);
  expect(cursors(filters), 'No automatic read after the first empty batch').toEqual([null]);
  const second = await read(filters, cursor, () => ui.press(ui.searchOlder));
  const next = await expectEmptyBatch(ui, second, true);
  expect(next).not.toBe(cursor);
  expect(cursors(filters), 'No automatic read after the second empty batch').toEqual([null, cursor]);
  return { cursor, next };
}

const retainedSummary = (id: string) => ({
  id, title: oldTitle, collection: retained.collection, tags: [retained.tag], currentRevision: 1, metaVersion: 1,
});
const titles = (batch: Batch) => batch.items.map(project => project.title);

test('E01: Library shows only the current page and reaches the older workspace match in three explicit reads', async ({ page, studio, isMobile }) => {
  const library = await openLibrary(page, studio, isMobile);
  const { ui, read, newest, matchId, blocked, cursors } = library;
  // The 1,000 noise rows tie on updatedAt. Assert the ID order across the page boundary, not merely the count.
  expect(titles(newest)).toEqual(noisePage(1000));
  await expect(ui.titles).toHaveText(noisePage(1000));
  await expect(ui.back).toHaveCount(0);
  await expect(ui.searchOlder).toHaveCount(0);
  expect(cursors(unfiltered)).toEqual([null]);
  const more = nextCursor(newest);
  const older = await read(unfiltered, more, () => ui.press(ui.showOlder));
  expect(titles(older)).toEqual(noisePage(952));
  await expect(ui.titles).toHaveText(noisePage(952));
  await ui.press(ui.back);
  await expect(ui.titles).toHaveText(noisePage(1000));
  await expect(ui.back).toHaveCount(0);
  expect(cursors(unfiltered).filter(cursor => cursor !== null), 'Only the clicked unfiltered continuation is read').toEqual([more]);

  // Each of two noise rows shares a single facet with the target, never both.
  const collectionOnly = { ...unfiltered, collection: retained.collection };
  expect(titles(await read(collectionOnly, null, () => ui.collection.fill(retained.collection)))).toEqual([noiseTitle(1000)]);
  const facets = { ...collectionOnly, tag: retained.tag };
  await expectEmptyBatch(ui, await read(facets, null, () => ui.tag.fill(retained.tag)), false);

  const { cursor, next } = await throughEmptyBatches(library, retained);
  const match = await read(retained, next, () => ui.press(ui.searchOlder));
  // The exact decoy has the same title and facets but a different workspace and ID.
  expect(match).toMatchObject({ items: [retainedSummary(matchId)], nextCursor: null });
  await expect(ui.titles).toHaveText([oldTitle]);
  await expect(ui.emptyBatch).toHaveCount(0);
  await expect(ui.searchOlder).toHaveCount(0);
  await expect(ui.back).toBeVisible();
  await expect(ui.search).toHaveValue(retained.q);
  await expect(ui.collection).toHaveValue(retained.collection);
  await expect(ui.tag).toHaveValue(retained.tag);
  expect(cursors(retained)).toEqual([null, cursor, next]);
  expect(blocked, 'Reviewing Library attempts no write or source-provider request').toEqual([]);
});

async function watchLateMatch(page: Page, cursor: string) {
  return page.evaluateHandle(({ path, cursor, title }) => {
    const main = document.querySelector('main')!;
    let sawMatch = false;
    const observer = new MutationObserver(() => { sawMatch ||= main.textContent?.includes(title) ?? false; });
    observer.observe(main, { childList: true, characterData: true, subtree: true });
    const original = window.fetch;
    let delivered!: (bodyRead: boolean) => void;
    const painted = new Promise<boolean>(resolve => { delivered = resolve; });
    window.fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : input, location.href);
      const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
      if (method !== 'GET' || url.origin !== location.origin || url.pathname !== path || url.searchParams.get('cursor') !== cursor) {
        return original(input, init);
      }
      window.fetch = original;
      // Let just this real GET reach the browser even when the old query is cancelled. Check the
      // rendered result after the body arrives and browser rendering has had a chance to run.
      const response = await original(input, { ...init, signal: new AbortController().signal });
      void response.clone().arrayBuffer().then(
        () => requestAnimationFrame(() => requestAnimationFrame(() => delivered(true))), () => delivered(false),
      );
      return response;
    };
    return { painted, sawMatch: () => sawMatch, stop: () => { observer.disconnect(); window.fetch = original; } };
  }, { path: API + libraryPath, cursor, title: oldTitle });
}

test('E01: releasing a real older reply after a filter change never restores its match', async ({ page, studio, isMobile }) => {
  const library = await openLibrary(page, studio, isMobile);
  const { ui, read, matchId, blocked, cursors } = library;
  const previous = { ...unfiltered, q: retained.q };
  const { cursor, next } = await throughEmptyBatches(library, previous);
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  let held: Batch | undefined;
  await page.route(url => isPage(url, studio.origin, previous, next), async route => {
    if (!isLibraryRead(route.request())) return route.fallback();
    const response = await route.fetch({ maxRedirects: 0, maxRetries: 0, timeout: 12_000 });
    try {
      expect(response.status()).toBe(200);
      held = await response.json() as Batch;
      await hold;
      await route.fulfill({ response });
    } finally { await response.dispose(); }
  }, { times: 1 });

  const watch = await watchLateMatch(page, next);
  try {
    await ui.press(ui.searchOlder);
    await expect.poll(() => held, { message: 'The real older match is held before browser delivery' })
      .toMatchObject({ items: [retainedSummary(matchId)], nextCursor: null });

    // This term matches ranks 392–401, straddling the 400-row scan boundary.
    const current = { ...unfiltered, q: 'Noise fixture 060' };
    const currentTitles = Array.from({ length: 9 }, (_, i) => noiseTitle(609 - i));
    const first = await read(current, null, () => ui.search.fill(current.q));
    expect(titles(first)).toEqual(currentTitles);
    const currentCursor = nextCursor(first);
    await expect(ui.titles).toHaveText(currentTitles);
    await expect(ui.back).toHaveCount(0);
    expect(cursors(current)).toEqual([null]);

    const late = await read(previous, next, release);
    expect(late).toEqual(held);
    expect(await watch.evaluate(state => state.painted), 'The browser received the late response body').toBe(true);
    await expect(ui.search).toHaveValue(current.q);
    await expect(ui.titles).toHaveText(currentTitles);
    await expect(ui.back).toHaveCount(0);
    expect(cursors(current)).toEqual([null]);

    const currentPage = await read(current, currentCursor, () => ui.press(ui.searchOlder));
    expect(titles(currentPage)).toEqual([noiseTitle(600)]);
    await expect(ui.titles).toHaveText([noiseTitle(600)]);
    expect(await watch.evaluate(state => state.sawMatch()), 'The late title never appeared in the current Library').toBe(false);
    expect(cursors(previous)).toEqual([null, cursor, next]);
    expect(cursors(current)).toEqual([null, currentCursor]);
    expect(blocked, 'Reviewing Library attempts no write or source-provider request').toEqual([]);
  } finally {
    release();
    await watch.evaluate(state => state.stop());
    await watch.dispose();
  }
});
