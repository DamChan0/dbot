use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Plan,
    PlanReview,
    Recon,
    Impl,
    Qa,
    Done,
    Failed,
    Blocked,
}

impl Phase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Phase::Done | Phase::Failed | Phase::Blocked)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MissionKind {
    #[default]
    Full,
    Solo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Solo {
    pub agent: Box<str>,
    pub model: Box<str>,
    pub worker: Option<Box<str>>,
    pub after: Vec<crate::MissionId>,
    pub qa: bool,
    pub files: Vec<Box<str>>,
    /// MCP servers and skills the worker opted into (`dbot run --mcp/--skill`); older logs have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<Box<str>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<Box<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Planner,
    Recon,
    Impl,
    QaVerify,
    QaReview,
    QaUi,
}

impl Role {
    pub const ALL: [Role; 6] = [
        Role::Planner,
        Role::Recon,
        Role::Impl,
        Role::QaVerify,
        Role::QaReview,
        Role::QaUi,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::Recon => "recon",
            Role::Impl => "impl",
            Role::QaVerify => "qa_verify",
            Role::QaReview => "qa_review",
            Role::QaUi => "qa_ui",
        }
    }

    pub fn is_qa(self) -> bool {
        matches!(self, Role::QaVerify | Role::QaReview | Role::QaUi)
    }

    /// Roles that run on the review agent/model rather than the implementation ones.
    pub fn is_review(self) -> bool {
        self == Role::QaReview
    }

    /// The phase in which a task of this role runs.
    pub fn phase(self) -> Phase {
        match self {
            Role::Planner => Phase::Plan,
            Role::Recon => Phase::Recon,
            Role::Impl => Phase::Impl,
            _ => Phase::Qa,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Done,
    Failed,
    Blocked,
    Stalled,
    /// Superseded by a new attempt (`dbot retry`).
    Retried,
}

impl TaskStatus {
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            TaskStatus::Done | TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::Retried
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    Done,
    Failed,
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Pty,
    Orca,
    Herdr,
}

/// One unit of implementation work proposed by the planner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slice {
    pub name: Box<str>,
    #[serde(default)]
    pub files: SmallVec<[Box<str>; 4]>,
    /// Indexes of slices that must finish first.
    #[serde(default)]
    pub deps: SmallVec<[u16; 2]>,
}

/// The `result.json` a worker writes. `slices`/`ui_change` come from the planner,
/// `failed_slices` from QA; everything but `status` is optional.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkerResult {
    pub status: ResultStatus,
    #[serde(default)]
    pub summary: Box<str>,
    /// A worker once wrote `true`; a boolean becomes none and a string one entry.
    #[serde(default, deserialize_with = "lenient_files")]
    pub files_changed: Vec<Box<str>>,
    /// Attachments reported by the worker, absolute or relative to the task dir.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Box<str>>,
    #[serde(default)]
    pub verification: Box<str>,
    #[serde(default)]
    pub blockers: Vec<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slices: Option<Vec<Slice>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ui_change: bool,
    #[serde(default, skip_serializing_if = "SmallVec::is_empty")]
    pub failed_slices: SmallVec<[u16; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos_done: Vec<u32>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn lenient_files<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Box<str>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        List(Vec<Box<str>>),
        Flag(#[allow(dead_code)] bool),
        One(Box<str>),
    }
    Ok(match Shape::deserialize(d)? {
        Shape::List(l) => l,
        Shape::Flag(_) => Vec::new(),
        Shape::One(s) => vec![s],
    })
}

/// Another agent/model pair with headroom, offered when a worker hit a usage limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alternative {
    pub agent: Box<str>,
    /// Empty = the agent's default model.
    pub model: Box<str>,
    pub provider: Box<str>,
    /// Percent used in the provider's most used window (same data as `dbot usage`).
    pub used: f64,
    /// Unix ms when that window resets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    /// The exact command that retries the task on this pair.
    pub command: Box<str>,
}

/// Why a worker stopped: its provider's usage or rate limit. Alternatives are best first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageLimit {
    /// Empty when the output did not say.
    pub provider: Box<str>,
    pub agent: Box<str>,
    /// Empty = the agent's default model.
    pub model: Box<str>,
    /// The reset time as the agent printed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<Box<str>>,
    /// The output line that matched.
    pub line: Box<str>,
    #[serde(default)]
    pub alternatives: Vec<Alternative>,
}

impl UsageLimit {
    /// One line: what hit the limit, and when it lifts if the agent said.
    pub fn summary(&self) -> String {
        format!(
            "usage_limit: {} {}{}",
            if self.provider.is_empty() {
                "?"
            } else {
                &self.provider
            },
            if self.model.is_empty() {
                &self.agent
            } else {
                &self.model
            },
            self.resets
                .as_deref()
                .map_or(String::new(), |r| format!(" (resets {r})")),
        )
    }

    /// The blocked result of the task: the summary, and each alternative's retry command
    /// as a blocker, best first.
    pub fn result(&self) -> WorkerResult {
        let mut r = WorkerResult::failed(self.summary());
        r.status = ResultStatus::Blocked;
        r.blockers = self
            .alternatives
            .iter()
            .map(|a| format!("{:.0}% used: {}", a.used, a.command).into())
            .collect();
        if r.blockers.is_empty() {
            r.blockers
                .push("no other agent/model has headroom now; retry after the reset".into());
        }
        r
    }
}

impl WorkerResult {
    pub fn failed(summary: impl Into<Box<str>>) -> Self {
        WorkerResult {
            status: ResultStatus::Failed,
            summary: summary.into(),
            files_changed: Vec::new(),
            files: Vec::new(),
            verification: Box::default(),
            blockers: Vec::new(),
            slices: None,
            ui_change: false,
            failed_slices: SmallVec::new(),
            todos_done: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_changed_true_is_tolerated_and_everything_else_stays_strict() {
        let r: WorkerResult = serde_json::from_str(
            r#"{"status":"done","summary":"s","files_changed": true,"files":["a.md"]}"#,
        )
        .unwrap();
        assert!(r.files_changed.is_empty());
        assert_eq!(r.files, vec!["a.md".into()]);
        let r: WorkerResult =
            serde_json::from_str(r#"{"status":"done","files_changed":"a.rs"}"#).unwrap();
        assert_eq!(r.files_changed, vec!["a.rs".into()]);
        let r: WorkerResult =
            serde_json::from_str(r#"{"status":"done","files_changed":["a.rs"]}"#).unwrap();
        assert_eq!(r.files_changed, vec!["a.rs".into()]);
        for bad in [
            r#"{"status":"done","files_changed":1}"#,
            r#"{"status":"done","files_changed":null}"#,
            r#"{"status":"done","files_changed":[1]}"#,
            r#"{"status":"done","summary":3}"#,
            r#"{"summary":"s"}"#,
        ] {
            assert!(serde_json::from_str::<WorkerResult>(bad).is_err(), "{bad}");
        }
    }
}
