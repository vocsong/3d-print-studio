-- Retry admission and its local computation are committed in the same transaction.
CREATE TABLE local_slice_retries (
    failed_job_id TEXT PRIMARY KEY NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    retry_job_id TEXT NOT NULL UNIQUE REFERENCES jobs(id) ON DELETE CASCADE,
    CHECK (failed_job_id <> retry_job_id)
);
