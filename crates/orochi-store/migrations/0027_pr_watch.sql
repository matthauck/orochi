-- A watched PR is kept and polled until `watch_until` even when no search matches it: one I
-- asked to watch, or one a teammate's review took out of my team's review requests.
ALTER TABLE prs ADD COLUMN watch_until TEXT;
ALTER TABLE prs ADD COLUMN watch_reason TEXT;
