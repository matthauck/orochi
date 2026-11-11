-- The agent's end-of-turn verdict (`orochi-status:` line): needs_input | done | blocked, with an
-- optional short reason. Cleared when a new turn starts or the task is done.
ALTER TABLE tasks ADD COLUMN agent_status TEXT;
ALTER TABLE tasks ADD COLUMN agent_status_reason TEXT;
