-- Limit windows of vendors other than Anthropic (whose snapshot stays in `plan_limits`): one row
-- per vendor, `vendor` is orochi_core::Vendor's wire name, `json` an orochi_core::PlanLimits.
CREATE TABLE plan_limits_vendor (
    vendor TEXT PRIMARY KEY,
    json   TEXT NOT NULL
);
