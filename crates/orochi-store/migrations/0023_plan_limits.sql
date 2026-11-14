-- The account's latest subscription limit windows (one row; JSON of orochi_core::PlanLimits).
CREATE TABLE plan_limits (
    id   INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL
);
