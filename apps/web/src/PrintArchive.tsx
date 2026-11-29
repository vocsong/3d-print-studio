import { useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api, assetUrl, date, post, useAction } from './api';
import type { Schemas } from './api';
import { ErrorNotice, Loading } from './components';

const archivePath = '/print-archive';
const maxBytes = 64 * 1024 ** 2;
type ArchivedFile = Schemas['ArchivedPrintFile'];

function ArchiveEntry({ item }: { item: ArchivedFile }) {
  const filenameId = useId();
  return <article className="panel inset stack" aria-labelledby={filenameId}>
    <h3 id={filenameId}>{item.filename}</h3>
    <p className="muted small">Extension: <code>.{item.format}</code> · {item.bytes.toLocaleString('en-SG')} bytes · Archived: {Number.isFinite(Date.parse(item.createdAt))
      ? <time dateTime={item.createdAt}>{date(item.createdAt)}</time> : 'Unknown'}</p>
    <p className="muted small">SHA-256: <code>{item.sha256}</code></p>
    <div><a className="button quiet" href={assetUrl(item.assetId)} download aria-describedby={filenameId}>Download archived file</a></div>
  </article>;
}

export function PrintArchive() {
  const panelId = useId();
  const [open, setOpen] = useState(false);
  const [{ before, generation }, setPage] = useState<{ before: string | null; generation: number }>({ before: null, generation: 0 });
  const [receipt, setReceipt] = useState<ArchivedFile | null>(null);
  const submitting = useRef(false);
  const upload = useAction();
  const path = before === null ? archivePath : `${archivePath}?${new URLSearchParams({ before })}`;
  const query = useQuery({
    // Closing releases the current key and aborts an in-flight read, without touching History's other queries.
    queryKey: [open ? path : null, generation],
    enabled: open,
    gcTime: 0,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    queryFn: async ({ signal }) => {
      const page = await api<Schemas['PrintArchivePage']>(path, { signal });
      if (!Array.isArray(page?.items) || page.items.some(item => item?.kind !== 'external_print_archive')) {
        throw new Error('Studio did not return a print file archive page.');
      }
      return page;
    },
  });
  const page = query.isSuccess && query.fetchStatus === 'idle' ? query.data : null;
  const nextBefore = page?.nextBefore;
  function turnPage(next: string | null) { setPage(current => ({ ...current, before: next })); }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current) return;
    const form = event.currentTarget;
    const body = new FormData(form);
    submitting.current = true;
    setReceipt(null);
    void upload.run(async () => {
      const file = body.get('file');
      if (!(file instanceof File) || !file.name) throw new Error('Choose a print file to archive.');
      const name = file.name.toLowerCase();
      if (!name.endsWith('.gcode') && !name.endsWith('.gcode.3mf')) throw new Error('Choose a .gcode or .gcode.3mf file.');
      if (file.size > maxBytes) throw new Error('Choose a print file that is 64 MiB or smaller.');
      const archived = await post<ArchivedFile>(archivePath, body);
      if (archived?.kind !== 'external_print_archive' || !archived.filename) throw new Error('Studio did not confirm that the file was archived.');
      form.reset();
      setReceipt(archived);
      // Use a fresh first-page key so a GET started before the POST cannot supply the refreshed list.
      setPage(current => ({ before: null, generation: current.generation + 1 }));
    }).finally(() => { submitting.current = false; });
  }

  return <section className="panel inset stack" aria-labelledby={`${panelId}-heading`} style={{ overflowWrap: 'anywhere' }}>
    <div className="spread">
      <h2 id={`${panelId}-heading`}>Print file archive</h2>
      <button type="button" className="secondary" aria-controls={`${panelId}-contents`} aria-expanded={open}
        onClick={() => { setOpen(!open); turnPage(null); }}>{open ? 'Close print file archive' : 'Open print file archive'}</button>
    </div>
    <p className="muted small"><strong>Archive only</strong> · <span>Not verified for printing</span></p>
    <div id={`${panelId}-contents`} hidden={!open} className={open ? 'stack' : undefined}>
      {open && <>
        <form className="stack" onSubmit={submit}>
          <label>Choose a print file
            <input name="file" type="file" accept=".gcode,.gcode.3mf" required disabled={upload.busy}
              aria-describedby={`${panelId}-file-help`} style={{ minWidth: 0 }} onChange={() => upload.clear()}/>
          </label>
          <p className="muted small" id={`${panelId}-file-help`}>.gcode or .gcode.3mf, up to 64 MiB.</p>
          <div><button type="submit" disabled={upload.busy}>Archive file</button></div>
          <ErrorNotice error={upload.error}/>
          {upload.busy ? <p className="muted small" role="status">Archiving file…</p> : receipt &&
            <p className="notice" role="status">{`Archived ${receipt.filename}.`}</p>}
        </form>
        {query.isPending || query.isFetching ? <Loading text="Reading archived files…"/> : query.isError ? <div className="stack">
          <ErrorNotice error={query.error}/>
          <div><button type="button" className="quiet" onClick={() => void query.refetch()}>Retry archive read</button></div>
        </div> : page && (page.items.length ? page.items.map(item => <ArchiveEntry key={item.assetId} item={item}/>) :
          <p className="muted small">{before === null ? 'No archived files yet.' : 'No archived files on this page.'}</p>)}
        {(before !== null || nextBefore) && <div className="button-row">
          {before !== null && <button type="button" className="quiet" onClick={() => turnPage(null)}>Newest archived files</button>}
          {nextBefore && nextBefore !== before && <button type="button" className="quiet" onClick={() => turnPage(nextBefore)}>Older archived files</button>}
        </div>}
      </>}
    </div>
  </section>;
}
