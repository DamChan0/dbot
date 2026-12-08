//! Dbot core: ids, mission model, events. Pure data, no IO.

pub mod event;
pub mod id;
pub mod model;

pub use event::Event;
pub use id::{MissionId, SessionId, TaskId};
pub use model::{BackendKind, Phase, ResultStatus, Role, Slice, TaskStatus, WorkerResult};
