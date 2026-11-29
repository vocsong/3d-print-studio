import { useCallback, useEffect, useRef, useState } from 'react';
import { BookmarkPlus, Boxes, ExternalLink, Link2, Search, Sparkles } from 'lucide-react';
import { api, post, prefix, StudioError, useAction, useGet } from './api';
import type { ErrorEnvelope } from './api';
import { Chip, Empty, ErrorNotice, Header, ImportForm, Loading } from './components';
import { Generation } from './Cloud';

type Source = { id: string; name: string; note: string; nativeSearch: string; directDownload: boolean; documentation: string };
type Link = { provider: string; sourceId: string; canonicalUrl: string; title?: string; creator?: string; license?: string; licenseEvidence?: string; bookmarkId?: string; discoveredVia?: string };
type Bookmark = Link & { id: string };
type SearchResult = { results: Link[]; coverage: { local: { resultCount: number }; sources: Record<string, { native: { status: string }; index: { status: string } }> }; partial: boolean };
type SearchFrame = SearchResult & { type: 'snapshot' | 'final' };
type SearchState = { phase: 'searching' | 'complete' | 'interrupted'; result?: SearchResult; error?: Error };

const searchMediaType = 'application/x-ndjson';

async function* searchFrames(query: FormDataEntryValue | null, sources: string[] | null, signal: AbortSignal) {
  const response = await fetch(`${prefix}/discovery/search/stream`, {
    method: 'POST', credentials: 'same-origin', signal,
    headers: { 'Content-Type': 'application/json', Accept: searchMediaType },
    body: JSON.stringify({ query, sources }),
  });
  if (!response.ok) {
    const info: ErrorEnvelope = await response.json().catch(() => ({ code: 'NETWORK_ERROR', message: 'Studio could not start this search.' }));
    throw new StudioError(info, response.status);
  }
  if (!response.body || response.headers.get('Content-Type')?.split(';')[0] !== searchMediaType) {
    throw new Error('Expected a search stream.');
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let buffered = '';
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) throw new Error('Search stream ended without a final snapshot.');
      buffered += value;
      for (let newline = buffered.indexOf('\n'); newline !== -1; newline = buffered.indexOf('\n')) {
        const frame = JSON.parse(buffered.slice(0, newline)) as SearchFrame;
        buffered = buffered.slice(newline + 1);
        if (frame.type !== 'snapshot' && frame.type !== 'final') throw new Error('Invalid search snapshot.');
        yield frame;
        if (frame.type === 'final') return;
      }
    }
  } finally {
    void reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

function coverageStatus(status: string, phase?: SearchState['phase']) {
  return status === 'pending' ? (phase === 'interrupted' ? 'not finished' : 'searching') : status.replaceAll('_', ' ');
}

function ModelLink({ item, source, saved, onSave }: { item: Link; source?: Source; saved?: Bookmark; onSave: (item: Link) => void }) {
  return <article className="panel inset stack"><div className="button-row"><Chip>{source?.name || item.provider}</Chip>{item.discoveredVia && <Chip>{item.discoveredVia}</Chip>}</div><h3>{item.title || `Model ${item.sourceId}`}</h3><p className="small muted">{item.creator || 'Creator not verified'} · {item.license || 'Licence unknown'}</p><p className="small">Open the source to obtain the file. Studio does not download or purchase it.</p><div className="button-row"><a className="button secondary" href={item.canonicalUrl} target="_blank" rel="noreferrer noopener">Open original <ExternalLink size={15}/></a><button className="quiet" onClick={() => onSave(saved || item)}><BookmarkPlus size={16}/>{saved || item.bookmarkId ? 'Import acquired file' : 'Save bookmark'}</button></div></article>;
}

export default function Discover({ onOpen }: { onOpen: (id: string) => void }) {
  const action = useAction();
  const src = useGet<{ sources: Source[] }>('/sources');
  const bookmarks = useGet<{ bookmarks: Bookmark[] }>('/bookmarks');
  const [mode, setMode] = useState<'browse' | 'generate'>('browse');
  const [filter, setFilter] = useState<string[]>([]);
  const [searchState, setSearchState] = useState<SearchState | null>(null);
  const searchRequest = useRef<AbortController | null>(null);
  const [active, setActive] = useState<Bookmark | null>(null);
  const sources = src.data?.sources || [];
  const matched = searchState?.result;
  const phase = searchState?.phase;
  const stopSearch = useCallback(() => {
    const previous = searchRequest.current;
    searchRequest.current = null;
    previous?.abort();
  }, []);
  useEffect(() => stopSearch, [stopSearch]);

  async function startSearch(query: FormDataEntryValue | null) {
    stopSearch();
    const controller = new AbortController();
    searchRequest.current = controller;
    setSearchState({ phase: 'searching' });
    let result: SearchResult | undefined;
    try {
      for await (const frame of searchFrames(query, filter.length ? filter : null, controller.signal)) {
        if (searchRequest.current !== controller) return;
        result = frame;
        setSearchState({ phase: frame.type === 'final' ? 'complete' : 'searching', result });
      }
    } catch (error) {
      if (searchRequest.current !== controller) return;
      setSearchState({ phase: 'interrupted', result, error: error instanceof StudioError ? error : new Error('Search ended before it finished. Try again or paste a model link.') });
      if (error instanceof StudioError && error.status === 401) window.dispatchEvent(new Event('studio-session-expired'));
    } finally {
      if (searchRequest.current === controller) {
        searchRequest.current = null;
        controller.abort();
      }
    }
  }

  function openGeneration() {
    stopSearch();
    setSearchState(current => current?.phase === 'searching' ? null : current);
    setMode('generate');
  }

  function select(list: string[], value: string, checked: boolean) { return checked ? [...list, value] : list.filter(x => x !== value); }
  async function save(item: Link) {
    await action.run(async () => {
      const found = bookmarks.data?.bookmarks.find(b => b.provider === item.provider && b.sourceId === item.sourceId);
      if (found) return setActive(found);
      const made = await post<Bookmark>('/bookmarks', { url: item.canonicalUrl, title: item.title || null, creator: item.creator || null, license: item.license || null });
      setActive(made); await bookmarks.refetch();
    });
  }
  return <div className="page discover">
    <Header eyebrow="MODEL DISCOVERY" title={mode === 'browse' ? 'Find your next print' : 'Generate a 3D model'} description={mode === 'browse' ? 'Search connected sources, save links, and bring the files you’re allowed to use into your private library.' : 'Optional cloud generation, with an explicit estimated charge before submission.'} actions={<div className="button-row"><button className={mode === 'browse' ? '' : 'secondary'} onClick={() => setMode('browse')}><Boxes size={17}/> Browse</button><button className={mode === 'generate' ? '' : 'secondary'} onClick={openGeneration}><Sparkles size={17}/> Generate</button></div>}/>
    {mode === 'generate' ? <Generation onOpen={onOpen}/> : <>
      <div className="section-grid">
        <form className="panel inset stack" onSubmit={e => { e.preventDefault(); void startSearch(new FormData(e.currentTarget).get('query')); }}><div className="panel-title"><Search size={17}/> Search connected sources and bookmarks</div><label>Find models<input type="search" name="query" required maxLength={240} placeholder="e.g. low profile cable clip" /></label>
          <div className="legend">{sources.map(source => <label className="check" key={source.id}><input type="checkbox" checked={filter.includes(source.id)} onChange={e => setFilter(select(filter, source.id, e.target.checked))}/>{source.name}</label>)}</div><div><button type="submit" disabled={action.busy}>Search</button></div></form>
        <form className="panel inset stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); void action.run(async () => { const bookmark = await post<Bookmark>('/bookmarks', { url: f.get('modelUrl'), title: f.get('title') || null }); setActive(bookmark); await bookmarks.refetch(); }); }}><div className="panel-title"><Link2 size={17}/> Save a model link</div><label>Model page URL<input required type="url" name="modelUrl" placeholder="https://…" autoComplete="off"/></label><label>Title (optional)<input name="title" maxLength={240}/></label><div><button type="submit" className="secondary" disabled={action.busy}>Save bookmark</button></div></form>
      </div>
      <ErrorNotice error={action.error || src.error || bookmarks.error}/>
      {active && <section className="panel inset stack" key={active.id} aria-label="Assisted model import">
        <div className="spread"><div className="panel-title"><BookmarkPlus size={18}/> {active.title || `Model ${active.sourceId}`}: assisted import</div><button className="quiet" onClick={() => setActive(null)}>Close</button></div>
        <div className="notice">Open the original page to obtain the model, check its licence, then import the file below. This is not a direct-download connection.</div>
        <a href={active.canonicalUrl} target="_blank" rel="noreferrer noopener">Open original model page <ExternalLink size={14}/></a>
        <form className="stack" onSubmit={e => { e.preventDefault(); const f = new FormData(e.currentTarget); void action.run(async () => { setActive(await api<Bookmark>(`/bookmarks/${active.id}`, { method: 'PATCH', body: Object.fromEntries([...f].map(([k,v]) => [k, v || null])) })); await bookmarks.refetch(); }); }}>
          <div className="form-row"><label>Creator<input name="creator" defaultValue={active.creator || ''} maxLength={240}/></label><label>Declared licence<input name="license" defaultValue={active.license || ''} placeholder="Unknown" maxLength={240}/></label><label>Licence evidence<input name="licenseEvidence" defaultValue={active.licenseEvidence || ''} maxLength={1000} placeholder="Source page or notes"/></label></div><div><button type="submit" disabled={action.busy} className="quiet">Save provenance</button></div>
        </form>
        <ImportForm sourceId={active.id} onOpen={onOpen}/>
      </section>}
      {phase === 'searching' && !matched && <div className="notice" role="status">Searching bookmarks…</div>}
      <ErrorNotice error={searchState?.error}/>
      {matched && <section className="stack"><h2>Search results</h2><div className="notice" role="status">{
        phase === 'searching' ? 'Showing results so far. Search in progress.' :
        phase === 'interrupted' ? 'Search interrupted. Showing results received so far.' :
        matched.partial ? 'Partial coverage. Some sources were unavailable or only offer assisted import.' : 'Configured routes completed.'
      } {matched.coverage.local.resultCount} matching bookmark(s).</div>
        <details className="details"><summary>Show per-source search coverage</summary>{Object.entries(matched.coverage.sources).map(([provider, result]) => <div className="timeline-row" key={provider}><strong>{sources.find(s => s.id === provider)?.name || provider}</strong><span>Native: {coverageStatus(result.native.status, phase)} · Web index: {coverageStatus(result.index.status, phase)}</span></div>)}</details>
        {matched.results.length ? <div className="card-grid">{matched.results.map(item => <ModelLink key={`${item.provider}:${item.sourceId}`} item={item} source={sources.find(s => s.id === item.provider)} onSave={save}/>)}</div>
          : phase === 'complete' && <div className="panel"><Empty title="No results from available routes">Try a shorter search or paste a model link instead.</Empty></div>}</section>}
      <section className="stack"><h2>Saved models</h2>{bookmarks.isPending ? <Loading/> : !(bookmarks.data?.bookmarks.length) ? <div className="panel"><Empty title="Nothing bookmarked yet">Save a public model page from any of the six supported sources.</Empty></div> : <div className="card-grid">{bookmarks.data.bookmarks.map(item => <ModelLink key={item.id} item={item} saved={item} source={sources.find(s => s.id === item.provider)} onSave={() => setActive(item)}/>)}</div>}</section>
      <section className="stack"><h2>Source capabilities</h2><div className="card-grid">{sources.map(source => <article className="panel inset stack" key={source.id}><div className="spread"><h3>{source.name}</h3><Chip>Assisted import</Chip></div><p className="small muted">{source.note}</p><p className="small">Native search: {source.nativeSearch.replaceAll('_',' ')}.</p><a className="small" href={source.documentation} target="_blank" rel="noreferrer noopener">Source documentation <ExternalLink size={13}/></a></article>)}</div></section>
    </>}
  </div>;
}
