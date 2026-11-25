-- The branch a task's diff is against when I (or its agent) picked one: a stacked branch, or
-- main again after a rebase. NULL = the PR's base branch, else the repo's default branch.
ALTER TABLE tasks ADD COLUMN base_branch TEXT;
