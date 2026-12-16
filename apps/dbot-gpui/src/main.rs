mod engine;
mod flow;
mod graph;
mod media;
mod mission;
mod panels;
mod runtime;
mod session;
mod skill;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use dbot_core::{BackendKind, MissionId, Phase, WsId};
use dbotd::paths::Paths;
use gpui::{
    App, Application, Bounds, ClipboardEntry, Context, Entity, EntityInputHandler, Focusable,
    ImageFormat, Render, ScrollHandle, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::{
    Root, Theme, ThemeMode,
    input::{Input, InputState},
};
use tempfile::TempPath;

use engine::{ChatMessage, Frame, Notice, Operation, WorkspaceView};
use mission::MissionView;

const BG: u32 = 0x0b0d12;
const SURFACE: u32 = 0x11141b;
const CARD: u32 = 0x171b24;
const BORDER: u32 = 0x242a38;
const TEXT: u32 = 0xe7eaf1;
const MUTED: u32 = 0x8d95a8;
const ACCENT: u32 = 0x7c9cff;

struct Dbot {
    socket: PathBuf,
    workspaces: Vec<WorkspaceView>,
    paths: Paths,
    runtime: runtime::Runtime,
    backend: Option<BackendKind>,
    engine_panel: bool,
    skill: skill::Panel,
    form: Option<session::Form>,
    form_busy: bool,
    models: Vec<engine::Model>,
    reviewer: Option<engine::Pick>,
    worker_pick: Option<engine::Pick>,
    usage: Vec<engine::Quota>,
    usage_pending: bool,
    usage_at: Option<Instant>,
    usage_timer: Option<gpui::Task<()>>,
    standalone: bool,
    graph: bool,
    graph_views: graph::Viewports,
    selected_mission: Option<MissionId>,
    confirm_cancel: bool,
    rejecting: bool,
    reason: Entity<InputState>,
    worker: Option<flow::Worker>,
    files: Vec<PathBuf>,
    missions: Vec<MissionView>,
    history: Vec<MissionView>,
    sessions: Vec<engine::SessionView>,
    show_history: bool,
    selection: Option<WsId>,
    chat: Vec<ChatMessage>,
    history_request: u64,
    scroll: ScrollHandle,
    input: Entity<InputState>,
    _paste_events: Subscription,
    attachment: Option<TempPath>,
    connected: bool,
    sending: bool,
    error: Option<String>,
}

impl Dbot {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = Paths::from_env();
        let socket = paths.socket.clone();
        let runtime = runtime::Runtime::default();
        let updates = engine::subscribe(paths.clone(), runtime.clone());
        cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |view, cx| view.update(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(1, 5)
                .placeholder("BOT에게 지시하기")
        });
        let reason = cx.new(|cx| InputState::new(window, cx).placeholder("계획을 반려하는 이유"));
        cx.observe_window_activation(window, |view, window, cx| view.schedule_usage(window, cx))
            .detach();
        let focus = input.read(cx).focus_handle(cx);
        let owner = cx.weak_entity();
        let paste_events = cx.intercept_keystrokes(move |event, window, cx| {
            let key = &event.keystroke;
            let _ = owner.update(cx, |view, cx| {
                if key.key == "enter"
                    && (key.modifiers.number_of_modifiers() == 0
                        || key.modifiers.shift && key.modifiers.number_of_modifiers() == 1)
                    && focus.is_focused(window)
                {
                    if !view.connected || view.sending || view.selection.is_none() {
                        return;
                    }
                    let shift = key.modifiers.shift;
                    let handled = view.input.update(cx, |input, cx| {
                        if input.marked_text_range(window, cx).is_some() {
                            return false;
                        }
                        if shift {
                            input.replace_text_in_range(None, "\n", window, cx);
                        }
                        true
                    });
                    if handled {
                        cx.stop_propagation();
                        if !shift {
                            view.send(window, cx);
                        }
                    }
                    return;
                }
                if key.key == "v"
                    && key.modifiers.control
                    && key.modifiers.number_of_modifiers() == 1
                {
                    if view.worker_paste_focused(window, cx) {
                        if let Some(path) = view.paste_image(cx)
                            && let Some(w) = &mut view.worker
                        {
                            w.image = Some(path);
                        }
                    } else if focus.is_focused(window)
                        && view.connected
                        && view.selection.is_some()
                        && !view.sending
                        && let Some(path) = view.paste_image(cx)
                    {
                        view.attachment = Some(path);
                    }
                }
                if key.modifiers.number_of_modifiers() == 0 {
                    if key.key == "escape"
                        && (view.confirm_cancel
                            || view.rejecting
                            || view.worker.is_some()
                            || view.form.is_some()
                            || view.engine_panel
                            || view.skill.open)
                    {
                        if view.confirm_cancel || view.rejecting {
                            view.confirm_cancel = false;
                            view.rejecting = false;
                        } else if view.skill.open {
                            view.toggle_skill_panel(cx);
                        } else if view.form.take().is_none() && view.worker.take().is_none() {
                            view.engine_panel = false;
                            view.schedule_usage(window, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    } else if matches!(key.key.as_str(), "left" | "right")
                        && view.arrow_tab(key.key == "right", window, cx)
                    {
                        cx.stop_propagation();
                    }
                }
            });
        });
        Self {
            socket,
            paths,
            runtime,
            backend: None,
            engine_panel: false,
            skill: skill::Panel::default(),
            form: None,
            form_busy: false,
            models: Vec::new(),
            reviewer: None,
            worker_pick: None,
            usage: Vec::new(),
            usage_pending: false,
            usage_at: None,
            usage_timer: None,
            standalone: false,
            graph: true,
            graph_views: graph::Viewports::default(),
            selected_mission: None,
            confirm_cancel: false,
            rejecting: false,
            reason,
            worker: None,
            files: Vec::new(),
            workspaces: Vec::new(),
            missions: Vec::new(),
            history: Vec::new(),
            sessions: Vec::new(),
            show_history: false,
            selection: None,
            chat: Vec::new(),
            history_request: 0,
            scroll: ScrollHandle::new(),
            input,
            _paste_events: paste_events,
            attachment: None,
            connected: false,
            sending: false,
            error: None,
        }
    }

    fn update(&mut self, update: Result<Frame, String>, cx: &mut Context<Self>) {
        match update {
            Ok(Frame::Snapshot(snapshot)) => {
                self.workspaces = snapshot.workspaces;
                self.missions = snapshot.missions;
                self.history = snapshot.history;
                self.sessions = snapshot.sessions;
                self.reviewer = snapshot.reviewer;
                self.worker_pick = snapshot.worker;
                self.backend = Some(snapshot.backend);
                self.connected = true;
                self.error = None;
                let selection = self.selection.filter(|&id| self.workspace(id).is_some());
                self.select(
                    if self.standalone {
                        None
                    } else {
                        selection.or_else(|| self.workspaces.first().map(|w| w.config.id))
                    },
                    cx,
                );
            }
            Ok(Frame::Mission(envelope)) => {
                let id = envelope.mission;
                let created = matches!(&envelope.event, dbot_core::Event::MissionCreated { .. });
                if !mission::apply(&mut self.missions, &mut self.history, envelope) {
                    return;
                }
                if created
                    && self.missions.iter().any(|m| {
                        m.id == id
                            && m.workspace == self.selection
                            && (self.selection.is_some()
                                || self.standalone && m.kind == dbot_core::MissionKind::Solo)
                    })
                    && !self.show_history
                    && self.selected_mission.is_none_or(|id| {
                        !self
                            .missions
                            .iter()
                            .any(|m| m.id == id && !m.phase.is_terminal())
                    })
                {
                    self.selected_mission = Some(id);
                    self.worker = None;
                }
                self.refresh_worker(None, cx);
            }
            Ok(Frame::Activity(activity)) => {
                self.refresh_worker(Some(activity.activity), cx);
                return;
            }
            Ok(Frame::Notice(Notice::WorkspaceChanged { workspace })) => {
                let id = workspace.config.id;
                self.upsert(workspace);
                if self.selection.is_none() && !self.standalone {
                    self.select(Some(id), cx);
                }
            }
            Ok(Frame::Notice(Notice::WorkspaceDeleted { id })) => {
                self.workspaces.retain(|w| w.config.id != id);
                if self.selection == Some(id) {
                    self.select(self.workspaces.first().map(|w| w.config.id), cx);
                }
            }
            Ok(Frame::Notice(Notice::LeadBusy {
                workspace,
                busy,
                queued,
            })) => {
                if let Some(w) = self
                    .workspaces
                    .iter_mut()
                    .find(|w| w.config.id == workspace)
                {
                    w.busy = busy;
                    w.queued = queued;
                }
            }
            Ok(Frame::Notice(Notice::Chat { workspace, msg }))
                if Some(workspace) == self.selection =>
            {
                let stick = self.scroll.max_offset().height + self.scroll.offset().y < px(80.);
                self.chat.push(msg);
                trim_history(&mut self.chat);
                if stick {
                    self.scroll.scroll_to_bottom();
                }
            }
            Ok(Frame::Notice(Notice::Sessions { sessions })) => self.sessions = sessions,
            Ok(Frame::Notice(Notice::Reviewer { reviewer })) => self.apply_reviewer(reviewer),
            Ok(Frame::Notice(Notice::Worker { worker })) => self.apply_worker(worker),
            Ok(Frame::Notice(Notice::MissionDeleted { id })) => {
                mission::delete(&mut self.history, id);
                if self.selected_mission == Some(id) {
                    self.selected_mission = None;
                }
                if self.worker.as_ref().is_some_and(|w| w.task.mission() == id) {
                    self.worker = None;
                }
            }
            Ok(Frame::Notice(Notice::Chat { .. })) => return,
            Err(error) => {
                self.connected = false;
                self.error = Some(error);
            }
        }
        cx.notify();
    }

    fn workspace(&self, id: WsId) -> Option<&WorkspaceView> {
        self.workspaces.iter().find(|w| w.config.id == id)
    }

    fn upsert(&mut self, workspace: WorkspaceView) {
        if let Some(old) = self
            .workspaces
            .iter_mut()
            .find(|w| w.config.id == workspace.config.id)
        {
            *old = workspace;
        } else {
            self.workspaces.push(workspace);
        }
    }

    fn select(&mut self, workspace: Option<WsId>, cx: &mut Context<Self>) {
        if workspace.is_some() {
            self.standalone = false;
        }
        if self.selection != workspace {
            self.attachment = None;
            self.files.clear();
            self.worker = None;
            self.selected_mission = None;
            self.confirm_cancel = false;
            self.rejecting = false;
        }
        self.selection = workspace;
        self.chat.clear();
        self.history_request += 1;
        let generation = self.history_request;
        cx.notify();
        let Some(workspace) = workspace else { return };
        let socket = self.socket.clone();
        let fetch = cx.background_spawn(async move { engine::history(&socket, workspace) });
        cx.spawn(async move |view, cx| {
            let history = fetch.await;
            let _ = view.update(cx, |view, cx| {
                if view.history_request == generation {
                    match history {
                        Ok(mut history) => {
                            // Live messages already included in the reply must not appear twice.
                            let overlap = (0..=history.len().min(view.chat.len()))
                                .rev()
                                .find(|&n| history.ends_with(&view.chat[..n]))
                                .unwrap_or(0);
                            history.extend(view.chat.drain(overlap..));
                            trim_history(&mut history);
                            view.chat = history;
                            view.scroll.scroll_to_bottom();
                        }
                        Err(error) => view.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn paste_image(&mut self, cx: &mut Context<Self>) -> Option<TempPath> {
        let clipboard = cx.read_from_clipboard()?;
        let image = clipboard.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        })?;
        cx.stop_propagation();
        if image.bytes.len() > 20 * 1024 * 1024 {
            self.error = Some("첨부는 20 MiB까지 가능합니다".into());
            cx.notify();
            None
        } else {
            let extension = match image.format {
                ImageFormat::Svg => "svg",
                format => format.mime_type().trim_start_matches("image/"),
            };
            let result = (|| -> io::Result<TempPath> {
                let mut file = tempfile::Builder::new()
                    .prefix("clipboard-")
                    .suffix(&format!(".{extension}"))
                    .tempfile_in(self.socket.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                file.write_all(&image.bytes)?;
                Ok(file.into_temp_path())
            })();
            match result {
                Ok(path) => {
                    self.error = None;
                    cx.notify();
                    Some(path)
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    None
                }
            }
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.selection else {
            return;
        };
        if self.sending || !self.connected {
            return;
        }
        let text = self.input.read(cx).value();
        if text.trim().is_empty() && self.attachment.is_none() && self.files.is_empty() {
            return;
        }
        self.sending = true;
        self.error = None;
        let attachment = self.attachment.take();
        let files = self.files.clone();
        let socket = self.socket.clone();
        let send = cx.background_spawn(async move {
            let mut files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
            files.extend(attachment.as_deref());
            let result = engine::chat(&socket, workspace, &text, &files);
            (result, attachment)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (result, attachment) = send.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.sending = false;
                match result {
                    Ok(()) => {
                        view.files.clear();
                        view.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(error) => {
                        view.attachment = attachment;
                        view.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn trim_history(chat: &mut Vec<ChatMessage>) {
    let excess = chat.len().saturating_sub(engine::HISTORY_LIMIT);
    chat.drain(..excess);
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Plan => "계획",
        Phase::PlanReview => "승인 대기",
        Phase::Recon => "조사",
        Phase::Impl => "구현",
        Phase::Qa => "검증",
        Phase::Done => "완료",
        Phase::Blocked => "중단",
        Phase::Failed => "실패",
    }
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(CARD))
        .border_1()
        .border_color(rgb(BORDER))
        .text_sm()
        .cursor_pointer()
        .hover(|b| b.border_color(rgb(ACCENT)))
        .child(label.into())
}

impl Render for Dbot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.selection.and_then(|id| self.workspace(id));
        let input =
            Input::new(&self.input).disabled(!self.connected || active.is_none() || self.sending);
        let rail = div()
            .flex()
            .flex_col()
            .w(px(254.))
            .flex_shrink_0()
            .p_4()
            .gap_3()
            .bg(rgb(SURFACE))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(div().text_xl().child("Dbot"))
            .child(
                button("new-session", "＋ 새 세션")
                    .on_click(cx.listener(|v, _, window, cx| v.show_form(None, window, cx))),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child("세션"))
            .children(self.workspaces.iter().map(|row| {
                let id = row.config.id;
                div()
                    .id(("workspace", id.0 as usize))
                    .p_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(self.selection == Some(id), |item| item.bg(rgb(CARD)))
                    .hover(|style| style.bg(rgb(CARD)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if !view.sending && view.selection != Some(id) {
                            view.standalone = false;
                            view.input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            view.select(Some(id), cx);
                        }
                    }))
                    .child(format!("{id}  {}", row.config.name))
            }))
            .child(
                button("standalone", "단독 실행")
                    .when(self.standalone, |b| b.text_color(rgb(ACCENT)))
                    .on_click(cx.listener(|v, _, _, cx| {
                        if !v.sending {
                            v.standalone = true;
                            v.graph = true;
                            v.select(None, cx);
                        }
                    })),
            )
            .child(button("engine-settings", "엔진 설정").on_click(cx.listener(
                |v, _, window, cx| {
                    v.engine_panel = !v.engine_panel;
                    if v.engine_panel && v.skill.open {
                        v.toggle_skill_panel(cx);
                    }
                    if v.engine_panel {
                        v.ensure_models(cx);
                    }
                    v.schedule_usage(window, cx);
                    cx.notify();
                },
            )))
            .child(button("agent-skill", "에이전트 스킬").on_click(cx.listener(
                |v, _, window, cx| {
                    if !v.skill.open && v.engine_panel {
                        v.engine_panel = false;
                        v.schedule_usage(window, cx);
                    }
                    v.toggle_skill_panel(cx);
                },
            )))
            .child(
                div()
                    .mt_auto()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if self.connected {
                        "● 엔진 연결됨"
                    } else {
                        "○ 엔진 연결 대기"
                    }),
            );

        let chat = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_lg()
                            .flex_1()
                            .min_w_0()
                            .child(active.map_or_else(
                                || {
                                    if self.standalone {
                                        "단독 실행".to_owned()
                                    } else {
                                        "세션을 선택하세요".to_owned()
                                    }
                                },
                                |w| w.config.name.to_string(),
                            ))
                            .when_some(active.map(|w| &w.config), |p, config| {
                                p.child(div().text_xs().truncate().text_color(rgb(MUTED)).child(
                                    config.branch.as_deref().map_or_else(
                                        || config.cwd.to_string(),
                                        |b| format!("{} ({b})", config.cwd),
                                    ),
                                ))
                            }),
                    )
                    .when_some(active.map(|w| w.config.id), |h, id| {
                        h.child(button("edit-session", "세션 설정").on_click(
                            cx.listener(move |v, _, window, cx| v.show_form(Some(id), window, cx)),
                        ))
                    })
                    .child(
                        button(
                            "toggle-flow",
                            if self.graph {
                                "그래프 숨기기"
                            } else {
                                "그래프 열기"
                            },
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.graph = !v.graph;
                            cx.notify();
                        })),
                    ),
            )
            .when_some(
                active.filter(|w| w.busy).map(|w| w.config.id),
                |pane, workspace| {
                    pane.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().text_color(rgb(ACCENT)).child(
                                active.filter(|w| w.queued > 0).map_or_else(
                                    || "BOT 응답 중".to_owned(),
                                    |w| format!("BOT 응답 중 · {}개 대기", w.queued),
                                ),
                            ))
                            .child(button("stop-chat", "BOT 중지").on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.operation(Operation::ChatStop { workspace }, cx, |_, _, _| {})
                                },
                            ))),
                    )
                },
            )
            .child(
                div()
                    .id("history")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .when(self.chat.is_empty() && self.selection.is_some(), |p| {
                        p.child(div().p_3().text_sm().text_color(rgb(MUTED)).child(
                            "BOT에게 원하는 결과를 알려주세요. BOT이 답하거나 계획을 세웁니다.",
                        ))
                    })
                    .children(self.chat.iter().map(|msg| {
                        let role = match &*msg.role {
                            "user" => "나",
                            "lead" => "BOT",
                            _ => "시스템",
                        };
                        div()
                            .p_3()
                            .mb_2()
                            .rounded_md()
                            .bg(rgb(CARD))
                            .child(div().text_sm().text_color(rgb(MUTED)).child(role))
                            .child(media::message(&msg.text))
                            .when_some(self.selection.filter(|_| !msg.files.is_empty()), |p, ws| {
                                let dir = self.paths.ws_dir(ws).join("files");
                                p.children(msg.files.iter().map(|path| {
                                    media::file_link(
                                        media::FileOrigin::Chat(dir.clone()),
                                        path.clone(),
                                        cx,
                                    )
                                }))
                            })
                            .when_some(msg.mission, |p, mission| {
                                p.child(
                                    button(
                                        ("chat-mission", msg.ts as usize),
                                        format!("미션 #{mission}"),
                                    )
                                    .on_click(cx.listener(
                                        move |v, _, _, cx| {
                                            v.graph = true;
                                            v.selected_mission = Some(mission);
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                    })),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(div().text_color(rgb(0xf06a6a)).child(error))
            })
            .when(!self.files.is_empty(), |p| {
                p.child(div().flex().flex_wrap().gap_2().children(
                    self.files.iter().enumerate().map(|(i, path)| {
                        button(("remove-file", i), format!("{} ×", session::basename(path)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if !v.sending {
                                    v.files.remove(i);
                                    cx.notify();
                                }
                            }))
                    }),
                ))
            })
            .when(self.attachment.is_some(), |pane| {
                pane.child(
                    div()
                        .id("remove-image")
                        .text_color(rgb(ACCENT))
                        .cursor_pointer()
                        .child("클립보드 이미지 ×")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.attachment = None;
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("composer")
                    .on_drop(cx.listener(|v, paths: &gpui::ExternalPaths, _, cx| {
                        if v.connected && v.selection.is_some() && !v.sending {
                            session::add_unique(&mut v.files, paths.paths().iter().cloned());
                            cx.notify();
                        }
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input))
                    .when(active.is_some() && self.connected, |p| {
                        p.child(
                            button("chat-files", "파일 첨부")
                                .on_click(cx.listener(|v, _, _, cx| v.pick_chat_files(cx))),
                        )
                    })
                    .child(
                        div()
                            .id("send")
                            .px_4()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(ACCENT))
                            .text_color(rgb(BG))
                            .cursor_pointer()
                            .child("보내기")
                            .on_click(cx.listener(|view, _, window, cx| view.send(window, cx))),
                    ),
            );

        div()
            .relative()
            .flex()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(rail)
            .child(chat)
            .when(self.graph, |p| p.child(self.flow(cx)))
            .when_some(
                self.worker
                    .as_ref()
                    .and_then(|w| self.task(w.task).map(|(m, t)| (w, m, t))),
                |p, (w, m, t)| p.child(self.worker_panel(w, m, t, cx)),
            )
            .when(self.engine_panel, |p| p.child(self.engine_panel(cx)))
            .when(self.skill.open, |p| p.child(self.skill_panel(cx)))
            .when_some(self.form.as_ref(), |p, f| {
                p.child(f.render(
                    !self.connected || self.form_busy,
                    &self.models,
                    self.error.as_deref(),
                    cx,
                ))
            })
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Dbot GPUI".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| Dbot::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        }) {
            Ok(_) => cx.activate(true),
            Err(error) => {
                eprintln!("Dbot GPUI: {error:#}");
                cx.quit();
            }
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
