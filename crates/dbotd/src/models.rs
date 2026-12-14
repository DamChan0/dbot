//! Models the lead CLI offers, from `omp models --json`, for the GUI's model picker.

use serde::Serialize;
use serde_json::Value;

/// Seconds a fetched list is served from the daemon's cache.
pub const CACHE_SECS: u64 = 600;
/// Longest the models command may run.
pub const FETCH_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, PartialEq, Serialize)]
pub struct Model {
    /// What `omp --model` takes (`provider/id`).
    pub selector: String,
    pub name: String,
    pub provider: String,
}

/// Runs the models command (`omp models --json`) and parses its output.
pub async fn fetch(argv: &[Box<str>]) -> Result<Vec<Model>, String> {
    let (prog, args) = argv.split_first().ok_or("models_cmd is empty")?;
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

/// Every `.models[]` entry that has a `selector`, in the command's order. `name` falls
/// back to the selector.
pub fn parse(json: &str) -> Result<Vec<Model>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("models output: {e}"))?;
    let list = v
        .get("models")
        .and_then(Value::as_array)
        .ok_or("models output: no `models` array")?;
    let text = |m: &Value, k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(list
        .iter()
        .filter_map(|m| {
            let selector = text(m, "selector").filter(|s| !s.is_empty())?;
            Some(Model {
                name: text(m, "name").unwrap_or_else(|| selector.clone()),
                provider: text(m, "provider").unwrap_or_default(),
                selector,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/fixtures/omp-models.json");

    #[test]
    fn parses_a_real_omp_models_sample_in_order() {
        let models = parse(SAMPLE).unwrap();
        let raw: Value = serde_json::from_str(SAMPLE).unwrap();
        let want: Vec<&str> = raw["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["selector"].as_str().unwrap())
            .collect();
        assert!(want.len() >= 5);
        let got: Vec<&str> = models.iter().map(|m| m.selector.as_str()).collect();
        assert_eq!(got, want);
        assert_eq!(
            models[0],
            Model {
                selector: "anthropic/claude-fable-5".into(),
                name: "Claude Fable 5".into(),
                provider: "anthropic".into(),
            }
        );
    }

    #[test]
    fn entries_without_a_selector_are_skipped_and_a_missing_list_is_an_error() {
        let models =
            parse(r#"{"models":[{"name":"n"},{"selector":""},{"selector":"p/x"},7]}"#).unwrap();
        assert_eq!(
            models,
            [Model {
                selector: "p/x".into(),
                name: "p/x".into(),
                provider: String::new(),
            }]
        );
        assert!(parse(r#"{"items":[]}"#).is_err());
        assert!(parse("not json").is_err());
    }
}
