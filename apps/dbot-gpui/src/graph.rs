use std::{cell::RefCell, collections::HashMap};

use dbot_core::{MissionId, Phase, Role, TaskStatus};
use gpui::{
    Context, IntoElement, PathBuilder, ScrollHandle, canvas, div, point, prelude::*, px, rgb,
};

use crate::{
    ACCENT, BORDER, Dbot, MUTED, button,
    engine::Operation,
    mission::{MissionView, TaskView, status_label},
    phase_label,
};

const WIDTH: f32 = 151.;
const HEIGHT: f32 = 81.;
const COLUMN: f32 = 191.;
const ROW: f32 = 93.;

fn phase(task: &TaskView) -> Phase {
    match task.role {
        Role::Planner => Phase::Plan,
        Role::Recon => Phase::Recon,
        Role::Impl => Phase::Impl,
        Role::QaVerify | Role::QaReview | Role::QaUi => Phase::Qa,
    }
}

fn color(status: TaskStatus) -> u32 {
    match status {
        TaskStatus::Running => ACCENT,
        TaskStatus::Done => 0x65c492,
        TaskStatus::Failed | TaskStatus::Blocked => 0xf06a6a,
        TaskStatus::Stalled => 0xe6bc77,
        _ => MUTED,
    }
}

type Column<'a> = ((u8, Phase), Vec<&'a TaskView>);

#[derive(Default)]
pub struct Viewports(RefCell<HashMap<MissionId, (usize, ScrollHandle)>>);

impl Viewports {
    fn track(&self, mission: MissionId, columns: usize) -> ScrollHandle {
        let mut entries = self.0.borrow_mut();
        let (shown, scroll) = entries.entry(mission).or_default();
        if columns > *shown {
            // GPUI clamps this to the available width during prepaint.
            scroll.set_offset(point(-px(columns as f32 * COLUMN), scroll.offset().y));
        }
        *shown = columns;
        scroll.clone()
    }
}

pub fn render(
    m: &MissionView,
    archived: bool,
    views: &Viewports,
    cx: &mut Context<Dbot>,
) -> impl IntoElement {
    let mut columns: Vec<Column<'_>> = Vec::new();
    for task in &m.tasks {
        let key = (task.round, phase(task));
        if let Some((_, tasks)) = columns.last_mut().filter(|(k, _)| *k == key) {
            tasks.push(task);
        } else {
            columns.push((key, vec![task]));
        }
    }
    let tallest = columns
        .iter()
        .map(|(_, tasks)| tasks.len())
        .max()
        .unwrap_or(1);
    let x = |col: usize| col as f32 * COLUMN + 4.;
    let y = |count: usize, row: usize| 25. + ((tallest - count) as f32 / 2. + row as f32) * ROW;
    let mut edges = Vec::new();
    for (i, (_, tasks)) in columns.iter().enumerate() {
        if let Some((_, previous)) = i.checked_sub(1).and_then(|i| columns.get(i)) {
            let left = x(i - 1) + WIDTH;
            let right = x(i);
            let mid = (left + right) / 2.;
            for (row, t) in previous.iter().enumerate() {
                let at = y(previous.len(), row) + HEIGHT / 2.;
                edges.push(([left, at, mid, at], color(t.status)));
            }
            for (row, t) in tasks.iter().enumerate() {
                let at = y(tasks.len(), row) + HEIGHT / 2.;
                edges.push(([mid, at, right, at], color(t.status)));
            }
            let longest = tasks.len().max(previous.len());
            edges.push((
                [
                    mid,
                    y(longest, 0) + HEIGHT / 2.,
                    mid,
                    y(longest, longest - 1) + HEIGHT / 2.,
                ],
                MUTED,
            ));
        }
        for (row, task) in tasks.iter().enumerate() {
            let Some(slice) = task.slice.and_then(|s| m.slices.get(usize::from(s))) else {
                continue;
            };
            for dependency in &slice.deps {
                if let Some(source) = tasks
                    .iter()
                    .rposition(|t| t.slice == Some(*dependency) && t.status != TaskStatus::Retried)
                {
                    let edge = x(i) + WIDTH;
                    let from = y(tasks.len(), source) + HEIGHT - 15.;
                    let to = y(tasks.len(), row) + 15.;
                    edges.extend([
                        ([edge, from, edge + 12., from], ACCENT),
                        ([edge + 12., from, edge + 12., to], ACCENT),
                        ([edge + 12., to, edge, to], ACCENT),
                    ]);
                }
            }
        }
    }
    div()
        .id("worker-graph")
        .min_h(px(122.))
        .max_h(px(360.))
        .overflow_scroll()
        .track_scroll(&views.track(m.id, columns.len()))
        .child(
            div()
                .relative()
                .h(px(27. + tallest as f32 * ROW))
                .w(px((columns.len().max(1)) as f32 * COLUMN))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            for ([x1, y1, x2, y2], color) in edges {
                                let mut path = PathBuilder::stroke(px(1.));
                                path.move_to(bounds.origin + point(px(x1), px(y1)));
                                path.line_to(bounds.origin + point(px(x2), px(y2)));
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, rgb(color));
                                }
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .children(columns.into_iter().enumerate().flat_map(
                    |(i, ((round, phase), tasks))| {
                        let count = tasks.len();
                        std::iter::once(
                            div()
                                .absolute()
                                .left(px(x(i)))
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(format!("{} · {round}", phase_label(phase)))
                                .into_any_element(),
                        )
                        .chain(
                            tasks
                                .into_iter()
                                .enumerate()
                                .map(|(row, t)| {
                                    let task = t.id;
                                    div()
                                        .absolute()
                                        .left(px(x(i)))
                                        .top(px(y(count, row)))
                                        .h(px(HEIGHT))
                                        .w(px(WIDTH))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .p_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .child(
                                            button(("task", task.0 as usize), m.task_label(t))
                                                .truncate()
                                                .on_click(cx.listener(move |v, _, w, cx| {
                                                    v.show_worker(task, w, cx)
                                                })),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(rgb(color(t.status)))
                                                .child(if t.ask.is_some() {
                                                    "질문 대기"
                                                } else {
                                                    status_label(t.status)
                                                }),
                                        )
                                        .when(
                                            !archived
                                                && matches!(
                                                    t.status,
                                                    TaskStatus::Stalled
                                                        | TaskStatus::Blocked
                                                        | TaskStatus::Failed
                                                ),
                                            |p| {
                                                p.child(
                                                    div()
                                                        .id(("retry", task.0 as usize))
                                                        .text_xs()
                                                        .cursor_pointer()
                                                        .text_color(rgb(ACCENT))
                                                        .child("재시도")
                                                        .on_click(cx.listener(
                                                            move |v, _, _, cx| {
                                                                v.operation(
                                                                    Operation::Retry {
                                                                        task,
                                                                        agent: None,
                                                                        model: None,
                                                                    },
                                                                    cx,
                                                                    |_, _, _| {},
                                                                )
                                                            },
                                                        )),
                                                )
                                            },
                                        )
                                        .when(!archived && t.usage_limit.is_some(), |p| {
                                            let limit = t.usage_limit.as_ref().unwrap();
                                            p.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(ACCENT))
                                                    .child("모델 바꿔 재시도"),
                                            )
                                            .children(
                                                limit.alternatives.iter().enumerate().map(
                                                    |(i, a)| {
                                                        let (agent, model) = (
                                                            a.agent.to_string(),
                                                            a.model.to_string(),
                                                        );
                                                        let model =
                                                            (!model.is_empty()).then_some(model);
                                                        div()
                                                            .id(("alt", task.0 as usize * 16 + i))
                                                            .text_xs()
                                                            .cursor_pointer()
                                                            .text_color(rgb(ACCENT))
                                                            .child(format!(
                                                                "{} {} · {:.0}%",
                                                                a.agent, a.model, a.used
                                                            ))
                                                            .on_click(cx.listener(
                                                                move |v, _, _, cx| {
                                                                    v.operation(
                                                                        Operation::Retry {
                                                                            task,
                                                                            agent: Some(
                                                                                agent.clone(),
                                                                            ),
                                                                            model: model.clone(),
                                                                        },
                                                                        cx,
                                                                        |_, _, _| {},
                                                                    )
                                                                },
                                                            ))
                                                    },
                                                ),
                                            )
                                        })
                                        .into_any_element()
                                })
                                .collect::<Vec<_>>(),
                        )
                    },
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_columns_follow_without_losing_manual_scroll_on_refresh_or_switch() {
        let views = Viewports::default();
        let first = MissionId(0);
        let second = MissionId(1);
        let graph = views.track(first, 2);
        let manual = point(px(-42.), px(-5.));
        graph.set_offset(manual);

        views.track(second, 3);
        assert_eq!(views.track(first, 2).offset(), manual);
        assert_eq!(
            views.track(first, 3).offset(),
            point(px(-3. * COLUMN), manual.y)
        );
    }
}
