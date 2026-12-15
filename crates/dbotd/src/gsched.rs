//! Global worker gate: one cap over all missions. Spawn requests wait here until a slot
//! is free; the next slot goes to the mission with the fewest running tasks, ties in
//! arrival order, so one big mission cannot starve the others.

use dbot_core::{MissionId, TaskId};

pub struct Gate<T> {
    queue: Vec<(TaskId, T)>,
}

impl<T> Default for Gate<T> {
    fn default() -> Self {
        Gate { queue: Vec::new() }
    }
}

impl<T> Gate<T> {
    pub fn push(&mut self, task: TaskId, item: T) {
        self.queue.push((task, item));
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Drops everything queued for a finished or cancelled mission.
    pub fn purge(&mut self, m: MissionId) {
        self.queue.retain(|(t, _)| t.mission() != m);
    }

    /// Drops one queued task (it was finished or retried before it got a slot).
    pub fn remove(&mut self, task: TaskId) {
        self.queue.retain(|(t, _)| *t != task);
    }

    /// The next task to start, or None when `running` already fills `cap`.
    pub fn pop(&mut self, cap: usize, running: &[TaskId]) -> Option<(TaskId, T)> {
        if running.len() >= cap {
            return None;
        }
        let load = |m: MissionId| running.iter().filter(|t| t.mission() == m).count();
        // min_by_key keeps the first of equal keys: arrival order breaks ties.
        let i = (0..self.queue.len()).min_by_key(|&i| load(self.queue[i].0.mission()))?;
        Some(self.queue.remove(i))
    }
}
