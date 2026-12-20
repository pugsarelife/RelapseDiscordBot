-- Points members got from filters and staff actions.
CREATE TABLE filter_points (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    amount INTEGER NOT NULL,
    source TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX filter_points_by_user ON filter_points (user_id, id);
