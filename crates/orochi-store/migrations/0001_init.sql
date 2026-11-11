-- orochi-store initial schema. Timestamps: RFC 3339 UTC TEXT (fixed millisecond
-- format, so lexicographic order == chronological). Enums: snake_case TEXT.
-- JSON payloads: TEXT.

CREATE TABLE repos (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL,
    full_name      TEXT,
    root_path      TEXT NOT NULL,
    bare_path      TEXT NOT NULL,
    remote_url     TEXT NOT NULL UNIQUE,
    default_branch TEXT NOT NULL,
    forge_id       TEXT,
    pool_size      INTEGER NOT NULL,
    created_at     TEXT NOT NULL
);

CREATE TABLE slots (
    id          TEXT PRIMARY KEY,
    repo_id     TEXT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    path        TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'free' CHECK (state IN ('free','leased','dirty')),
    leased_task TEXT,
    last_reset  TEXT,
    UNIQUE (repo_id, name)
);
CREATE INDEX slots_repo_state ON slots(repo_id, state);

CREATE TABLE tasks (
    id            TEXT PRIMARY KEY,
    title         TEXT NOT NULL,
    repo_id       TEXT NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    slot_id       TEXT REFERENCES slots(id) ON DELETE SET NULL,
    branch        TEXT,
    kind          TEXT NOT NULL,
    base_commit   TEXT,
    pr_number     INTEGER,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    done_at       TEXT,
    seen_turn     INTEGER,
    snoozed_until TEXT
);
CREATE INDEX tasks_repo ON tasks(repo_id);
CREATE INDEX tasks_updated ON tasks(updated_at);

CREATE TABLE sessions (
    id                 TEXT PRIMARY KEY,
    task_id            TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    harness            TEXT NOT NULL,
    harness_session_id TEXT,
    state              TEXT NOT NULL,
    started_at         TEXT NOT NULL,
    ended_at           TEXT,
    state_changed_at   TEXT NOT NULL,
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd              REAL NOT NULL DEFAULT 0
);
CREATE INDEX sessions_task ON sessions(task_id, started_at);

CREATE TABLE turns (
    task_id      TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    n            INTEGER NOT NULL,
    session_id   TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    snapshot_ref TEXT,
    summary      TEXT,
    files_touched TEXT NOT NULL DEFAULT '[]',
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd              REAL NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    PRIMARY KEY (task_id, n)
);

CREATE TABLE transcript (
    task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    session_id TEXT,
    ts         TEXT NOT NULL,
    kind       TEXT NOT NULL, -- JSON of TranscriptKind (tagged by "type")
    PRIMARY KEY (task_id, seq)
);

CREATE TABLE permissions (
    id           TEXT PRIMARY KEY,
    task_id      TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    session_id   TEXT NOT NULL,
    tool         TEXT NOT NULL,
    tool_use_id  TEXT,
    input        TEXT NOT NULL,
    requested_at TEXT NOT NULL,
    decision     TEXT CHECK (decision IN ('allow','deny')),
    message      TEXT,
    resolved_at  TEXT
);
CREATE INDEX permissions_pending ON permissions(requested_at) WHERE decision IS NULL;
CREATE INDEX permissions_task ON permissions(task_id);

-- Per-task "remember" allowlist: tool + optional exact input pattern.
CREATE TABLE allow_rules (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    tool       TEXT NOT NULL,
    pattern    TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (task_id, tool, pattern)
);

CREATE TABLE usage_daily (
    date TEXT PRIMARY KEY, -- UTC YYYY-MM-DD
    input_tokens          INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd              REAL NOT NULL DEFAULT 0
);
CREATE TABLE usage_daily_sessions (
    date       TEXT NOT NULL,
    session_id TEXT NOT NULL,
    PRIMARY KEY (date, session_id)
);

CREATE TABLE audit_log (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    kind    TEXT NOT NULL,
    subject TEXT,
    detail  TEXT NOT NULL DEFAULT 'null',
    at      TEXT NOT NULL
);
CREATE INDEX audit_at ON audit_log(at);
