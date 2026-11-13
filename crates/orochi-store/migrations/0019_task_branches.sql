-- Branches a task's worktree has had checked out (seen at turn ends), and the PR of each
-- when one was found. The task's own `pr_number` follows the current branch; this keeps the
-- rest for the task's "related branches / PRs" list.
CREATE TABLE task_branches (
    task_id    TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    branch     TEXT NOT NULL,
    pr_number  INTEGER,
    first_seen TEXT NOT NULL,
    last_seen  TEXT NOT NULL,
    PRIMARY KEY (task_id, branch)
);
CREATE INDEX task_branches_pr ON task_branches(pr_number);
