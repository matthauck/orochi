-- Harness session ids of deleted tasks, so the sweep of session temp directories still knows
-- them (orochi-daemon `agent_tmp`).
CREATE TABLE deleted_task_sessions (
    harness_session_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    deleted_at TEXT NOT NULL,
    PRIMARY KEY (harness_session_id, task_id)
);
