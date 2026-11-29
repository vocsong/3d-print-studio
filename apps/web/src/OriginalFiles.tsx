import { useState } from 'react';
import { assetUrl, date, size, useGet } from './api';
import type { Schemas } from './api';
import { ErrorNotice, Loading } from './components';

const pageSize = 50;
const routes: Record<string, string> = { assisted_import: 'Assisted import', cloud_generation: 'Cloud generation' };

function SavedSource({ source }: { source: Schemas['OriginalAttribution'] }) {
  const acquired = source.acquiredAt && Number.isFinite(Date.parse(source.acquiredAt)) ? date(source.acquiredAt) : 'Unknown';
  const canonical = source.canonicalUrl?.startsWith('https://') ? source.canonicalUrl : null;
  return <>
    <p className="small">{source.title || (source.sourceId ? `Source ${source.sourceId}` : 'Recorded source')} · {source.provider || 'Unknown provider'}</p>
    {canonical && <p className="small"><a href={canonical} target="_blank" rel="noreferrer noopener">{canonical}</a></p>}
    <p className="small">Creator: {source.creator || 'Unknown'} · Licence: {source.license || 'Unknown'}</p>
    <p className="small">Licence evidence: {source.licenseEvidence || 'Not recorded'}</p>
    <p className="muted small">{source.accessRoute && Object.hasOwn(routes, source.accessRoute) ? routes[source.accessRoute] : 'Access route not recorded'} · Recorded acquisition: {acquired}{source.model ? ` · ${source.model}` : ''}</p>
  </>;
}

export function OriginalFiles({ projectId, revision }: { projectId: string; revision: number }) {
  const [offset, setOffset] = useState(0);
  const query = useGet<Schemas['ProjectOriginals']>(`/projects/${projectId}/originals?revision=${revision}&offset=${offset}`);
  const data = query.data;
  const page = data?.projectId === projectId && data.revision === revision && data.offset === offset && Array.isArray(data.items) ? data : null;
  const end = page ? Math.min(offset + pageSize, page.total) : offset;
  return <section className="stack" aria-label="Original files and attribution" style={{ minWidth: 0, overflowWrap: 'anywhere' }}>
    <h3>Source and licence</h3>
    <p className="muted small">Original files in revision {revision}. These are saved source records, not a live bookmark or a licence verification.</p>
    {query.error ? <ErrorNotice error={query.error}/> : query.isPending ? <Loading text="Reading original file records…"/> : !page ?
      <p role="status" className="muted small">Original file records are unavailable for this revision.</p> : !page.total ?
      <p className="muted small">No original files are recorded for this revision.</p> : <>
        {end > offset && <p className="muted small">Originals {offset + 1}–{end} of {page.total}.</p>}
        {page.items.length < end - offset && <p className="muted small">Some original file records in this range are unavailable.</p>}
        {page.items.map(item => <article key={item.assetId} className="panel inset stack">
          <h3>{item.filename}</h3>
          {item.source ? <SavedSource source={item.source}/> : <p className="muted small">No source was recorded for this file.</p>}
          <p className="muted small">{size(item.bytes)} · Saved SHA-256: <code>{item.sha256}</code></p>
          <div><a className="button quiet" href={assetUrl(item.assetId)} download>Download original</a></div>
        </article>)}
        {page.total > pageSize && <div className="button-row">
          <button type="button" className="quiet" disabled={!offset} onClick={() => setOffset(Math.max(0, offset - pageSize))}>Previous originals</button>
          <button type="button" className="quiet" disabled={end >= page.total} onClick={() => setOffset(offset + pageSize)}>Next originals</button>
        </div>}
      </>}
  </section>;
}
