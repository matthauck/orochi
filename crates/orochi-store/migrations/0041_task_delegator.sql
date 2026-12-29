-- The task whose messages reach this one as the user's direction: the one that started it, or
-- the one the user grouped it under. An agent regrouping tasks (`set_parent`) does not set it.
ALTER TABLE tasks ADD COLUMN delegated_by TEXT;
UPDATE tasks SET delegated_by = parent_id;
