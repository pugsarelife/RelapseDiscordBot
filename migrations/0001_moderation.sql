CREATE TABLE settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE cases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    moderator_id INTEGER NOT NULL,
    action TEXT NOT NULL,
    reason TEXT NOT NULL,
    duration_secs INTEGER,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX cases_by_user ON cases (user_id, id);

-- Roles taken from jailed members, so they can be given back.
CREATE TABLE jailed (
    user_id INTEGER PRIMARY KEY NOT NULL,
    roles TEXT NOT NULL
);

-- Permissions a channel had before it was locked, so they can be restored.
CREATE TABLE locked_channels (
    channel_id INTEGER PRIMARY KEY NOT NULL,
    role_id INTEGER NOT NULL,
    allow INTEGER NOT NULL,
    deny INTEGER NOT NULL
);
