-- Channels that are regularly replaced with an empty copy.
CREATE TABLE scheduled_nukes (
    channel_id INTEGER PRIMARY KEY NOT NULL,
    every_secs INTEGER NOT NULL,
    next_at INTEGER NOT NULL,
    -- Posted in the new channel.
    message TEXT NOT NULL DEFAULT '',
    -- Where pinned messages are copied first.
    archive_id INTEGER
);

-- Threads that are reopened whenever Discord archives them.
CREATE TABLE watched_threads (
    thread_id INTEGER PRIMARY KEY NOT NULL
);
