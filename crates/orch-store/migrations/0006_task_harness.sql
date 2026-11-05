-- Harness requested when the task was created (`claude`, `claude-tmux`); NULL = resolve from config.
ALTER TABLE tasks ADD COLUMN harness TEXT;
