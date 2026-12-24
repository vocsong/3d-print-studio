-- What each project looks like, for the library. These can always be made again.
CREATE TABLE pictures (
    project_id INTEGER PRIMARY KEY REFERENCES projects (id),
    -- The version that it shows. It has no picture if there's nothing to see.
    revision INTEGER NOT NULL,
    picture BLOB
);
