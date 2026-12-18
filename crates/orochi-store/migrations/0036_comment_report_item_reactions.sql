-- Comments on report items (docs/report.md) share the comments table: the item they discuss.
-- reactions: JSON array of the user's emoji reactions on a comment.
ALTER TABLE comments ADD COLUMN report_item TEXT;
ALTER TABLE comments ADD COLUMN reactions TEXT NOT NULL DEFAULT '[]';
