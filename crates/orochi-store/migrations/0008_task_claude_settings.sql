-- Per-task Claude settings; NULL = use the config defaults (see orochi_core::settings).
ALTER TABLE tasks ADD COLUMN permission_mode TEXT;
ALTER TABLE tasks ADD COLUMN model TEXT;
ALTER TABLE tasks ADD COLUMN effort TEXT;
