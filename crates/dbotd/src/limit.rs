//! Usage-limit and rate-limit detection in worker output, and the agent/model pairs
//! with headroom to offer instead.

use std::collections::HashMap;

use dbot_core::{Alternative, TaskId, UsageLimit};

use crate::backend::plain_tail;
use crate::config::Fallback;
use crate::usage::Item;

/// Pairs whose provider is at or over this percent are not offered.
pub const HEADROOM_PCT: f64 = 90.0;
/// Output kept between chunks so a line split across two reads still matches.
const CARRY: usize = 1024;

struct Pattern {
    /// Lowercase text of the line.
    needle: &'static str,
    /// Usage provider id the text implies; empty when it does not say.
    provider: &'static str,
}

/// Every text a limit shows up as; the first pattern that matches a line wins.
const PATTERNS: &[Pattern] = &[
    Pattern {
        needle: "usage_limit_reached",
        provider: "openai-codex",
    },
    Pattern {
        needle: "you have hit your chatgpt usage limit",
        provider: "openai-codex",
    },
    Pattern {
        needle: "you've hit your usage limit",
        provider: "openai-codex",
    },
    Pattern {
        needle: "the usage limit has been reached",
        provider: "openai-codex",
    },
    Pattern {
        needle: "rate_limit_error",
        provider: "anthropic",
    },
    Pattern {
        needle: "claude ai usage limit reached",
        provider: "anthropic",
    },
    Pattern {
        needle: "claude usage limit reached",
        provider: "anthropic",
    },
    Pattern {
        needle: "usage limit reached",
        provider: "",
    },
];

/// Words that make a line with a bare `429` an HTTP rate-limit report.
const HTTP_429_CONTEXT: &[&str] = &[
    "too many requests",
    "rate limit",
    "rate_limit",
    "http",
    "status code",
];
/// A line with these is source code or a diff, not a report.
const CODE_MARKS: &[&str] = &["==", "!=", "=>", ";", "//"];

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub provider: &'static str,
    pub line: String,
    /// When the limit lifts, as the agent printed it.
    pub resets: Option<String>,
}

/// Feeds a chunk of terminal output; `carry` is the caller's per-session buffer.
pub fn scan(carry: &mut Vec<u8>, chunk: &[u8]) -> Option<Hit> {
    carry.extend_from_slice(chunk);
    let hit = find(&plain_tail(carry));
    if carry.len() > CARRY {
        carry.drain(..carry.len() - CARRY);
    }
    hit
}

/// The first line of `text` that reports a limit.
pub fn find(text: &str) -> Option<Hit> {
    text.lines().find_map(line_hit)
}

fn line_hit(line: &str) -> Option<Hit> {
    let lower = line.to_lowercase();
    let provider = PATTERNS
        .iter()
        .find(|p| {
            lower
                .match_indices(p.needle)
                // Inside a markdown code span it is quoted text (a spec, a diff), not output.
                .any(|(at, _)| lower[..at].matches('`').count().is_multiple_of(2))
        })
        .map(|p| p.provider)
        .or_else(|| http_429(&lower).then_some(""))?;
    Some(Hit {
        provider,
        line: line.trim().chars().take(200).collect(),
        resets: resets(line),
    })
}

fn http_429(lower: &str) -> bool {
    let bare = lower.match_indices("429").any(|(at, _)| {
        let b = lower.as_bytes();
        !b.get(at.wrapping_sub(1))
            .is_some_and(u8::is_ascii_alphanumeric)
            && !b.get(at + 3).is_some_and(u8::is_ascii_alphanumeric)
    });
    bare && HTTP_429_CONTEXT.iter().any(|c| lower.contains(c))
        && !CODE_MARKS.iter().any(|c| lower.contains(c))
}

/// `try again at Dec 18th, 2026 3:45 PM.`, `resets in 3h`, `resets 3pm (Asia/Seoul)`.
fn resets(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    for key in [
        "try again in ",
        "try again at ",
        "resets in ",
        "resets at ",
        "resets ",
    ] {
        if let Some(at) = lower.find(key) {
            // `to_lowercase` keeps ASCII lengths; the agents print ASCII here.
            let rest = line.get(at + key.len()..)?;
            let value = rest.split(" (").next().unwrap_or(rest);
            let value = value.trim().trim_end_matches(['.', ')']).trim();
            let mut value: String = value.chars().take(60).collect();
            if key.ends_with("in ") {
                value.insert_str(0, "in ");
            } else if key.ends_with("at ") {
                value.insert_str(0, "at ");
            }
            return (!value.is_empty()).then_some(value);
        }
    }
    None
}

/// The provider a worker bills against: what the output said, else the model's
/// `provider/id` prefix, else the agent's own.
pub fn provider_of(hit: &Hit, agent: &str, model: &str) -> String {
    if !hit.provider.is_empty() {
        return hit.provider.to_owned();
    }
    match (model.split_once('/'), agent) {
        (Some((p, _)), _) => p.to_owned(),
        (None, "claude") => "anthropic".to_owned(),
        (None, "codex") => "openai-codex".to_owned(),
        _ => String::new(),
    }
}

type Window = (f64, Option<u64>);

/// Provider -> (percent used, reset of that window): the best account's most used window.
fn headroom(items: &[Item]) -> HashMap<&str, Window> {
    let mut accounts: HashMap<(&str, Option<&str>), Window> = HashMap::new();
    for i in items {
        let slot = accounts
            .entry((&i.provider, i.account.as_deref()))
            .or_insert((i.used, i.resets_at));
        if i.used > slot.0 {
            *slot = (i.used, i.resets_at);
        }
    }
    let mut best: HashMap<&str, (f64, Option<u64>)> = HashMap::new();
    for ((provider, _), v) in accounts {
        let slot = best.entry(provider).or_insert(v);
        if v.0 < slot.0 {
            *slot = v;
        }
    }
    best
}

/// Fallback pairs below `HEADROOM_PCT`, least used first, minus the pair that failed and
/// its provider.
pub fn alternatives(
    items: &[Item],
    fallbacks: &[Fallback],
    limited: &str,
    (agent, model): (&str, &str),
    task: TaskId,
) -> Vec<Alternative> {
    let usage = headroom(items);
    let mut out: Vec<Alternative> = Vec::new();
    for f in fallbacks {
        if (&*f.agent == agent && &*f.model == model)
            || (!limited.is_empty() && &*f.provider == limited)
            || out.iter().any(|a| a.agent == f.agent && a.model == f.model)
        {
            continue;
        }
        let Some(&(used, resets_at)) = usage.get(&*f.provider) else {
            continue;
        };
        if used >= HEADROOM_PCT {
            continue;
        }
        let mut command = format!("dbot retry {} --agent {}", task.0, f.agent);
        if !f.model.is_empty() {
            command.push_str(" --model ");
            command.push_str(&f.model);
        }
        out.push(Alternative {
            agent: f.agent.clone(),
            model: f.model.clone(),
            provider: f.provider.clone(),
            used,
            resets_at,
            command: command.into(),
        });
    }
    out.sort_by(|a, b| a.used.total_cmp(&b.used));
    out
}

pub fn build(
    hit: Hit,
    provider: String,
    agent: &str,
    model: &str,
    alternatives: Vec<Alternative>,
) -> UsageLimit {
    UsageLimit {
        provider: provider.into(),
        agent: agent.into(),
        model: model.into(),
        resets: hit.resets.map(Into::into),
        line: hit.line.into(),
        alternatives,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbot_core::MissionId;

    /// Lines as the agents printed them (mission #12's planner, own-engine run, Codex and
    /// Claude CLIs).
    const CAPTURED: &[(&str, &str)] = &[
        (
            "Codex error event: The usage limit has been reached (code=usage_limit_reached)",
            "openai-codex",
        ),
        (
            "\x1b[31mCodex error event: The usage limit has been reached\x1b[0m",
            "openai-codex",
        ),
        (
            "ERROR: You have hit your ChatGPT usage limit (plus plan). Try again in 3 days 2 hours.",
            "openai-codex",
        ),
        (
            "You've hit your usage limit. Upgrade to Pro or try again at Dec 18th, 2026 3:45 PM.",
            "openai-codex",
        ),
        (
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#,
            "anthropic",
        ),
        ("Claude AI usage limit reached|1797400000", "anthropic"),
        (
            "5-hour limit reached ∙ resets 3pm - Claude usage limit reached",
            "anthropic",
        ),
        ("API Error: 429 Too Many Requests", ""),
        ("HTTP/1.1 429 Too Many Requests", ""),
        ("request failed with status code 429", ""),
    ];

    #[test]
    fn every_captured_line_is_a_usage_limit() {
        for (line, provider) in CAPTURED {
            let hit = find(line).unwrap_or_else(|| panic!("not flagged: {line}"));
            assert_eq!(hit.provider, *provider, "{line}");
        }
    }

    #[test]
    fn normal_output_is_not_flagged() {
        for line in [
            "fake planner task 1 round 0 slice ",
            "running cargo test: 429 passed",
            "wrote 4290 bytes",
            "if status == 429 { retry() }  // HTTP rate limit",
            "the usage limit is 90 percent",
            "see `Codex error event: The usage limit has been reached (code=usage_limit_reached)` in the brief",
            "rate limiting is described in docs/gui.md",
            "",
        ] {
            assert_eq!(find(line), None, "{line}");
        }
    }

    #[test]
    fn reset_time_is_kept_as_printed() {
        let at = |l: &str| find(l).unwrap().resets;
        assert_eq!(
            at("You've hit your usage limit. Upgrade to Pro or try again at Dec 18th, 2026 3:45 PM.").as_deref(),
            Some("at Dec 18th, 2026 3:45 PM")
        );
        assert_eq!(
            at("You have hit your ChatGPT usage limit. Try again in 3 days 2 hours.").as_deref(),
            Some("in 3 days 2 hours")
        );
        assert_eq!(
            at("Codex error event: The usage limit has been reached"),
            None
        );
    }

    #[test]
    fn a_line_split_across_chunks_still_matches() {
        let mut carry = Vec::new();
        assert_eq!(scan(&mut carry, b"Codex error event: The usage li"), None);
        let hit = scan(&mut carry, b"mit has been reached (code=x)\r\n").unwrap();
        assert_eq!(hit.provider, "openai-codex");
        let mut carry = Vec::new();
        for _ in 0..100 {
            assert_eq!(scan(&mut carry, b"plain output line\n"), None);
        }
        assert!(carry.len() <= CARRY);
    }

    fn fixture() -> Vec<Item> {
        crate::usage::parse(include_str!("../tests/fixtures/omp-usage.json")).unwrap()
    }

    fn pairs() -> Vec<Fallback> {
        crate::config::Config::default().fallbacks
    }

    #[test]
    fn alternatives_skip_the_limited_provider_and_full_windows() {
        let task = TaskId::new(MissionId(12), 0);
        let items = fixture();
        let alts = alternatives(&items, &pairs(), "openai-codex", ("omp", ""), task);
        assert!(!alts.is_empty());
        assert!(
            alts.iter()
                .all(|a| &*a.provider == "anthropic" && a.used < HEADROOM_PCT)
        );
        assert!(alts.iter().any(|a| {
            a.command.as_ref()
                == format!(
                    "dbot retry {} --agent omp --model anthropic/claude-sonnet-5-5",
                    task.0
                )
        }));
        assert!(alts.windows(2).all(|w| w[0].used <= w[1].used));
        // Not limited by name: the pair that failed is still left out, other providers stay.
        let alts = alternatives(
            &items,
            &pairs(),
            "",
            ("omp", "anthropic/claude-sonnet-5-5"),
            task,
        );
        assert!(alts.iter().any(|a| &*a.provider == "openai-codex"));
        assert!(
            alts.iter()
                .all(|a| !(&*a.agent == "omp" && a.model.starts_with("anthropic/")))
        );
        assert!(
            alts.iter()
                .any(|a| &*a.agent == "claude" && !a.command.contains("--model"))
        );
        // A provider at 90% or more is not offered.
        let full: Vec<Item> = items
            .into_iter()
            .map(|mut i| {
                if i.provider == "openai-codex" {
                    i.used = 95.0;
                }
                i
            })
            .collect();
        let alts = alternatives(&full, &pairs(), "", ("omp", ""), task);
        assert!(!alts.is_empty() && alts.iter().all(|a| &*a.provider == "anthropic"));
    }
}
