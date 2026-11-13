-- A change hint arrived for a PR nothing depends on right now (not in the inbox, no task, not
-- mine): instead of refetching it at once it is marked dirty and refetched when opened or at
-- the next poll. Cleared by every stored refresh.
ALTER TABLE prs ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
