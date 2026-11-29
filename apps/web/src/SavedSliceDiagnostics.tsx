import type { SliceResult } from './Prepare';

type SavedDiagnostics = Pick<SliceResult, 'engine' | 'diagnostics'>;

// Only the codes admitted in a successful bambu-win-diagnostics-v1 receipt.
// The CLI banner is not retained as a warning. Never render raw diagnostic text.
const labels = new Map([
  ['profile_default_color', 'No input filament colours reported; profile default used.'],
  ['shutdown_tool_sentinel', 'The slicer reported a tool marker in the saved shutdown routine.'],
  ['unused_support_default', 'The slicer reported organic as the default tree support style.'],
]);

function warningLabels({ engine, diagnostics }: SavedDiagnostics): string[] | null {
  if (engine?.id !== 'bambu' || engine.version !== '02.09.01.70' || engine.variant !== 'bambu-win-x64-02.09.01.70' ||
      engine.recipe !== 'bambu-win-p2s-3mf-v1' || engine.runner !== 'windows-appcontainer-v1') return null;
  if (!diagnostics || typeof diagnostics !== 'object' || Array.isArray(diagnostics)) return null;
  const { classifier, exitCode, visibleWindow, warnings } = diagnostics as Record<string, unknown>;
  if (classifier !== 'bambu-win-diagnostics-v1' || exitCode !== 0 || visibleWindow !== false ||
      !Array.isArray(warnings) || warnings.length > labels.size) return null;
  const seen = new Set<string>();
  const messages: string[] = [];
  for (const code of warnings) {
    if (typeof code !== 'string' || seen.has(code)) return null;
    const message = labels.get(code);
    if (!message) return null;
    seen.add(code);
    messages.push(message);
  }
  return messages;
}

export function SavedSliceDiagnostics(receipt: SavedDiagnostics) {
  const messages = warningLabels(receipt);
  return <section className="stack" aria-label="Saved slicer diagnostics">
    <div className="mini-title">Saved slicer diagnostics</div>
    {messages === null ? <p className="muted small">Saved diagnostics unavailable.</p>
      : messages.length === 0 ? <p className="muted small">No classified warnings recorded.</p>
      : <ul className="small">{messages.map(message => <li key={message}>{message}</li>)}</ul>}
    <p className="muted small">These are saved slicer diagnostics, not a printability or support assessment.</p>
  </section>;
}
