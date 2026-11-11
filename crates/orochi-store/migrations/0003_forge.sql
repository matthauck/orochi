-- M3 PR inbox (docs/api-m3.md).

-- Snooze "until the agent does something" for tasks (tasks.snoozed_until already exists).
ALTER TABLE tasks ADD COLUMN snooze_until_activity INTEGER NOT NULL DEFAULT 0;

-- Mirror of forge PRs. `detail` is the last fetched forge PrDetail (also the poller's diff baseline).
CREATE TABLE prs (
    forge                 TEXT NOT NULL,
    owner                 TEXT NOT NULL COLLATE NOCASE,
    repo                  TEXT NOT NULL COLLATE NOCASE,
    number                INTEGER NOT NULL,
    title                 TEXT NOT NULL,
    author                TEXT NOT NULL,
    my_role               TEXT NOT NULL,
    state                 TEXT NOT NULL,
    draft                 INTEGER NOT NULL DEFAULT 0,
    review_state          TEXT NOT NULL DEFAULT 'none',
    ci_state              TEXT NOT NULL DEFAULT 'none',
    review_requested      INTEGER NOT NULL DEFAULT 0,
    html_url              TEXT NOT NULL DEFAULT '',
    head_sha              TEXT NOT NULL DEFAULT '',
    head_ref              TEXT NOT NULL DEFAULT '',
    base_ref              TEXT NOT NULL DEFAULT '',
    last_activity         TEXT NOT NULL,
    attention_since       TEXT,
    last_seen             TEXT,
    snoozed_until         TEXT,
    snooze_until_activity INTEGER NOT NULL DEFAULT 0,
    detail                TEXT NOT NULL DEFAULT 'null',
    updated_at            TEXT NOT NULL,
    PRIMARY KEY (forge, owner, repo, number)
);
CREATE INDEX prs_state ON prs(state, last_activity);

-- Forge authors with tags (watch / mute / priority). `login` is lowercased.
CREATE TABLE people (
    login TEXT PRIMARY KEY,
    tags  TEXT NOT NULL DEFAULT '[]'
);

-- Per-forge poll cursor.
CREATE TABLE forge_state (
    forge               TEXT PRIMARY KEY,
    me                  TEXT,
    notifications_since TEXT,
    updated_at          TEXT NOT NULL
);

-- Normalized events produced by polls (append-only).
CREATE TABLE forge_events (
    id     INTEGER PRIMARY KEY AUTOINCREMENT,
    forge  TEXT NOT NULL,
    owner  TEXT NOT NULL COLLATE NOCASE,
    repo   TEXT NOT NULL COLLATE NOCASE,
    number INTEGER NOT NULL,
    kind   TEXT NOT NULL,
    event  TEXT NOT NULL,
    at     TEXT NOT NULL
);
CREATE INDEX forge_events_pr ON forge_events(forge, owner, repo, number, id);
