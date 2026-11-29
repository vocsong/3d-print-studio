CREATE TABLE workspaces (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE owners (
    username TEXT PRIMARY KEY, workspace_id TEXT NOT NULL UNIQUE REFERENCES workspaces(id),
    password_hash TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY, owner TEXT NOT NULL REFERENCES owners(username) ON DELETE CASCADE,
    expires_at REAL NOT NULL
);
CREATE TABLE signin_limits (
    client_hash TEXT PRIMARY KEY, failures INTEGER NOT NULL, available_at REAL NOT NULL, updated_at REAL NOT NULL
);
CREATE TABLE assets (
    id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id), sha256 TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0), filename TEXT NOT NULL, mime TEXT NOT NULL,
    kind TEXT NOT NULL, provenance TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE INDEX assets_hash ON assets(sha256);
CREATE INDEX assets_workspace ON assets(workspace_id, created_at);
CREATE TABLE projects (
    id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id), title TEXT NOT NULL,
    current_revision INTEGER NOT NULL, collection TEXT, tags TEXT NOT NULL DEFAULT '[]',
    source TEXT, meta_version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE INDEX projects_workspace ON projects(workspace_id, updated_at);
CREATE TABLE revisions (
    project_id TEXT NOT NULL REFERENCES projects(id), number INTEGER NOT NULL, parent INTEGER,
    scene TEXT NOT NULL, operation TEXT NOT NULL, created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, number)
);
CREATE TABLE jobs (
    id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id), kind TEXT NOT NULL,
    state TEXT NOT NULL, payload TEXT NOT NULL, result TEXT, error TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
    lease_owner TEXT, lease_until REAL, correlation_id TEXT NOT NULL,
    created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE INDEX jobs_claim ON jobs(state, created_at);
CREATE INDEX jobs_workspace ON jobs(workspace_id, created_at);
CREATE TABLE edit_previews (
    id TEXT PRIMARY KEY REFERENCES jobs(id), workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT NOT NULL REFERENCES projects(id), base_revision INTEGER NOT NULL, command_id TEXT NOT NULL,
    command_hash TEXT NOT NULL, command TEXT NOT NULL, scene TEXT, result TEXT, applied_revision INTEGER,
    UNIQUE (project_id, command_id)
);
CREATE TABLE slice_artifacts (
    id TEXT PRIMARY KEY REFERENCES jobs(id), workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT NOT NULL REFERENCES projects(id), revision INTEGER NOT NULL,
    asset_id TEXT NOT NULL REFERENCES assets(id), preview_asset_id TEXT NOT NULL REFERENCES assets(id),
    payload TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT, workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, type TEXT NOT NULL,
    correlation_id TEXT NOT NULL, payload TEXT NOT NULL, occurred_at TEXT NOT NULL
);
CREATE INDEX events_scope ON events(workspace_id, id);
CREATE TABLE event_watermarks (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id), deleted_through INTEGER NOT NULL
);
