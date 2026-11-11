-- M2 line comments (docs/api-m2.md). quote: JSON array of strings.
CREATE TABLE comments (
    id                       TEXT PRIMARY KEY,
    task_id                  TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    snapshot                 TEXT NOT NULL,
    turn                     INTEGER,
    path                     TEXT NOT NULL,
    start_line               INTEGER NOT NULL,
    end_line                 INTEGER NOT NULL,
    side                     TEXT NOT NULL CHECK (side IN ('new','old')),
    quote                    TEXT NOT NULL,
    body                     TEXT NOT NULL,
    status                   TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','sent','resolved')),
    reply_to                 TEXT,
    created_at               TEXT NOT NULL,
    sent_at                  TEXT,
    sent_in_turn             INTEGER,
    outdated                 INTEGER NOT NULL DEFAULT 0,
    lines_changed_since_sent INTEGER NOT NULL DEFAULT 0,
    current_start_line       INTEGER,
    current_end_line         INTEGER
);
CREATE INDEX comments_task ON comments(task_id, created_at);
