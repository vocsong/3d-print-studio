-- Keyset scans must also seek within equal modification timestamps.
CREATE INDEX projects_library_order ON projects(workspace_id, updated_at, id);
DROP INDEX projects_workspace;
