use serde::{Deserialize, Serialize};

use crate::{Event, MissionKind, Phase, ResultStatus, Role, TaskId, mission::Mission};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub id: u32,
    pub text: Box<str>,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskId>,
}

impl Todo {
    /// Full plans use a Steps heading; standalone specs may put checkboxes anywhere.
    pub fn checklist(markdown: &str, solo: bool) -> Vec<Self> {
        let mut steps = None;
        let mut fence = None;
        let mut todos = Vec::new();
        for line in markdown.lines().map(str::trim) {
            if matches!(line.as_bytes().first(), Some(b'`' | b'~')) {
                let marker = line.as_bytes()[0];
                let width = line.bytes().take_while(|&b| b == marker).count();
                match fence {
                    Some((m, n))
                        if m == marker && width >= n && line[width..].trim().is_empty() =>
                    {
                        fence = None
                    }
                    None if width >= 3 => fence = Some((marker, width)),
                    _ => {}
                }
                if width >= 3 {
                    continue;
                }
            }
            if fence.is_some() {
                continue;
            }
            let level = line.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&level) && line.as_bytes().get(level) == Some(&b' ') {
                let heading = line[level..]
                    .trim_matches([' ', '#', ':'])
                    .to_ascii_lowercase();
                if matches!(
                    heading.as_str(),
                    "steps" | "implementation steps" | "작업 단계" | "단계"
                ) {
                    steps = Some(level);
                } else if steps.is_some_and(|s| level <= s) {
                    steps = None;
                }
                continue;
            }
            let number = line.bytes().take_while(u8::is_ascii_digit).count();
            let item = if number > 0 && steps.is_some() {
                line[number..].strip_prefix(". ")
            } else if solo || steps.is_some() {
                line.strip_prefix("- [ ] ")
                    .or_else(|| line.strip_prefix("- [x] "))
                    .or_else(|| line.strip_prefix("- [X] "))
            } else {
                None
            };
            if let Some(text) = item.map(str::trim).filter(|s| !s.is_empty()) {
                add(&mut todos, text, false, None);
            }
        }
        todos
    }
}

fn add(todos: &mut Vec<Todo>, text: impl Into<Box<str>>, done: bool, task: Option<TaskId>) {
    todos.push(Todo {
        id: todos.len() as u32 + 1,
        text: text.into(),
        done,
        task,
    });
}

fn mark(todo: &mut Todo, done: bool) -> bool {
    std::mem::replace(&mut todo.done, done) != done
}

impl Mission {
    // Apply ordinary lifecycle events during replay as well: older logs did not have
    // TodosChanged records. The explicit record also carries manual overrides to subscribers.
    pub(crate) fn update_todos(&mut self, event: &Event) -> bool {
        match event {
            Event::TodosChanged { todos, .. } => {
                self.todos.clone_from(todos);
                false
            }
            Event::MissionCreated { .. } if self.kind == MissionKind::Solo => {
                self.todos = Todo::checklist(&self.title, true);
                if self.todos.is_empty() {
                    add(&mut self.todos, self.title.clone(), false, None);
                }
                true
            }
            Event::TaskQueued {
                task, role, slice, ..
            } => {
                if *role == Role::Planner && self.todos.is_empty() {
                    self.pipeline_todos = true;
                    add(&mut self.todos, "Plan", false, Some(*task));
                    return true;
                }
                let name = slice
                    .and_then(|s| self.slices.get(s as usize))
                    .map(|s| &*s.name);
                let index = match role {
                    Role::Planner => Some(0),
                    Role::Recon => Some(2),
                    Role::Impl => slice.map(|s| 3 + usize::from(s)),
                    _ => None,
                };
                let mut changed = false;
                for (i, todo) in self.todos.iter_mut().enumerate() {
                    if (self.kind == MissionKind::Solo && *role == Role::Impl)
                        || (self.pipeline_todos && index == Some(i))
                        || (!self.pipeline_todos
                            && name.is_some_and(|n| {
                                todo.text.trim_matches('`').eq_ignore_ascii_case(n)
                            }))
                    {
                        changed |= todo.task.replace(*task) != Some(*task);
                    }
                }
                changed
            }
            Event::TaskFinished { task, result } => {
                if result.status == ResultStatus::Done
                    && self.task(*task).is_some_and(|t| t.role == Role::Planner)
                    && !self.slices.is_empty()
                {
                    self.todos = Todo::checklist(&result.summary, false);
                    self.pipeline_todos = self.todos.is_empty();
                    if self.pipeline_todos {
                        add(&mut self.todos, "Plan", true, Some(*task));
                        add(&mut self.todos, "Plan review", false, None);
                        add(&mut self.todos, "Recon", false, None);
                        for s in &self.slices {
                            add(
                                &mut self.todos,
                                format!("Implement: {}", s.name),
                                false,
                                None,
                            );
                        }
                        add(&mut self.todos, "QA", false, None);
                    }
                    return true;
                }
                let mut changed = false;
                for todo in &mut self.todos {
                    if (todo.task == Some(*task) && result.status == ResultStatus::Done)
                        || result.todos_done.contains(&todo.id)
                    {
                        changed |= mark(todo, true);
                    }
                }
                changed
            }
            Event::PlanRejected { .. } => {
                let changed = !self.todos.is_empty();
                self.todos.clear();
                changed
            }
            Event::PhaseEntered {
                phase: Phase::Recon,
                ..
            } if self.pipeline_todos => self.todos.get_mut(1).is_some_and(|todo| mark(todo, true)),
            Event::PhaseEntered {
                phase: Phase::Done, ..
            } if self.pipeline_todos => self.todos.last_mut().is_some_and(|todo| mark(todo, true)),
            Event::PhaseEntered {
                phase: Phase::Impl,
                round,
                ..
            } if *round > 0 => {
                let mut changed = false;
                for todo in &mut self.todos {
                    let affected = todo
                        .task
                        .and_then(|id| self.tasks.get(id.index()))
                        .and_then(|t| t.slice)
                        .and_then(|s| self.slice_done.get(usize::from(s)))
                        .is_some_and(|&done| !done);
                    if affected {
                        changed |= mark(todo, false);
                    }
                }
                changed
            }
            _ => false,
        }
    }
}
