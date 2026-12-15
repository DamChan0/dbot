//! AI usage limits from `omp usage -j`, mapped to a flat list for the GUI.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Seconds a fetched result is served from the daemon's cache.
pub const CACHE_SECS: u64 = 120;
/// Longest the usage command may run.
pub const FETCH_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub provider: String,
    pub id: String,
    pub label: String,
    /// Percent used (0-100).
    pub used: f64,
    /// Unix ms when the window resets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    /// Account email or id; the same limit id appears once per account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// Runs the usage command (`omp usage -j`) and parses its output.
pub async fn fetch(argv: &[Box<str>]) -> Result<Vec<Item>, String> {
    let (prog, args) = argv.split_first().ok_or("usage_cmd is empty")?;
    let run = tokio::process::Command::new(&**prog)
        .args(args.iter().map(|a| &**a))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS), run)
        .await
        .map_err(|_| format!("{prog} timed out after {FETCH_TIMEOUT_SECS}s"))?
        .map_err(|e| format!("cannot run {prog}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{prog} {}: {}", out.status, err.trim()));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// Collects every object that has an `id` and an `.amount.used`; `provider` and the
/// account come from the nearest enclosing report.
pub fn parse(json: &str) -> Result<Vec<Item>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("bad usage output: {e}"))?;
    let mut out = Vec::new();
    walk(&v, None, None, &mut out);
    Ok(out)
}

fn walk(v: &Value, provider: Option<&str>, account: Option<&str>, out: &mut Vec<Item>) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| walk(x, provider, account, out)),
        Value::Object(o) => {
            let provider = o.get("provider").and_then(Value::as_str).or(provider);
            let account = o
                .get("metadata")
                .and_then(|m| m["email"].as_str().or(m["accountId"].as_str()))
                .or(account);
            if let (Some(id), Some(used)) = (o.get("id").and_then(Value::as_str), amount(o)) {
                out.push(Item {
                    provider: provider
                        .unwrap_or_else(|| id.split(':').next().unwrap_or(id))
                        .to_owned(),
                    id: id.to_owned(),
                    label: o
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned(),
                    used,
                    resets_at: o.get("window").and_then(|w| w["resetsAt"].as_u64()),
                    account: account.map(str::to_owned),
                });
            }
            o.values().for_each(|x| walk(x, provider, account, out));
        }
        _ => {}
    }
}

/// `.amount.used` as a percent: taken as is for `unit: percent`, else `used / limit`.
fn amount(o: &serde_json::Map<String, Value>) -> Option<f64> {
    let a = o.get("amount")?;
    let used = a["used"].as_f64()?;
    let pct = match (a["unit"].as_str(), a["limit"].as_f64()) {
        (Some("percent") | None, _) => used,
        (_, Some(limit)) if limit > 0.0 => used / limit * 100.0,
        _ => used,
    };
    Some((pct * 100.0).round() / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/fixtures/omp-usage.json");

    #[test]
    fn parses_a_real_omp_usage_sample() {
        let items = parse(SAMPLE).unwrap();
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        // Two codex accounts report the same ids; both are kept.
        assert_eq!(
            ids.iter().filter(|i| **i == "openai-codex:primary").count(),
            2
        );
        let accounts: Vec<_> = items
            .iter()
            .filter(|i| i.id == "openai-codex:secondary")
            .map(|i| i.account.as_deref().unwrap())
            .collect();
        assert_eq!(accounts.len(), 2);
        assert_ne!(accounts[0], accounts[1]);
        let a = items.iter().find(|i| i.id == "anthropic:7d").unwrap();
        assert_eq!(a.provider, "anthropic");
        assert_eq!(a.label, "Claude 7 Day");
        assert!((0.0..=100.0).contains(&a.used));
        assert!(a.resets_at.is_some_and(|t| t > 1_000_000_000_000));
        // Float noise (14.000000000000002 in the sample) is rounded away.
        let f = items.iter().find(|i| i.id == "anthropic:7d:fable").unwrap();
        assert_eq!(f.used, 14.0);
        assert!(
            items
                .iter()
                .all(|i| !i.provider.is_empty() && !i.label.is_empty())
        );
    }

    #[test]
    fn non_percent_units_and_missing_fields() {
        let items = parse(
            r#"{"x":[{"id":"p:q","amount":{"used":5,"limit":20,"unit":"requests"}},
                    {"id":"no-amount"},{"amount":{"used":1}}]}"#,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].used, items[0].provider.as_str()), (25.0, "p"));
        assert!(parse("not json").is_err());
    }
}
