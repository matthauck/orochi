-- Rewind and fork (see docs/api.md, "Rewind and fork").
-- A turn the conversation was rewound past; HEAD of the worktree when it was snapshotted (a fork
-- branches there, then restores the snapshot's files on top).
ALTER TABLE turns ADD COLUMN rewound INTEGER NOT NULL DEFAULT 0;
ALTER TABLE turns ADD COLUMN head TEXT;
-- The newest point of the session's message chain (claude session id + message uuid), and the
-- point a not-yet-started session is to fork from (`--resume <hid> --fork-session
-- --resume-session-at <uuid>`).
ALTER TABLE sessions ADD COLUMN chain_hid TEXT;
ALTER TABLE sessions ADD COLUMN chain_uuid TEXT;
ALTER TABLE sessions ADD COLUMN fork_hid TEXT;
ALTER TABLE sessions ADD COLUMN fork_uuid TEXT;
-- Where conversation and code stood just before each user message that started a turn.
CREATE TABLE checkpoints (
    task_id   TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq       INTEGER NOT NULL,
    chain_hid TEXT,
    chain_uuid TEXT,
    turn_n    INTEGER NOT NULL,
    PRIMARY KEY (task_id, seq)
);
