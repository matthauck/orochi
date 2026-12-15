-- The task view finds a task's PR by number (the owner/repo match is an expression and
-- cannot use the primary key); without this every view row scanned the whole PR mirror.
CREATE INDEX prs_number ON prs(number);
-- The task view's "context window last seen for this model" walks sessions newest first
-- and stops at the first one whose task uses the model.
CREATE INDEX sessions_window ON sessions(started_at DESC, id DESC) WHERE context_window IS NOT NULL;
