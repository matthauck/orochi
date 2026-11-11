-- Persisted sub-work (subagents / background jobs) tracker state per task, so a daemon
-- restart can report what it killed. `state` is the JSON of orochi_core::SubWorkTracker.
CREATE TABLE task_subwork (
    task_id    TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    state      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
