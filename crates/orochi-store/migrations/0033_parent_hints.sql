-- Hints for an idle parent task that a subtask stopped, kept until the parent's next message
-- (orochi-daemon `parent_hint`), so a daemon restart does not lose them.
CREATE TABLE parent_hints (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX parent_hints_task ON parent_hints(task_id);
