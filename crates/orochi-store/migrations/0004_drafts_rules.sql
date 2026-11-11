-- M4 drafts and rules (docs/api-m4.md).

-- Everything aimed outward waits here until the user approves it. `payload` is the
-- kind-specific JSON (orochi_core::DraftBody payload).
CREATE TABLE drafts (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    status     TEXT NOT NULL,
    rev        INTEGER NOT NULL DEFAULT 1,
    task_id    TEXT,
    pr_forge   TEXT,
    pr_owner   TEXT COLLATE NOCASE,
    pr_repo    TEXT COLLATE NOCASE,
    pr_number  INTEGER,
    title      TEXT NOT NULL,
    payload    TEXT NOT NULL,
    source     TEXT NOT NULL,
    rule       TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    decided_at TEXT,
    error      TEXT,
    result     TEXT
);
CREATE INDEX drafts_status ON drafts(status, created_at);
CREATE INDEX drafts_task ON drafts(task_id, kind, status);

-- Every rule evaluation that matched (fired or skipped by a limit), append-only except for
-- `outcome` flipping from `fired` to `failed` when the action errors.
CREATE TABLE rule_firings (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    rule       TEXT NOT NULL,
    event      TEXT NOT NULL,
    pr_forge   TEXT,
    pr_owner   TEXT COLLATE NOCASE,
    pr_repo    TEXT COLLATE NOCASE,
    pr_number  INTEGER,
    head_sha   TEXT,
    dedupe_key TEXT,
    outcome    TEXT NOT NULL,
    action     TEXT NOT NULL,
    task_id    TEXT,
    detail     TEXT NOT NULL DEFAULT '',
    at         TEXT NOT NULL
);
CREATE INDEX rule_firings_rule ON rule_firings(rule, at);
-- A rule fires at most once per dedupe key.
CREATE UNIQUE INDEX rule_firings_dedupe ON rule_firings(rule, dedupe_key)
    WHERE outcome = 'fired' AND dedupe_key IS NOT NULL;

-- UI toggles; the effective `enabled` is the override if present, else the rules.toml value.
CREATE TABLE rule_overrides (
    name    TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL
);
