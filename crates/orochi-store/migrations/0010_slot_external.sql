-- A slot leased by a plain `claude` session (not an orochi task) through the WorktreeCreate hook
-- installed in each clone's .claude/settings.local.json. Holds Claude's session id.
ALTER TABLE slots ADD COLUMN leased_external TEXT;
