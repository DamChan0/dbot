//! Dbot core: ids, mission model, events. Pure data, no IO.

pub mod event;
pub mod id;
pub mod mission;
pub mod model;
pub mod sched;

pub use event::Event;
pub use id::{MissionId, SessionId, TaskId, WsId};
pub use mission::Todo;
pub use model::{
    Alternative, BackendKind, MissionKind, Phase, ResultStatus, Role, Slice, Solo, TaskStatus,
    UsageLimit, WorkerResult,
};
