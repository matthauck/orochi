-- Whose code a task's checkout holds (orochi-daemon `trust`).
-- `checkout_pr`: the PR whose head the checkout was made from. It stays when `pr_number`
-- follows the agent to another branch.
ALTER TABLE tasks ADD COLUMN checkout_pr INTEGER;
-- Set once the checkout is known to hold code from someone else's fork; never cleared.
ALTER TABLE tasks ADD COLUMN untrusted INTEGER NOT NULL DEFAULT 0;
-- The task has been told that it runs untrusted.
ALTER TABLE tasks ADD COLUMN untrusted_noted INTEGER NOT NULL DEFAULT 0;
UPDATE tasks SET checkout_pr = pr_number;
