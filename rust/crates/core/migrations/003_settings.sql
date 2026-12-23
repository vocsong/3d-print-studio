-- What the user chose for the whole app, by name. Never anything secret.
CREATE TABLE settings (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
