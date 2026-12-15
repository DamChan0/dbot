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
    #[serde(default)]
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
