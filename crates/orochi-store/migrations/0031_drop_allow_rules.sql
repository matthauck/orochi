-- "Always allow" / remember is gone: every permission prompt is a one-off decision.
-- Standing allows belong in Claude Code's own permission settings. Dropping the table
-- also discards every previously remembered rule.
DROP TABLE allow_rules;
