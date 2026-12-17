-- The task report (docs/report.md): review results, decisions and follow-ups an agent records,
-- with the user's response to each. A linked row (source_*) is a parent's copy of a subtask's
-- item, kept in step with it.
CREATE TABLE report_items (
    id                TEXT PRIMARY KEY,
    task_id           TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL,
    status            TEXT NOT NULL,
    title             TEXT NOT NULL,
    detail            TEXT,
    severity          TEXT,
    refs              TEXT NOT NULL DEFAULT '[]',
    superseded_by     TEXT,
    source_task_id    TEXT,
    source_item_id    TEXT,
    source_title      TEXT,
    response_choice   TEXT,
    response_note     TEXT,
    response_at       TEXT,
    response_sent_at  TEXT,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);
CREATE INDEX report_items_task ON report_items(task_id, created_at);
CREATE INDEX report_items_source ON report_items(source_item_id);
