CREATE TABLE IF NOT EXISTS source_bookmarks (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    source_id TEXT NOT NULL,
    canonical_url TEXT NOT NULL,
    title TEXT,
    creator TEXT,
    license TEXT,
    license_evidence TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (workspace_id, provider, source_id)
);
CREATE INDEX IF NOT EXISTS source_bookmarks_workspace ON source_bookmarks(workspace_id, updated_at);

CREATE TABLE IF NOT EXISTS external_connections (
    workspace_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    secret_ref TEXT,
    config TEXT NOT NULL,
    version TEXT NOT NULL,
    PRIMARY KEY (workspace_id, provider)
);

CREATE TABLE IF NOT EXISTS generation_estimates (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    request TEXT NOT NULL,
    estimate TEXT NOT NULL,
    connection_version TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE (workspace_id, id)
);

CREATE TABLE IF NOT EXISTS generation_jobs (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    estimate_id TEXT NOT NULL UNIQUE,
    credential_ref TEXT NOT NULL,
    correlation_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued','submitting','submission_unknown','running','collecting','retained','failed')),
    remote_task_id TEXT,
    progress INTEGER,
    reserved_credits INTEGER NOT NULL CHECK (reserved_credits >= 0),
    actual_credits INTEGER CHECK (actual_credits >= 0),
    approved_at INTEGER NOT NULL,
    finished_at INTEGER,
    updated_at TEXT NOT NULL,
    next_action_at INTEGER NOT NULL,
    lease_token TEXT,
    lease_until INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    error_code TEXT,
    FOREIGN KEY (workspace_id, estimate_id) REFERENCES generation_estimates(workspace_id, id)
);
CREATE INDEX IF NOT EXISTS generation_jobs_ready ON generation_jobs(state, next_action_at, lease_until);
CREATE INDEX IF NOT EXISTS generation_jobs_workspace ON generation_jobs(workspace_id, approved_at);

CREATE TABLE IF NOT EXISTS generation_approval_keys (
    workspace_id TEXT NOT NULL,
    client_key TEXT NOT NULL,
    estimate_id TEXT NOT NULL,
    PRIMARY KEY (workspace_id, client_key),
    FOREIGN KEY (workspace_id, estimate_id) REFERENCES generation_estimates(workspace_id, id)
);

CREATE TABLE IF NOT EXISTS generation_artifacts (
    workspace_id TEXT NOT NULL,
    generation_id TEXT NOT NULL REFERENCES generation_jobs(id),
    role TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    PRIMARY KEY (generation_id, role)
);
