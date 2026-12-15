use std::io::Read;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use dbot_core::{BackendKind, MissionId, MissionKind, Phase, Role, SessionId, TaskId, TaskStatus};
use gpui::{
    Context, Entity, ExternalPaths, Focusable, SharedString, Window, div, prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputEvent, InputState};
use tempfile::TempPath;

use crate::{
    ACCENT, BORDER, CARD, Dbot, MUTED, SURFACE, button,
    engine::Operation,
    mission::{MissionView, TaskView, age_label, status_label},
    phase_label,
    session::{add_unique, basename, path_options},
};

/// Final phase label; a cancelled mission reads as 취소됨 instead of its 중단 phase.
fn outcome(m: &MissionView) -> &'static str {
    if m.cancelled {
        "취소됨"
    } else {
        phase_label(m.phase)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Output,
    Prompt,
    Result,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Output, Self::Prompt, Self::Result];
    fn label(self) -> &'static str {
        match self {
            Self::Output => "출력",
            Self::Prompt => "프롬프트",
            Self::Result => "결과",
        }
    }
}

pub struct Worker {
    pub task: TaskId,
    tab: Tab,
    content: SharedString,
    loading: bool,
    answer: Entity<InputState>,
    pub inbox: Entity<InputState>,
    files: Vec<PathBuf>,
    pub image: Option<TempPath>,
    pub focus: gpui::FocusHandle,
    pub sending: bool,
}

impl Dbot {
    pub fn task(&self, id: TaskId) -> Option<(&MissionView, &TaskView)> {
        let m = self.mission(id.mission())?;
        Some((m, m.tasks.iter().find(|t| t.id == id)?))
    }

    /// Looks in the active list first, then in the archived history.
    pub fn mission(&self, id: MissionId) -> Option<&MissionView> {
        self.missions
            .iter()
            .chain(&self.history)
            .find(|m| m.id == id)
    }

    pub fn is_archived(&self, id: MissionId) -> bool {
        self.history.iter().any(|m| m.id == id)
    }

    pub fn show_worker(&mut self, id: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.new(|cx| InputState::new(window, cx).placeholder("워커 질문에 답변"));
        let inbox = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(1, 3)
                .placeholder("워커 받은편지함")
        });
        cx.subscribe_in(&answer, window, |v, _, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                v.answer_worker(window, cx);
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus);
        self.worker = Some(Worker {
            task: id,
            tab: Tab::Output,
            content: "".into(),
            loading: false,
            answer,
            inbox,
            files: Vec::new(),
            image: None,
            focus,
            sending: false,
        });
        self.refresh_worker(None, cx);
        cx.notify();
    }

    pub fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.worker
            && w.tab != tab
        {
            w.tab = tab;
            w.content = "".into();
            w.loading = false;
            self.refresh_worker(None, cx);
            cx.notify();
        }
    }

    pub fn arrow_tab(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(w) = &self.worker else {
            return false;
        };
        if !w.focus.is_focused(window) {
            return false;
        }
        let i = w.tab as usize;
        self.select_tab(Tab::ALL[(i + if forward { 1 } else { 2 }) % 3], cx);
        true
    }

    pub fn worker_paste_focused(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.worker.as_ref().is_some_and(|w| {
            !w.sending
                && w.inbox.read(cx).focus_handle(cx).is_focused(window)
                && self
                    .task(w.task)
                    .is_some_and(|(_, t)| t.status == TaskStatus::Running)
        })
    }

    pub fn refresh_worker(&mut self, activity: Option<SessionId>, cx: &mut Context<Self>) {
        let Some(w) = &self.worker else {
            return;
        };
        if w.loading || !self.connected {
            return;
        }
        let id = w.task;
        let tab = w.tab;
        let Some((_, t)) = self.task(id) else {
            return;
        };
        let session = t.session;
        if activity.is_some() && (activity != session || tab != Tab::Output) {
            return;
        }
        if tab == Tab::Result
            || (tab == Tab::Output && (session.is_none() || t.backend == Some(BackendKind::Orca)))
        {
            return;
        }
        let socket = self.socket.clone();
        let path = self.paths.task_dir(id.mission(), id).join("prompt.md");
        if let Some(w) = &mut self.worker {
            w.loading = true;
        }
        let job = cx.background_spawn(async move {
            if tab == Tab::Prompt {
                let mut text = String::new();
                std::fs::File::open(path)
                    .and_then(|f| f.take(256 * 1024).read_to_string(&mut text))
                    .map_err(|e| e.to_string())?;
                Ok(text)
            } else if let Some(session) = session {
                let reply = crate::engine::act(&socket, Operation::Tail { session })?;
                let bytes = reply
                    .bytes
                    .and_then(|s| dbotd::ipc::b64_decode(&s))
                    .ok_or("출력을 해석할 수 없습니다")?;
                Ok(plain_text(&String::from_utf8_lossy(&bytes)))
            } else {
                Ok(String::new())
            }
        });
        cx.spawn(async move |v, cx| {
            let content = job.await.unwrap_or_else(|e| e);
            let _ = v.update(cx, |v, cx| {
                if let Some(w) = &mut v.worker
                    && w.task == id
                    && w.tab == tab
                {
                    w.loading = false;
                    w.content = content.into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn answer_worker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &self.worker else {
            return;
        };
        let task = w.task;
        let text = w.answer.read(cx).value();
        if text.trim().is_empty() {
            return;
        }
        w.answer.update(cx, |p, cx| p.set_value("", window, cx));
        self.operation(Operation::Answer { task, text }, cx, |_, _, _| {});
    }

    fn pick_worker_files(&mut self, cx: &mut Context<Self>) {
        let task = self.worker.as_ref().map(|w| w.task);
        let picker = cx.prompt_for_paths(path_options(false));
        cx.spawn(async move |v, cx| {
            let r = picker.await;
            let _ = v.update(cx, |v, cx| {
                if let Some(w) = &mut v.worker
                    && Some(w.task) == task
                    && !w.sending
                {
                    match r {
                        Ok(Ok(Some(paths))) => add_unique(&mut w.files, paths),
                        Ok(Err(err)) => v.error = Some(err.to_string()),
                        _ => {}
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send_worker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.worker else {
            return;
        };
        let text = w.inbox.read(cx).value();
        if w.sending || (text.trim().is_empty() && w.files.is_empty() && w.image.is_none()) {
            return;
        }
        let task = w.task;
        let mut files = w.files.clone();
        let image = w.image.take();
        if let Some(image) = &image {
            files.push(image.to_path_buf());
        }
        w.sending = true;
        let socket = self.socket.clone();
        let job = cx.background_spawn(async move {
            (
                crate::engine::act(&socket, Operation::Send { task, text, files }),
                image,
            )
        });
        cx.spawn_in(window, async move |v, cx| {
            let (r, image) = job.await;
            let _ = v.update_in(cx, |v, window, cx| {
                if let Some(w) = &mut v.worker
                    && w.task == task
                {
                    w.sending = false;
                    match r {
                        Ok(_) => {
                            w.files.clear();
                            w.inbox.update(cx, |p, cx| p.set_value("", window, cx));
                        }
                        Err(err) => {
                            w.image = image;
                            v.error = Some(err);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn worker_panel(
        &self,
        w: &Worker,
        m: &MissionView,
        t: &TaskView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let archived = self.is_archived(m.id);
        let running = t.status == TaskStatus::Running && self.connected && !archived;
        div()
            .id("worker-panel")
            .track_focus(&w.focus)
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(440.))
            .flex()
            .flex_col()
            .p_4()
            .gap_3()
            .border_l_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().text_lg().child(m.task_label(t)))
                    .child(
                        button("close-worker", "닫기").on_click(cx.listener(|v, _, _, cx| {
                            v.worker = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "#{} · {} · 라운드 {}",
                t.id.index(),
                status_label(t.status),
                t.round
            )))
            .when_some(t.terminal.as_ref(), |p, terminal| {
                p.child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(format!("hc attach {terminal}")),
                )
            })
            .when(
                matches!(t.status, TaskStatus::Stalled | TaskStatus::Retried),
                |p| {
                    p.when_some(t.reason.as_ref(), |p, reason| {
                        p.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(reason.to_string()),
                        )
                    })
                },
            )
            .when_some(t.ask.as_deref().filter(|_| !archived), |p, q| {
                p.child(
                    div()
                        .p_2()
                        .bg(rgb(CARD))
                        .child(q.to_owned())
                        .child(Input::new(&w.answer))
                        .child(
                            button("answer", "답변 보내기").on_click(
                                cx.listener(|v, _, window, cx| v.answer_worker(window, cx)),
                            ),
                        ),
                )
            })
            .when(running, |p| {
                p.child(
                    div()
                        .id("worker-inbox")
                        .p_2()
                        .bg(rgb(CARD))
                        .on_drop(cx.listener(|v, paths: &ExternalPaths, _, cx| {
                            if let Some(w) = &mut v.worker
                                && !w.sending
                            {
                                add_unique(&mut w.files, paths.paths().iter().cloned());
                                cx.notify();
                            }
                        }))
                        .child(Input::new(&w.inbox).disabled(w.sending))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .children(w.files.iter().enumerate().map(|(i, p)| {
                                    button(("remove-worker-file", i), format!("{} ×", basename(p)))
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            if let Some(w) = &mut v.worker
                                                && !w.sending
                                            {
                                                w.files.remove(i);
                                                cx.notify();
                                            }
                                        }))
                                }))
                                .when(w.image.is_some(), |p| {
                                    p.child(
                                        button("remove-worker-image", "클립보드 이미지 ×")
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                if let Some(w) = &mut v.worker {
                                                    w.image = None;
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    button("worker-files", "파일 첨부").on_click(
                                        cx.listener(|v, _, _, cx| v.pick_worker_files(cx)),
                                    ),
                                )
                                .child(button("worker-send", "보내기").on_click(
                                    cx.listener(|v, _, window, cx| v.send_worker(window, cx)),
                                )),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(Tab::ALL.into_iter().map(|tab| {
                        button(tab.label(), tab.label())
                            .when(w.tab == tab, |b| b.text_color(rgb(ACCENT)))
                            .on_click(cx.listener(move |v, _, window, cx| {
                                if let Some(w) = &v.worker {
                                    window.focus(&w.focus);
                                }
                                v.select_tab(tab, cx);
                            }))
                    })),
            )
            .child(
                div()
                    .id("worker-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(match w.tab {
                        Tab::Output if t.backend == Some(BackendKind::Orca) => div()
                            .child("이 워커의 출력은 Orca 터미널에 있습니다.")
                            .when_some(t.session, |p, session| {
                                p.child(button("open-orca", "Orca에서 열기").on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        v.operation(Operation::Open { session }, cx, |_, _, _| {})
                                    },
                                )))
                            }),
                        Tab::Output | Tab::Prompt => {
                            div().text_sm().child(if w.content.is_empty() {
                                if w.loading {
                                    "불러오는 중…".into()
                                } else {
                                    "아직 표시할 내용이 없어요.".into()
                                }
                            } else {
                                w.content.clone()
                            })
                        }
                        Tab::Result => div()
                            .text_sm()
                            .when_some(t.result.as_ref(), |p, r| {
                                p.child(
                                    serde_json::to_string_pretty(r)
                                        .unwrap_or_else(|e| e.to_string()),
                                )
                                .children(r.files.iter().map(|file| {
                                    crate::media::file_link(
                                        crate::media::FileOrigin::Task(
                                            self.paths.task_dir(m.id, t.id),
                                        ),
                                        PathBuf::from(file.as_ref()),
                                        cx,
                                    )
                                }))
                            })
                            .when(t.result.is_none(), |p| {
                                p.child("아직 result.json이 없어요.")
                            }),
                    }),
            )
    }

    pub fn flow(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .selected_mission
            .and_then(|id| self.mission(id).filter(|m| m.workspace == self.selection));
        let visible = |m: &&MissionView| {
            m.workspace == self.selection
                && (self.selection.is_some() || m.kind == MissionKind::Solo)
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let history: Vec<_> = self.history.iter().filter(visible).collect();
        div()
            .flex()
            .flex_col()
            .w(px(385.))
            .flex_shrink_0()
            .gap_3()
            .p_4()
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(div().flex().justify_between().child("미션").child(
                button("collapse-flow", "그래프 접기").on_click(cx.listener(|v, _, _, cx| {
                    v.graph = false;
                    cx.notify();
                })),
            ))
            .when(!self.sessions.is_empty(), |p| {
                p.child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .children(self.sessions.iter().map(|s| {
                            let runs = self
                                .missions
                                .iter()
                                .filter(|m| {
                                    m.origin.as_deref() == Some(&*s.id)
                                        && !m.cancelled
                                        && !m.phase.is_terminal()
                                })
                                .count();
                            div().child(format!(
                                "dbot 모드 · {} {} · 진행 {runs}건 · {}",
                                s.harness,
                                s.id.get(..8).unwrap_or(&s.id),
                                s.cwd
                            ))
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children([("진행", false), ("기록", true)].map(|(label, show)| {
                        button(label, label)
                            .when(self.show_history == show, |b| b.text_color(rgb(ACCENT)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.show_history != show {
                                    v.show_history = show;
                                    v.selected_mission = None;
                                    v.worker = None;
                                    v.confirm_cancel = false;
                                    v.rejecting = false;
                                    cx.notify();
                                }
                            }))
                    })),
            )
            .child(
                div()
                    .id("missions")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(!self.show_history, |p| {
                        p.children(self.missions.iter().rev().filter(visible).map(|m| {
                            let id = m.id;
                            div()
                                .flex()
                                .gap_2()
                                .mb_2()
                                .child(self.mission_row(
                                    id,
                                    format!(
                                        "{} #{id} · {} · {}{}",
                                        if m.kind == MissionKind::Solo {
                                            "단독 실행"
                                        } else {
                                            "미션"
                                        },
                                        outcome(m),
                                        m.title,
                                        self.origin_label(m)
                                    ),
                                    cx,
                                ))
                                .when(m.is_finished(), |row| {
                                    row.child(
                                        button(("remove-mission", id.0 as usize), "삭제").on_click(
                                            cx.listener(move |v, _, _, cx| {
                                                v.operation(
                                                    Operation::Remove { missions: vec![id] },
                                                    cx,
                                                    |_, _, _| {},
                                                )
                                            }),
                                        ),
                                    )
                                })
                        }))
                    })
                    .when(self.show_history && history.is_empty(), |p| {
                        p.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("기록이 없어요."),
                        )
                    })
                    .when(self.show_history, |p| {
                        p.children(history.iter().map(|m| {
                            let done = m.todos.iter().filter(|t| t.done).count();
                            let age = m.finished.map_or_else(
                                || "-".to_owned(),
                                |finished| age_label(now, finished),
                            );
                            div().mb_2().child(self.mission_row(
                                m.id,
                                format!(
                                    "#{} · {}\n{} · {age} · {done}/{}",
                                    m.id,
                                    m.title,
                                    outcome(m),
                                    m.todos.len()
                                ),
                                cx,
                            ))
                        }))
                    })
                    .when_some(current, |pane, m| {
                        pane.child(self.detail(m, self.is_archived(m.id), cx))
                    }),
            )
    }

    /// ` · from omp:01a27901` for a mission started from a dbot-mode session.
    fn origin_label(&self, m: &MissionView) -> String {
        let Some(id) = m.origin.as_deref() else {
            return String::new();
        };
        let harness = self
            .sessions
            .iter()
            .find(|s| &*s.id == id)
            .map_or("session", |s| &*s.harness);
        format!(" · {harness}:{}에서 시작", id.get(..8).unwrap_or(id))
    }

    fn mission_row(
        &self,
        id: MissionId,
        label: String,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button(("mission", id.0 as usize), label)
            .flex_1()
            .min_w_0()
            .when(self.selected_mission == Some(id), |b| {
                b.text_color(rgb(ACCENT))
            })
            .on_click(cx.listener(move |v, _, _, cx| {
                v.selected_mission = Some(id);
                v.worker = None;
                v.confirm_cancel = false;
                cx.notify();
            }))
    }

    fn detail(&self, m: &MissionView, archived: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let id = m.id;
        let done = m
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Done)
            .count();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .bg(rgb(CARD))
            .child(div().text_lg().child(m.title.clone()))
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "{} · {done}/{} 완료{}",
                m.cwd,
                m.tasks.len(),
                if m.ui_change { " · UI 변경" } else { "" }
            )))
            .when(m.kind == MissionKind::Full, |d| {
                d.child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            Phase::Plan,
                            Phase::PlanReview,
                            Phase::Recon,
                            Phase::Impl,
                            Phase::Qa,
                            Phase::Done,
                        ]
                        .map(|phase| {
                            div()
                                .text_sm()
                                .text_color(rgb(if phase == m.phase { ACCENT } else { MUTED }))
                                .child(phase_label(phase))
                        }),
                    ),
                )
            })
            .when(m.phase == Phase::PlanReview && !archived, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when_some(
                            m.tasks
                                .iter()
                                .rev()
                                .find(|t| t.role == Role::Planner)
                                .and_then(|t| t.result.as_ref()),
                            |p, r| p.child(r.summary.to_string()),
                        )
                        .children(
                            m.slices.iter().map(|s| {
                                div().child(format!("{} · {}", s.name, s.files.join(", ")))
                            }),
                        )
                        .when(self.rejecting, |p| p.child(Input::new(&self.reason)))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(button("approve", "계획 승인").on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        v.operation(
                                            Operation::Approve { mission: id },
                                            cx,
                                            |_, _, _| {},
                                        )
                                    },
                                )))
                                .child(
                                    button(
                                        "reject",
                                        if self.rejecting {
                                            "반려 확인"
                                        } else {
                                            "반려"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        move |v, _, _, cx| {
                                            if v.rejecting {
                                                let reason =
                                                    v.reason.read(cx).value().trim().to_owned();
                                                v.rejecting = false;
                                                v.operation(
                                                    Operation::Reject {
                                                        mission: id,
                                                        reason,
                                                    },
                                                    cx,
                                                    |_, _, _| {},
                                                );
                                            } else {
                                                v.rejecting = true;
                                                cx.notify();
                                            }
                                        },
                                    )),
                                ),
                        ),
                )
            })
            .when(!m.phase.is_terminal() && !archived, |d| {
                d.child(
                    button(
                        "cancel",
                        if self.confirm_cancel {
                            "확인: 워커 멈추기"
                        } else {
                            "취소"
                        },
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.confirm_cancel {
                            v.confirm_cancel = false;
                            v.operation(Operation::Cancel { mission: id }, cx, |_, _, _| {});
                        } else {
                            v.confirm_cancel = true;
                            cx.notify();
                        }
                    })),
                )
            })
            .when(m.cancelled, |d| d.child("취소된 미션"))
            .child(self.checklist(m))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(format!("워커 그래프 · 라운드 {}", m.round)),
            )
            .child(crate::graph::render(m, archived, &self.graph_views, cx))
    }

    fn checklist(&self, m: &MissionView) -> impl IntoElement {
        let checked = m.todos.iter().filter(|todo| todo.done).count();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .child(format!("체크리스트 · {checked}/{}", m.todos.len())),
            )
            .when(m.todos.is_empty(), |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("계획이 준비되면 표시됩니다."),
                )
            })
            .child(
                div()
                    .id(("mission-todos", m.id.0 as usize))
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .children(m.todos.iter().map(|todo| {
                        div()
                            .text_sm()
                            .text_color(rgb(if todo.done { MUTED } else { crate::TEXT }))
                            .child(format!(
                                "{} {}",
                                if todo.done { "✓" } else { "□" },
                                todo.text
                            ))
                    })),
            )
    }
}

fn plain_text(text: &str) -> String {
    let mut chars = text.chars();
    let mut output = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let mut escape = false;
                    for c in chars.by_ref() {
                        if c == '\x07' || (escape && c == '\\') {
                            break;
                        }
                        escape = c == '\x1b';
                    }
                }
                _ => {}
            }
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            output.push(c);
        }
    }
    output
}
