-- Metadata only. Do not put prompt/reply bodies, settings paths, or keys here.
CREATE TABLE conversation_transfers (
    sequence INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    provider_host TEXT NOT NULL,
    model TEXT NOT NULL,
    selected_count INTEGER NOT NULL CHECK (selected_count BETWEEN 0 AND 32),
    outcome TEXT NOT NULL CHECK (outcome IN ('delivery_unconfirmed','provider_replied')),
    attempted_at TEXT NOT NULL
);
CREATE INDEX conversation_transfers_recent ON conversation_transfers(workspace_id, sequence DESC);
