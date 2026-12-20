-- Panels, their options, forms, form fields and staff profiles.
CREATE TABLE ticket_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    -- The panel of an option, or the form of a field.
    parent_id INTEGER REFERENCES ticket_items (id) ON DELETE CASCADE,
    position INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL
);

-- A missing row means the default. Item 0 holds the server-wide ticket settings.
CREATE TABLE ticket_settings (
    item_id INTEGER NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (item_id, key)
);

CREATE TRIGGER ticket_item_removed AFTER DELETE ON ticket_items BEGIN
    DELETE FROM ticket_settings WHERE item_id = old.id;
END;

CREATE TABLE tickets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    panel_id INTEGER NOT NULL,
    option_id INTEGER NOT NULL,
    -- The option's name when the ticket was opened, kept if the option is removed.
    label TEXT NOT NULL,
    author_id INTEGER NOT NULL,
    channel_id INTEGER UNIQUE,
    is_thread INTEGER NOT NULL DEFAULT 0,
    -- open, closed, deleting or deleted
    state TEXT NOT NULL DEFAULT 'open',
    opened_at INTEGER NOT NULL,
    -- Answers to the option's form, as JSON.
    answers TEXT NOT NULL DEFAULT '[]',
    claimer_id INTEGER,
    claimed_by_trainee INTEGER NOT NULL DEFAULT 0,
    -- The message with the ticket's buttons.
    control_id INTEGER,
    -- The category to return to when the ticket is reopened.
    home_id INTEGER,
    -- Extra members and roles, like "u1 r2", and trainee permissions, like "1:speak".
    allowed TEXT NOT NULL DEFAULT '',
    trainees TEXT NOT NULL DEFAULT '',
    -- The last message from the creator or staff.
    active_at INTEGER NOT NULL,
    reminded INTEGER NOT NULL DEFAULT 0,
    -- Since when the creator has been waiting for a reply.
    waiting_since INTEGER,
    alerted INTEGER NOT NULL DEFAULT 0,
    first_reply_at INTEGER,
    first_reply_by INTEGER,
    closed_automatically INTEGER NOT NULL DEFAULT 0,
    delete_at INTEGER,
    -- An open request to the creator to close the ticket.
    request_id INTEGER,
    request_by INTEGER,
    request_reason TEXT,
    request_ends_at INTEGER,
    log_channel_id INTEGER,
    log_id INTEGER,
    rating_asked_at INTEGER,
    rating INTEGER,
    rating_comment TEXT,
    rating_staff INTEGER
);

CREATE INDEX tickets_by_author ON tickets (author_id, panel_id);

-- Everything done to a ticket. A null user means it happened automatically.
CREATE TABLE ticket_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ticket_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    user_id INTEGER,
    reason TEXT NOT NULL DEFAULT '',
    at INTEGER NOT NULL
);

CREATE INDEX ticket_events_by_ticket ON ticket_events (ticket_id, id);

CREATE TABLE ticket_notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ticket_id INTEGER NOT NULL,
    author_id INTEGER NOT NULL,
    text TEXT NOT NULL,
    at INTEGER NOT NULL
);

CREATE TABLE ticket_transcripts (
    ticket_id INTEGER PRIMARY KEY NOT NULL,
    html TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
