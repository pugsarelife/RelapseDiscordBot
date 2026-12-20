-- Punishments that are still in force. A null `ends_at` means until lifted.
CREATE TABLE punishments (
    user_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    ends_at INTEGER,
    -- What's needed to undo or repeat it: a jailed member's roles, a forced nickname.
    data TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (user_id, kind)
);

INSERT INTO punishments (user_id, kind, data) SELECT user_id, 'jail', roles FROM jailed;
DROP TABLE jailed;

ALTER TABLE cases ADD COLUMN proof TEXT;

-- Set for channels locked by a server-wide lockdown.
ALTER TABLE locked_channels ADD COLUMN bulk INTEGER NOT NULL DEFAULT 0;
