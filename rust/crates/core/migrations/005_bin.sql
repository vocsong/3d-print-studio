-- When the user put a project in the bin. It isn't in the library then, but nothing of it is gone.
ALTER TABLE projects ADD COLUMN binned_at TEXT;
