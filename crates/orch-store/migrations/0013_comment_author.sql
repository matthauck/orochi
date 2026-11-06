-- Agent replies (`comment_reply` MCP tool) share the comments table: who wrote it.
ALTER TABLE comments ADD COLUMN author TEXT NOT NULL DEFAULT 'user' CHECK (author IN ('user','agent'));
