-- What the user files a project under. Changing these doesn't add a revision.
ALTER TABLE projects ADD COLUMN collection TEXT;
ALTER TABLE projects ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
ALTER TABLE projects ADD COLUMN details_version INTEGER NOT NULL DEFAULT 1;
CREATE INDEX projects_newest ON projects (updated_at DESC, id DESC);
