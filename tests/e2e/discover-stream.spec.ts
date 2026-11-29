import { API, bootstrap, expect, test } from './support/studio';
import { navigate } from './support/ui';

type State = 'pending' | 'searched' | 'unavailable';
const result = (sourceId: string, title: string) => ({ provider: 'makerworld', sourceId, title,
  canonicalUrl: `https://makerworld.com/en/models/${sourceId}`, discoveredVia: 'local' });
const frame = (type: 'snapshot' | 'final', state: State, results: ReturnType<typeof result>[]) => ({
  type, partial: state !== 'searched', results, coverage: { local: { resultCount: 1 },
    sources: { makerworld: { native: { status: 'not_supported' }, index: { status: state } } } },
});
type SearchFrame = ReturnType<typeof frame>;
type StreamFixture = { state: (query: string) => string; send: (query: string, snapshot: SearchFrame) => void; close: (query: string) => void };
declare global { interface Window { studioSearchFixture: StreamFixture } }

// Browser consumption test only. The integration suite exercises real NDJSON and auth with offline adapter fixtures.
test('T21: renders search chunks before completion and preserves partial results after interruption', async ({ page, studio }) => {
  await page.addInitScript(({ path }) => {
    const baseFetch = window.fetch.bind(window);
    const streams = new Map<string, ReadableStreamDefaultController<Uint8Array>>();
    const cancelled = new Set<string>();
    const text = new TextEncoder();
    window.studioSearchFixture = {
      state: query => cancelled.has(query) ? 'aborted' : streams.has(query) ? 'open' : 'waiting',
      send(query, snapshot) {
        const controller = streams.get(query);
        if (!controller) throw new Error('Expected an open fixture search stream.');
        const chunk = text.encode(JSON.stringify(snapshot) + '\n');
        controller.enqueue(chunk.slice(0, 13)); // Deliberately split a JSON token.
        controller.enqueue(chunk.slice(13));
      },
      close(query) { const controller = streams.get(query); streams.delete(query); controller?.close(); },
    };
    window.fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : String(input), location.href);
      if (url.origin !== location.origin || url.pathname !== path || init?.method !== 'POST') return baseFetch(input, init);
      const { query } = JSON.parse(String(init.body)) as { query: string };
      const body = new ReadableStream<Uint8Array>({ start: controller => { streams.set(query, controller); }, cancel: () => { streams.delete(query); } });
      init.signal?.addEventListener('abort', () => {
        cancelled.add(query);
        streams.get(query)?.error(new DOMException('Fixture aborted', 'AbortError'));
        streams.delete(query);
      }, { once: true });
      return new Response(body, { headers: { 'Content-Type': 'application/x-ndjson' } });
    };
  }, { path: `${API}/discovery/search/stream` });
  await bootstrap(page, studio);
  await navigate(page, 'Discover');
  const main = page.getByRole('main');
  const state = (query: string) => page.evaluate(query => window.studioSearchFixture.state(query), query);
  const send = (query: string, snapshot: SearchFrame) => page.evaluate(({ query, snapshot }) => window.studioSearchFixture.send(query, snapshot), { query, snapshot });
  async function search(query: string) {
    await main.getByRole('searchbox', { name: 'Find models' }).fill(query);
    await main.getByRole('button', { name: 'Search', exact: true }).click();
    await expect.poll(() => state(query)).toBe('open');
  }

  await search('Interrupted fixture');
  const first = result('9999998741', 'Bookmarked fixture');
  await send('Interrupted fixture', frame('snapshot', 'pending', [first]));
  await expect(main.getByRole('heading', { name: first.title, exact: true })).toBeVisible();
  await expect(main.getByText('Showing results so far. Search in progress.', { exact: false })).toBeVisible();
  await page.evaluate(() => window.studioSearchFixture.close('Interrupted fixture'));
  await expect(main.getByText('Search interrupted. Showing results received so far.', { exact: false })).toBeVisible();
  await expect(main.getByRole('heading', { name: first.title, exact: true })).toBeVisible();

  await search('Superseded fixture');
  const old = result('9999998742', 'Previous query fixture');
  await send('Superseded fixture', frame('snapshot', 'pending', [old]));
  await expect(main.getByRole('heading', { name: old.title, exact: true })).toBeVisible();
  await search('Replacement fixture');
  await expect.poll(() => state('Superseded fixture')).toBe('aborted');
  const newest = result('9999998743', 'Replacement result fixture');
  await send('Replacement fixture', frame('final', 'unavailable', [newest]));
  await expect(main.getByRole('heading', { name: newest.title, exact: true })).toBeVisible();
  await expect(main.getByRole('heading', { name: old.title, exact: true })).toHaveCount(0);
  await expect(main.getByText('Partial coverage.', { exact: false })).toBeVisible();
  await main.getByText('Show per-source search coverage', { exact: true }).click();
  await expect(main.getByText('Native: not supported · Web index: unavailable')).toBeVisible();
});
