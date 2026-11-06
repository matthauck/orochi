-- Finishing a task is a single step now (archive): fold already-done tasks into the archive.
UPDATE tasks SET archived_at = done_at WHERE done_at IS NOT NULL AND archived_at IS NULL;
