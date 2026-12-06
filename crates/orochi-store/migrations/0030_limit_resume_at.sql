-- The next usage-limit auto-resume check (`TaskView.limit_resume_at`), kept so a daemon restart
-- can schedule it again. NULL = no pending resume.
ALTER TABLE tasks ADD COLUMN limit_resume_at TEXT;
