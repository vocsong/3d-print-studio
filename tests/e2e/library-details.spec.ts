import type { Locator, Page } from '@playwright/test';
import type { components } from '../../apps/web/src/generated.js' with { 'resolution-mode': 'import' };
import { API, expect, isRequest, owner, readJson, test, type Studio } from './support/studio';

const libraryPath = '/projects/library';
const projectPath = (id: string) => `/projects/${id}` as const;
const readTimeout = 12_000;
type Fields = components['schemas']['ProjectFields'];
type Project = components['schemas']['Project'];
type Batch = components['schemas']['ProjectLibraryPage'];
type Action = () => void | Promise<unknown>;

async function createProjects(page: Page, studio: Studio, ...fixtures: Fields[]) {
  const headers = { Origin: studio.origin };
  const setup = await page.request.post(`${studio.origin}${API}/auth/setup`, { data: owner, headers, maxRedirects: 0 });
  expect(setup.status()).toBe(201);
  const projects: Project[] = [];
  for (const data of fixtures) {
    const created = await page.request.post(`${studio.origin}${API}/projects`, { data, headers, maxRedirects: 0 });
    expect(created.status()).toBe(201);
    const project = await created.json() as Project;
    expect(project).toMatchObject({ ...data, currentRevision: 1, metaVersion: 1 });
    projects.push(project);
  }
  return projects;
}

async function openLibrary(page: Page, studio: Studio, isMobile: boolean, detailIds: string[] = [], saveId?: string) {
  const { origin } = studio;
  const details = detailIds.map(id => API + projectPath(id));
  const allowed = new Set([`${API}/auth/session`, API + libraryPath, ...details, ...details.map(path => `${path}/originals`)]);
  const writes: string[] = [], blocked: string[] = [], detailReads: string[] = [];
  let saveAllowed = false;
  await page.context().route(url => url.origin === origin && url.pathname.startsWith(`${API}/`), route => {
    const { pathname } = new URL(route.request().url());
    const method = route.request().method();
    // Load snapshots on demand, independent of SSE. In particular the external PATCH must
    // not trigger a Library rerender that could clear the dirty editor before it is reopened.
    if (method === 'GET' && pathname === `${API}/events`) return route.fulfill({ status: 204 });
    if (method === 'GET' && allowed.has(pathname)) return route.fallback();
    const request = `${method} ${pathname}`;
    if (!['GET', 'HEAD', 'OPTIONS'].includes(method)) writes.push(request);
    if (saveAllowed && saveId && method === 'PATCH' && pathname === API + projectPath(saveId) && writes.length === 1) {
      return route.fallback();
    }
    blocked.push(request);
    return route.abort('blockedbyclient');
  });
  page.on('request', request => {
    const url = new URL(request.url());
    if (url.origin === origin && request.method() === 'GET' && details.includes(url.pathname)) detailReads.push(url.pathname);
  });

  const main = page.getByRole('main');
  const card = (title: string) => main.getByRole('article').filter({ has: page.getByRole('heading', { name: title, exact: true }) });
  const save = page.getByRole('button', { name: 'Save details', exact: true });
  const editor = main.locator('form').filter({ has: save });
  const field = (name: string) => editor.getByRole('textbox', { name, exact: true });
  const press = (control: Locator) => isMobile ? control.tap() : control.click();
  await page.goto('/');
  await expect(main.getByRole('heading', { name: 'Model library', exact: true })).toBeVisible();
  return {
    main, card, editor, field, press, writes, blocked, detailReads,
    choose: (title: string) => card(title).getByRole('button', { name: 'Details', exact: true }),
    save: () => { saveAllowed = true; return press(save); },
  };
}

type Library = Awaited<ReturnType<typeof openLibrary>>;

async function expectEditor(ui: Library, project: Fields) {
  await expect(ui.editor).toHaveCount(1);
  await expect(ui.field('Project name')).toHaveValue(project.title);
  await expect(ui.field('Collection')).toHaveValue(project.collection ?? '');
  await expect(ui.field('Tags (comma-separated)')).toHaveValue(project.tags?.join(', ') ?? '');
}

async function detailsRead(page: Page, origin: string, id: string, action: Action) {
  const matches = isRequest(projectPath(id), 'GET');
  const [response] = await Promise.all([
    page.waitForResponse(r => new URL(r.url()).origin === origin && matches(r.request()), { timeout: readTimeout }),
    action(),
  ]);
  expect(response.status()).toBe(200);
  const project = await response.json() as Project;
  expect(project.id).toBe(id);
  return project;
}

async function observeLateBody(page: Page, pathname: string) {
  return page.evaluateHandle(path => {
    const originalFetch = window.fetch;
    let delivered: boolean | null = null;
    window.fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : input, location.href);
      const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
      if (url.origin !== location.origin || url.pathname !== path || method !== 'GET') return originalFetch(input, init);
      window.fetch = originalFetch;
      // Keep only A's transport alive even if the app aborts it. Deliver the real bytes
      // and let the browser render; a passing assertion must not depend on a dropped reply.
      const response = await originalFetch(input, { ...init, signal: new AbortController().signal });
      void response.clone().arrayBuffer().then(
        () => requestAnimationFrame(() => requestAnimationFrame(() => { delivered = true; })),
        () => { delivered = false; },
      );
      return response;
    };
    return { delivered: () => delivered, restore: () => { window.fetch = originalFetch; } };
  }, pathname);
}

test('E01: a late real Details reply cannot replace the newer project choice', async ({ page, studio, isMobile }) => {
  const [a, b] = await createProjects(page, studio,
    { title: 'First details fixture', collection: 'First collection', tags: ['first'] },
    { title: 'Second details fixture', collection: 'Second collection', tags: ['second'] });
  const ui = await openLibrary(page, studio, isMobile, [a.id, b.id]);
  const aPath = API + projectPath(a.id);
  let held: Project | undefined;
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  await page.route(url => url.origin === studio.origin && url.pathname === aPath, async route => {
    if (route.request().method() !== 'GET') return route.fallback();
    const response = await route.fetch({ maxRedirects: 0, maxRetries: 0, timeout: readTimeout });
    try {
      expect(response.status()).toBe(200);
      held = await response.json() as Project;
      await hold;
      await route.fulfill({ response });
    } finally { await response.dispose(); }
  }, { times: 1 });

  const watch = await observeLateBody(page, aPath);
  try {
    await ui.press(ui.choose(a.title));
    await expect.poll(() => held, { message: 'A real response is held before choosing B' })
      .toMatchObject({ id: a.id, title: a.title, metaVersion: a.metaVersion });
    const reading = ui.main.getByText('Reading project details…', { exact: true });
    await expect.soft(reading).toBeVisible();
    await expect(ui.choose(b.title), 'Another Details choice stays available while A is reading').toBeEnabled();
    expect(await detailsRead(page, studio.origin, b.id, () => ui.press(ui.choose(b.title)))).toEqual(b);
    await expectEditor(ui, b);
    await expect(reading).toHaveCount(0);

    expect(await detailsRead(page, studio.origin, a.id, release)).toEqual(held);
    await expect.poll(() => watch.evaluate(state => state.delivered()), { message: 'A reached the browser and had a chance to render' }).toBe(true);
    await expectEditor(ui, b);
    expect(ui.detailReads).toEqual([aPath, API + projectPath(b.id)]);
    expect(ui.writes, 'Choosing and reading Details never writes').toEqual([]);
    expect(ui.blocked).toEqual([]);
  } finally {
    release();
    await watch.evaluate(state => state.restore());
    await watch.dispose();
  }
});

test('E01: reopening dirty Details reads fresh fields and saves only with their version', async ({ page, studio, isMobile, playwright }) => {
  const [initial] = await createProjects(page, studio, { title: 'Before external edit', collection: 'Old collection', tags: ['old-tag'] });
  const path = projectPath(initial.id);
  const ui = await openLibrary(page, studio, isMobile, [initial.id], initial.id);
  const choose = ui.choose(initial.title);
  expect(await detailsRead(page, studio.origin, initial.id, () => ui.press(choose))).toEqual(initial);
  await expectEditor(ui, initial);
  const dirty = 'Unsaved browser title';
  await ui.field('Project name').fill(dirty);

  const freshFields = { title: 'Saved by the other client', collection: 'Fresh collection', tags: ['fresh-tag'] };
  const fresh = { ...freshFields, id: initial.id, currentRevision: initial.currentRevision, metaVersion: initial.metaVersion + 1 };
  const other = await playwright.request.newContext({ baseURL: studio.origin, extraHTTPHeaders: { Origin: studio.origin } });
  try {
    const login = await other.post(`${API}/auth/login`, { data: owner, maxRedirects: 0 });
    expect(login.status()).toBe(200);
    const changed = await other.patch(API + path, { data: { ...freshFields, expectedMetaVersion: initial.metaVersion }, maxRedirects: 0 });
    expect(changed.status()).toBe(200);
    expect(await changed.json()).toMatchObject(fresh);
  } finally { await other.dispose(); }

  // Do not Close the form first: remounting via Close would hide the stale-field bug.
  await expect(ui.field('Project name')).toHaveValue(dirty);
  expect(await detailsRead(page, studio.origin, initial.id, () => ui.press(choose))).toMatchObject(fresh);
  await expectEditor(ui, freshFields);
  expect(ui.detailReads).toEqual([API + path, API + path]);
  expect(ui.writes, 'Typing and reopening do not autosave').toEqual([]);

  // Change only the tags. The untouched title and collection must come from the new GET,
  // and the PATCH must bind those fields to the same metadata version.
  const savedFields = { ...freshFields, tags: ['locally-reviewed'] };
  await ui.field('Tags (comma-separated)').fill(savedFields.tags[0]);
  const [saved] = await Promise.all([
    page.waitForResponse(r => new URL(r.url()).origin === studio.origin && isRequest(path, 'PATCH')(r.request()), { timeout: readTimeout }),
    ui.save(),
  ]);
  expect(saved.request().postDataJSON()).toEqual({ ...savedFields, expectedMetaVersion: fresh.metaVersion });
  expect(saved.status()).toBe(200);
  const persisted = { ...fresh, ...savedFields, metaVersion: fresh.metaVersion + 1 };
  expect(await saved.json()).toMatchObject(persisted);
  await expect(ui.card(freshFields.title)).toBeVisible();
  expect(await readJson<Project>(page, path)).toMatchObject(persisted);
  expect(ui.writes, 'Exactly one browser write, in addition to the other client’s PATCH').toEqual([`PATCH ${API}${path}`]);
  expect(ui.blocked).toEqual([]);
});

test('E01: Library tag and collection filters send the full astral values and find the saved project', async ({ page, studio, isMobile }) => {
  // 21 and 61 code points respectively, but 42 and 122 UTF-16 code units.
  const tagPrefix = '\u{1F9EA}'.repeat(20), collectionPrefix = '\u{1F9F0}'.repeat(60);
  const tag = `${tagPrefix}\u{1F680}`, collection = `${collectionPrefix}\u{1F4E6}`;
  const [match, prefix] = await createProjects(page, studio,
    { title: 'Full Unicode fixture', collection, tags: [tag] },
    { title: 'Truncated-prefix fixture', collection: collectionPrefix, tags: [tagPrefix] });
  const ui = await openLibrary(page, studio, isMobile);
  await expect(ui.card(match.title)).toBeVisible();
  await expect(ui.card(prefix.title)).toBeVisible();

  const titles = ui.main.getByRole('article').getByRole('heading', { level: 2 });
  for (const [label, facet, value, previousTag] of [
    ['Tag', 'tag', tag, ''], ['Collection', 'collection', collection, tag],
  ] as const) {
    const field = ui.main.getByRole('textbox', { name: label, exact: true });
    const [response] = await Promise.all([
      // Accept a truncated query here so a regression fails on the actual sent value, not a timeout.
      page.waitForResponse(r => {
        const url = new URL(r.url());
        return url.origin === studio.origin && isRequest(libraryPath, 'GET')(r.request()) && !!url.searchParams.get(facet);
      }, { timeout: readTimeout }),
      field.fill(value),
    ]);
    const params = new URL(response.url()).searchParams;
    expect({ q: params.get('q'), tag: params.get('tag'), collection: params.get('collection'), cursor: params.get('cursor') })
      .toEqual({ q: '', tag: facet === 'tag' ? value : previousTag, collection: facet === 'collection' ? value : '', cursor: null });
    expect(response.status()).toBe(200);
    const batch = await response.json() as Batch;
    expect(batch).toMatchObject({ items: [{ id: match.id, title: match.title, collection, tags: [tag] }], nextCursor: null });
    await expect(field).toHaveValue(value);
    await expect(titles).toHaveText([match.title]);
  }
  expect(ui.writes, 'Searching saved metadata never writes').toEqual([]);
  expect(ui.blocked).toEqual([]);
});
