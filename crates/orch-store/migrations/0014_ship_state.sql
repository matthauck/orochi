-- Where a done task's work stands: unpushed | no_pr (NULL: ready for review). Cleared with agent_status.
ALTER TABLE tasks ADD COLUMN ship_state TEXT;
