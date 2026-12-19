-- The report's `held` status split into `proposed` (not done, waits for the user) and `assumed`
-- (done on the agent's best guess, the user should check it). Agents went ahead with held items,
-- so existing ones are `assumed`. Linked rows in a parent's report carry the same status.
UPDATE report_items SET status = 'assumed' WHERE status = 'held';
