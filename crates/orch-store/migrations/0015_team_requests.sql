-- Teams a review is requested from (JSON array of slugs, from the forge detail).
ALTER TABLE prs ADD COLUMN requested_teams TEXT NOT NULL DEFAULT '[]';
UPDATE prs SET requested_teams = COALESCE(json_extract(detail, '$.requested_teams'), '[]')
  WHERE json_valid(detail);
-- My team memberships and teammates per forge, refreshed at most hourly by the daemon.
CREATE TABLE forge_teams (
    forge TEXT PRIMARY KEY,
    info TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
