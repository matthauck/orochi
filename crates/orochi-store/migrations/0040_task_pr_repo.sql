-- `owner/name` of the repo the linked PR is in, when that is not the task's own repo: a task in
-- a fork whose PR is in the upstream repo. NULL = the task's repo (or no PR).
ALTER TABLE tasks ADD COLUMN pr_repo TEXT;
ALTER TABLE task_branches ADD COLUMN pr_repo TEXT;
