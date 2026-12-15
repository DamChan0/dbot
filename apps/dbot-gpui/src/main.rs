mod engine;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use dbot_core::{Event, MissionKind, Phase, WsId};
use dbotd::paths::Paths;
use gpui::{
    App, Application, Bounds, ClipboardEntry, Context, Entity, Focusable, ImageFormat, Render,
    ScrollHandle, SharedString, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions,
    div, prelude::*, px, rgb, size,
};
use gpui_component::{
    Root, Theme, ThemeMode,
    input::{Input, InputEvent, InputState},
};
use tempfile::TempPath;

use engine::{ChatMessage, Frame, MissionView, Notice, WorkspaceView};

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
    missions: Vec<MissionView>,
    selection: Option<WsId>,
    chat: Vec<ChatMessage>,
    history_request: u64,
    scroll: ScrollHandle,
    input: Entity<InputState>,
    _input_events: Subscription,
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
        let updates = engine::subscribe(paths);
        cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |view, cx| view.update(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("BOT에게 지시하기"));
        let input_events = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.send(window, cx);
            }
        });
        let focus = input.read(cx).focus_handle(cx);
        let owner = cx.weak_entity();
        let paste_events = cx.intercept_keystrokes(move |event, window, cx| {
            let key = &event.keystroke;
            if key.key == "v"
                && key.modifiers.control
                && key.modifiers.number_of_modifiers() == 1
                && focus.is_focused(window)
            {
                let _ = owner.update(cx, Self::paste_image);
            }
        });
        Self {
            socket,
            workspaces: Vec::new(),
            missions: Vec::new(),
            selection: None,
            chat: Vec::new(),
            history_request: 0,
            scroll: ScrollHandle::new(),
            input,
            _input_events: input_events,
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
                self.connected = true;
                self.error = None;
                let selection = self.selection.filter(|&id| self.workspace(id).is_some());
                self.select(
                    selection.or_else(|| self.workspaces.first().map(|w| w.config.id)),
                    cx,
                );
            }
            Ok(Frame::Mission(envelope)) => match envelope.event {
                Event::MissionCreated {
                    id,
                    title,
                    workspace,
                    kind,
                    ..
                } => {
                    let phase = if kind == MissionKind::Solo {
                        Phase::Impl
                    } else {
                        Phase::Plan
                    };
                    self.missions.push(MissionView {
                        id,
                        workspace,
                        kind,
                        title: SharedString::from(std::sync::Arc::<str>::from(title)),
                        phase,
                    });
                }
                Event::PhaseEntered { phase, .. } => {
                    if let Some(mission) =
                        self.missions.iter_mut().find(|m| m.id == envelope.mission)
                    {
                        mission.phase = phase;
                    }
                }
                Event::Cancelled { .. } => {
                    if let Some(mission) =
                        self.missions.iter_mut().find(|m| m.id == envelope.mission)
                    {
                        mission.phase = Phase::Blocked;
                    }
                }
                _ => return,
            },
            Ok(Frame::Notice(Notice::WorkspaceChanged { workspace })) => {
                let id = workspace.config.id;
                if let Some(old) = self.workspaces.iter_mut().find(|w| w.config.id == id) {
                    *old = workspace;
                } else {
                    self.workspaces.push(workspace);
                }
                if self.selection.is_none() {
                    self.select(Some(id), cx);
                }
            }
            Ok(Frame::Notice(Notice::WorkspaceDeleted { id })) => {
                self.workspaces.retain(|w| w.config.id != id);
                if self.selection == Some(id) {
                    self.select(self.workspaces.first().map(|w| w.config.id), cx);
                }
            }
            Ok(Frame::Notice(Notice::LeadBusy { workspace, busy })) => {
                if let Some(w) = self
                    .workspaces
                    .iter_mut()
                    .find(|w| w.config.id == workspace)
                {
                    w.busy = busy;
                }
            }
            Ok(Frame::Notice(Notice::Chat { workspace, msg }))
                if Some(workspace) == self.selection =>
            {
                self.chat.push(msg);
                trim_history(&mut self.chat);
                self.scroll.scroll_to_bottom();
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

    fn select(&mut self, workspace: Option<WsId>, cx: &mut Context<Self>) {
        if self.selection != workspace {
            self.attachment = None;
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

    fn paste_image(&mut self, cx: &mut Context<Self>) {
        if self.sending || !self.connected || self.selection.is_none() {
            return;
        }
        let Some(clipboard) = cx.read_from_clipboard() else {
            return;
        };
        let Some(image) = clipboard.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        }) else {
            return;
        };
        cx.stop_propagation();
        if image.bytes.len() > 20 * 1024 * 1024 {
            self.error = Some("첨부는 20 MiB까지 가능합니다".into());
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
                    self.attachment = Some(path);
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.selection else {
            return;
        };
        if self.sending || !self.connected {
            return;
        }
        let text = self.input.read(cx).value();
        if text.trim().is_empty() && self.attachment.is_none() {
            return;
        }
        self.sending = true;
        self.error = None;
        let attachment = self.attachment.take();
        let socket = self.socket.clone();
        let send = cx.background_spawn(async move {
            let file: Option<&Path> = attachment.as_deref();
            let result = engine::chat(&socket, workspace, &text, file.as_slice());
            (result, attachment)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (result, attachment) = send.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.sending = false;
                match result {
                    Ok(()) => view
                        .input
                        .update(cx, |input, cx| input.set_value("", window, cx)),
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
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.sending && view.selection != Some(id) {
                            view.select(Some(id), cx);
                        }
                    }))
                    .child(format!("{id}  {}", row.config.name))
            }))
            .child(
                div()
                    .mt_auto()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if self.connected {
                        "엔진 연결됨"
                    } else {
                        "엔진 연결 대기"
                    }),
            );

        let chat = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_3()
            .p_4()
            .child(div().text_lg().child(active.map_or_else(
                || "세션을 선택하세요".to_owned(),
                |w| w.config.name.to_string(),
            )))
            .when(active.is_some_and(|w| w.busy), |pane| {
                pane.child(div().text_sm().text_color(rgb(ACCENT)).child("BOT 응답 중"))
            })
            .child(
                div()
                    .id("history")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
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
                            .child(msg.text.clone())
                            .children(msg.files.iter().map(|path| {
                                div().text_sm().text_color(rgb(ACCENT)).child(
                                    path.file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                )
                            }))
                    })),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(div().text_color(rgb(0xf06a6a)).child(error))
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
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input))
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

        let cards = div()
            .flex()
            .flex_col()
            .w(px(345.))
            .flex_shrink_0()
            .p_4()
            .gap_3()
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(div().text_lg().child("미션"))
            .child(
                div()
                    .id("missions")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(
                        self.missions
                            .iter()
                            .rev()
                            .filter(|m| m.workspace == self.selection)
                            .map(|m| {
                                div()
                                    .p_3()
                                    .mb_2()
                                    .rounded_md()
                                    .bg(rgb(CARD))
                                    .border_1()
                                    .border_color(rgb(BORDER))
                                    .child(div().text_sm().text_color(rgb(ACCENT)).child(format!(
                                        "#{} · {}",
                                        m.id,
                                        phase_label(m.phase)
                                    )))
                                    .child(m.title.clone())
                                    .when(m.kind == MissionKind::Solo, |card| {
                                        card.child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(MUTED))
                                                .child("단독 실행"),
                                        )
                                    })
                            }),
                    ),
            );

        div()
            .flex()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(rail)
            .child(chat)
            .child(cards)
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
