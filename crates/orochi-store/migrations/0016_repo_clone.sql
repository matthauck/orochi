-- Background clone state of a repo: NULL = ready, 'cloning' | 'failed'.
ALTER TABLE repos ADD COLUMN clone_state TEXT;
ALTER TABLE repos ADD COLUMN clone_error TEXT;
