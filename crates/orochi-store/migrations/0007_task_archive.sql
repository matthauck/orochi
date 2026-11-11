-- Archived tasks (reversible; only done tasks): hidden from lists by default.
ALTER TABLE tasks ADD COLUMN archived_at TEXT;
CREATE INDEX tasks_archived ON tasks(archived_at);
