use serde::{Deserialize, Serialize};

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u32);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    )*};
}

ids!(MissionId, TaskId, SessionId);

impl MissionId {
    /// Mission ids must fit the high half of a [`TaskId`].
    pub const MAX: u32 = u16::MAX as u32;
}

impl TaskId {
    /// Task ids are mission-scoped slots packed into one u32 (mission << 16 | index),
    /// so task -> mission -> task slot is two Vec lookups, no map.
    pub const fn new(m: MissionId, index: u16) -> Self {
        TaskId((m.0 << 16) | index as u32)
    }

    pub const fn mission(self) -> MissionId {
        MissionId(self.0 >> 16)
    }

    pub const fn index(self) -> usize {
        (self.0 & 0xffff) as usize
    }
}
