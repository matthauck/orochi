-- ship_state now only records the local git check of a `done` work task (unpushed | no_pr | pushed);
-- everything else (PR review/CI/merge, a review's verdict) is derived by TaskStatus::derive.
UPDATE tasks SET ship_state = 'pushed' WHERE ship_state = 'in_review';
UPDATE tasks SET ship_state = NULL WHERE ship_state NOT IN ('unpushed', 'no_pr', 'pushed');
