CREATE TABLE printers (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    name TEXT NOT NULL,
    adapter TEXT NOT NULL CHECK (adapter IN ('simulator','p2s_lan')),
    serial TEXT NOT NULL,
    host TEXT,
    pin TEXT,
    secret_ref TEXT,
    connection_revision INTEGER NOT NULL DEFAULT 1,
    readiness_revision INTEGER NOT NULL DEFAULT 1,
    readiness TEXT NOT NULL DEFAULT '{}',
    inventory_revision INTEGER NOT NULL DEFAULT 0,
    inventory_hash TEXT,
    safety_revision INTEGER NOT NULL DEFAULT 0,
    observation TEXT,
    observation_owner TEXT,
    capabilities TEXT,
    queue_version INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX printer_live_serial ON printers(serial COLLATE NOCASE) WHERE adapter='p2s_lan';
CREATE INDEX printer_workspace ON printers(workspace_id, created_at);

CREATE TABLE print_intents (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    printer_id TEXT NOT NULL REFERENCES printers(id),
    slice_artifact_id TEXT NOT NULL REFERENCES slice_artifacts(id),
    prepared TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    queue_position INTEGER,
    retry_of TEXT REFERENCES print_attempts(id),
    created_at TEXT NOT NULL
);
CREATE INDEX printer_queue_order ON print_intents(printer_id, queue_position) WHERE queue_position IS NOT NULL;

CREATE TABLE printer_preflights (
    token_hash TEXT PRIMARY KEY,
    intent_id TEXT NOT NULL REFERENCES print_intents(id),
    binding TEXT NOT NULL,
    expires_at REAL NOT NULL,
    consumed_at TEXT
);
CREATE INDEX printer_preflights_intent ON printer_preflights(intent_id);

CREATE TABLE print_attempts (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    printer_id TEXT NOT NULL REFERENCES printers(id),
    intent_id TEXT NOT NULL UNIQUE REFERENCES print_intents(id),
    state TEXT NOT NULL CHECK (state IN ('UPLOADING','UPLOADED','START_PENDING','START_UNKNOWN','START_ACCEPTED','ABORTED','RESOLVED_NO_MATCH')),
    idempotency_key TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    start_binding TEXT NOT NULL,
    dispatch_deadline REAL NOT NULL,
    upload_receipt TEXT,
    expected_job_id TEXT NOT NULL UNIQUE,
    start_marker_at REAL,
    command_outcome TEXT NOT NULL DEFAULT 'NOT_SENT',
    observed_execution TEXT,
    resolution TEXT,
    issue TEXT,
    correlation_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(workspace_id, idempotency_key)
);
CREATE UNIQUE INDEX printer_one_start_inflight ON print_attempts(printer_id)
    WHERE state IN ('UPLOADING','UPLOADED','START_PENDING','START_UNKNOWN')
       OR (state='START_ACCEPTED' AND observed_execution IS NULL);
CREATE INDEX printer_attempts_history ON print_attempts(printer_id, created_at);

CREATE TABLE printer_job_actions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    printer_id TEXT NOT NULL REFERENCES printers(id),
    job_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('pause','resume','stop')),
    expected_execution TEXT NOT NULL,
    target_binding TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    command_outcome TEXT NOT NULL,
    dispatch_deadline REAL NOT NULL,
    marker_at REAL,
    observed_effect TEXT,
    issue TEXT,
    correlation_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(workspace_id, idempotency_key)
);
CREATE UNIQUE INDEX printer_one_control_inflight ON printer_job_actions(printer_id)
    WHERE observed_effect IS NULL AND command_outcome IN ('REQUESTED','MAY_HAVE_BEEN_SENT','ACKNOWLEDGED','UNKNOWN');
CREATE INDEX printer_actions_history ON printer_job_actions(printer_id, job_id, created_at);

CREATE TABLE printer_job_history (
    printer_id TEXT NOT NULL REFERENCES printers(id),
    job_id TEXT NOT NULL,
    attempt_id TEXT REFERENCES print_attempts(id),
    execution TEXT NOT NULL,
    first_seen TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    user_result TEXT,
    PRIMARY KEY(printer_id, job_id)
);
CREATE INDEX printer_jobs_recent ON printer_job_history(printer_id, updated_at);

CREATE TABLE printer_maintenance (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    printer_id TEXT NOT NULL REFERENCES printers(id),
    state TEXT NOT NULL CHECK (state IN ('AWAITING_CLOUD_SWITCH','CLOUD_MAINTENANCE','AWAITING_LAN_RETURN',
                                        'VERIFYING_RETURN','ACTION_REQUIRED','NORMAL')),
    version INTEGER NOT NULL DEFAULT 1,
    route TEXT NOT NULL,
    baseline TEXT NOT NULL,
    verification TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX printer_one_maintenance ON printer_maintenance(printer_id) WHERE state <> 'NORMAL';

CREATE TABLE printer_restore_receipts (
    marker_hash TEXT PRIMARY KEY,
    recorded_at TEXT NOT NULL
);

CREATE TABLE printer_restore_holds (
    printer_id TEXT PRIMARY KEY REFERENCES printers(id),
    id TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    released_at TEXT,
    release_evidence TEXT
);
