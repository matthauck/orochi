-- Groups tasks: a task an agent spawned is its spawner's child by default, and I (or an agent)
-- can reparent any task. NULL = a top-level task. Archiving a parent may archive its children.
ALTER TABLE tasks ADD COLUMN parent_id TEXT;
CREATE INDEX tasks_parent ON tasks(parent_id) WHERE parent_id IS NOT NULL;
