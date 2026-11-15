-- Per-task override of auto_resume_on_limit: NULL = the config default, 0 = off, 1 = on.
ALTER TABLE tasks ADD COLUMN auto_resume INTEGER;
