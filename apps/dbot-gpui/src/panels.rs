use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dbot_core::BackendKind;
use gpui::{Context, IntoElement, Window, div, prelude::*, px, rgb};

use crate::{
    ACCENT, BORDER, Dbot, MUTED, SURFACE, button,
    engine::{self, Operation, Reply},
    session::{add_unique, path_options},
};

impl Dbot {
    pub fn operation(
        &mut self,
        op: Operation,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
    ) {
        self.operation_with_result(op, cx, |v, r, cx| match r {
            Ok(r) => done(v, r, cx),
            Err(error) => v.error = Some(error),
        });
    }

    pub fn operation_with_result(
        &mut self,
        op: Operation,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<Reply, String>, &mut Context<Self>) + 'static,
    ) {
        self.error = None;
        let socket = self.socket.clone();
        let job = cx.background_spawn(async move { engine::act(&socket, op) });
        cx.spawn(async move |v, cx| {
            let result = job.await;
            let _ = v.update(cx, |v, cx| {
                done(v, result, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn pick_chat_files(&mut self, cx: &mut Context<Self>) {
        if !self.connected || self.sending || self.selection.is_none() {
            return;
        }
        let selected = self.selection;
        let picker = cx.prompt_for_paths(path_options(false));
        cx.spawn(async move |v, cx| {
            let result = picker.await;
            let _ = v.update(cx, |v, cx| {
                if v.selection != selected || v.sending {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => add_unique(&mut v.files, paths),
                    Ok(Err(err)) => v.error = Some(err.to_string()),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn schedule_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.usage_timer = None;
        if !(self.engine_panel && window.is_window_active()) {
            return;
        }
        let period = Duration::from_secs(dbotd::usage::CACHE_SECS);
        let delay = self
            .usage_at
            .map_or(Duration::ZERO, |at| period.saturating_sub(at.elapsed()));
        if delay.is_zero() {
            self.refresh_usage(false, cx);
        }
        let timer = cx
            .background_executor()
            .timer(if delay.is_zero() { period } else { delay });
        self.usage_timer = Some(cx.spawn_in(window, async move |v, cx| {
            timer.await;
            let _ = v.update_in(cx, |v, w, cx| v.schedule_usage(w, cx));
        }));
    }

    fn refresh_usage(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if !self.connected || self.usage_pending {
            return;
        }
        self.usage_at = Some(Instant::now());
        self.usage_pending = true;
        self.operation_with_result(Operation::Usage { refresh }, cx, |v, r, _| {
            v.usage_pending = false;
            match r {
                Ok(r) => v.usage = r.items,
                Err(e) => v.error = Some(e),
            }
        });
    }

    pub fn ensure_models(&mut self, cx: &mut Context<Self>) {
        if self.connected && self.models.is_empty() {
            self.operation(Operation::Models { refresh: false }, cx, |v, r, _| {
                v.models = r.models
            });
        }
    }

    /// Keeps the agent list a notice or reply does not carry.
    pub fn apply_reviewer(&mut self, pick: engine::Pick) {
        merge(&mut self.reviewer, pick);
    }

    pub fn apply_worker(&mut self, pick: engine::Pick) {
        merge(&mut self.worker_pick, pick);
    }

    /// Saves the reviewer (or the worker) in the engine's config; running tasks keep theirs.
    fn set_pick(&mut self, review: bool, agent: String, model: String, cx: &mut Context<Self>) {
        let op = if review {
            Operation::Reviewer { agent, model }
        } else {
            Operation::Worker { agent, model }
        };
        self.operation(op, cx, move |v, r, _| {
            if let Some(pick) = if review { r.reviewer } else { r.worker } {
                if review {
                    v.apply_reviewer(pick);
                } else {
                    v.apply_worker(pick);
                }
            }
        });
    }

    /// One agent/model setting: the current pair, an agent picker and a model picker.
    fn pick_row(
        &self,
        label: &'static str,
        ids: [&'static str; 2],
        r: &engine::Pick,
        review: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let models: Vec<String> = match r.agent.as_str() {
            "omp" => self.models.iter().map(|m| m.selector.clone()).collect(),
            "claude" => ["opus", "sonnet", "haiku"].map(String::from).to_vec(),
            _ => Vec::new(),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(label))
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "{} · {}",
                r.agent,
                if r.model.is_empty() {
                    "기본 모델"
                } else {
                    &r.model
                }
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(r.agents.iter().enumerate().map(|(i, agent)| {
                        let name = agent.clone();
                        button((ids[0], i), agent.clone())
                            .when(*agent == r.agent, |b| b.text_color(rgb(ACCENT)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.set_pick(review, name.clone(), String::new(), cx)
                            }))
                    })),
            )
            .when(!models.is_empty(), |p| {
                p.child(
                    div()
                        .id(ids[1])
                        .max_h(px(88.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(models.into_iter().enumerate().map(|(i, model)| {
                            let agent = r.agent.clone();
                            let chosen = model == r.model;
                            button((ids[1], i), model.clone())
                                .when(chosen, |b| b.text_color(rgb(ACCENT)))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.set_pick(review, agent.clone(), model.clone(), cx)
                                }))
                        })),
                )
            })
    }

    pub fn engine_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("engine-panel")
            .absolute()
            .bottom_4()
            .left_4()
            .w(px(380.))
            .max_h(px(575.))
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_md()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().text_lg().child("엔진 설정"))
                    .child(button("close-engine", "닫기").on_click(cx.listener(
                        |v, _, window, cx| {
                            v.engine_panel = false;
                            v.schedule_usage(window, cx);
                            cx.notify();
                        },
                    ))),
            )
            .child(div().text_color(rgb(MUTED)).child(format!(
                "{} · {}",
                if self.connected {
                    "연결됨"
                } else {
                    "연결 끊김"
                },
                match self.backend {
                    Some(BackendKind::Pty) => "PTY",
                    Some(BackendKind::Orca) => "Orca",
                    Some(BackendKind::Herdr) => "Herdr",
                    None => "대기",
                }
            )))
            .when(!self.connected, |p| {
                p.child(
                    button("start-engine", "엔진 시작").on_click(cx.listener(|v, _, _, cx| {
                        let socket = v.socket.clone();
                        let runtime = v.runtime.clone();
                        let job = cx.background_spawn(async move { runtime.ensure(&socket) });
                        cx.spawn(async move |v, cx| {
                            if let Err(error) = job.await {
                                let _ = v.update(cx, |v, cx| {
                                    v.error = Some(error);
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    })),
                )
            })
            .when_some(self.worker_pick.as_ref(), |p, r| {
                p.child(self.pick_row("워커", ["worker-agent", "worker-model"], r, false, cx))
            })
            .when_some(self.reviewer.as_ref(), |p, r| {
                p.child(self.pick_row("리뷰어", ["reviewer-agent", "reviewer-model"], r, true, cx))
            })
            .child(
                div().flex().justify_between().child("AI 사용량").child(
                    button(
                        "refresh-usage",
                        if self.usage_pending {
                            "불러오는 중…"
                        } else {
                            "새로 고침"
                        },
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.refresh_usage(true, cx))),
                ),
            )
            .when(!self.usage_pending && self.usage.is_empty(), |p| {
                p.child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("표시할 사용량이 없어요."),
                )
            })
            .children(self.usage.iter().map(|q| {
                let used = q.used.clamp(0., 100.);
                let reset = q.resets_at.and_then(|ms| {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|now| ms.saturating_sub(now.as_millis() as u64) / 60_000)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .child(format!("{} · {} · {used:.0}%", q.provider, q.label)),
                    )
                    .when_some(q.account.as_ref(), |p, account| {
                        p.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(account.clone()),
                        )
                    })
                    .child(
                        div().h(px(4.)).bg(rgb(BORDER)).child(
                            div()
                                .h_full()
                                .w(gpui::relative(used / 100.))
                                .bg(rgb(ACCENT)),
                        ),
                    )
                    .when_some(reset, |p, mins| {
                        p.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("{mins}분 후 초기화")),
                        )
                    })
            }))
    }
}

/// Stores `pick`, keeping the agent list a notice or reply does not carry.
fn merge(slot: &mut Option<engine::Pick>, mut pick: engine::Pick) {
    if pick.agents.is_empty() {
        pick.agents = slot.take().map(|p| p.agents).unwrap_or_default();
    }
    *slot = Some(pick);
}
