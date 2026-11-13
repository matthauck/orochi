-- `!` shell commands the user ran in a task's worktree. Each has a transcript entry (same
-- task_id/seq, kind `shell_run`) whose fields are filled from this row when read, so the
-- (capped) output is written here only while the command streams.
CREATE TABLE shell_runs (
    id            TEXT PRIMARY KEY,
    task_id       TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq           INTEGER NOT NULL,
    command       TEXT NOT NULL,
    cwd           TEXT NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('running','exited','killed','timed_out')),
    started_at    TEXT NOT NULL,
    finished_at   TEXT,
    exit_code     INTEGER,
    signal        INTEGER,
    output        TEXT NOT NULL DEFAULT '',
    output_bytes  INTEGER NOT NULL DEFAULT 0,
    omitted_bytes INTEGER NOT NULL DEFAULT 0,
    UNIQUE (task_id, seq)
);
CREATE INDEX shell_runs_running ON shell_runs(status) WHERE status = 'running';
