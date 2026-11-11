use crate::{Result, StoreError};
use orochi_core::{Timestamp, Usage};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

pub(crate) fn ts(t: &Timestamp) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

pub(crate) fn ts_opt(t: &Option<Timestamp>) -> Option<String> {
    t.as_ref().map(ts)
}

pub(crate) fn parse_ts(s: &str) -> Result<Timestamp> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&chrono::Utc))
        .map_err(|e| StoreError::Corrupt(format!("timestamp {s:?}: {e}")))
}

pub(crate) fn parse_ts_opt(s: Option<String>) -> Result<Option<Timestamp>> {
    s.as_deref().map(parse_ts).transpose()
}

pub(crate) fn enum_str<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

pub(crate) fn parse_enum<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(|e| StoreError::Corrupt(format!("enum {s:?}: {e}")))
}

pub(crate) fn json_str<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| StoreError::Corrupt(format!("serialize: {e}")))
}

pub(crate) fn parse_json<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|e| StoreError::Corrupt(format!("json: {e}")))
}

pub(crate) fn usage_from_row(r: &SqliteRow) -> Result<Usage> {
    Ok(Usage {
        input_tokens: r.try_get::<i64, _>("input_tokens")? as u64,
        output_tokens: r.try_get::<i64, _>("output_tokens")? as u64,
        cache_read_tokens: r.try_get::<i64, _>("cache_read_tokens")? as u64,
        cache_creation_tokens: r.try_get::<i64, _>("cache_creation_tokens")? as u64,
        cost_usd: r.try_get::<f64, _>("cost_usd")?,
    })
}
