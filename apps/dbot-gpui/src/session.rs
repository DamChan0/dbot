use std::path::PathBuf;

use dbot_core::WsId;
use dbotd::workspace::{Effort, LeadAgent, Workspace};
use gpui::{Context, Entity, PathPromptOptions, Window, div, prelude::*, px, rgb};
use gpui_component::input::{Input, InputState};

use crate::{
    ACCENT, BG, BORDER, Dbot, MUTED, SURFACE, button,
    engine::{Operation, WorkspaceSettings},
};

type Field = Entity<InputState>;

pub struct Form {
    id: Option<WsId>,
    name: Field,
    cwd: Field,
    branch: Field,
    notes: Field,
    model: Field,
    agent: LeadAgent,
    effort: Effort,
    files: Vec<PathBuf>,
    confirm_delete: bool,
}

impl Form {
    pub fn new(ws: Option<Workspace>, window: &mut Window, cx: &mut Context<Dbot>) -> Self {
        let mut input = |hint, text: &str| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(hint);
                input.set_value(text.to_owned(), window, cx);
                input
            })
        };
        let id = ws.as_ref().map(|w| w.id);
        let name = input("세션 이름", ws.as_ref().map_or("", |w| &w.name));
        let cwd = input("/home/me/project", ws.as_ref().map_or("", |w| &w.cwd));
        let branch = input(
            "선택: 별도 작업 트리를 만들 브랜치",
            ws.as_ref()
                .and_then(|w| w.branch.as_deref())
                .unwrap_or_default(),
        );
        let model = input("CLI 기본 모델", ws.as_ref().map_or("", |w| &w.model));
        let notes = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder("BOT과 워커가 읽을 협업 규칙");
            if let Some(ws) = &ws {
                input.set_value(ws.notes.to_string(), window, cx);
            }
            input
        });
        Self {
            id,
            name,
            cwd,
            branch,
            notes,
            model,
            agent: ws.as_ref().map_or(LeadAgent::Omp, |w| w.lead_agent),
            effort: ws.as_ref().map_or(Effort::Auto, |w| w.effort),
            files: ws.map_or_else(Vec::new, |w| {
                w.context_files
                    .iter()
                    .map(|file| PathBuf::from(file.as_ref()))
                    .collect()
            }),
            confirm_delete: false,
        }
    }

    fn operation(&self, cx: &mut Context<Dbot>) -> Option<Operation> {
        let value = |field: &Field| field.read(cx).value().trim().to_owned();
        let name = value(&self.name);
        let cwd = value(&self.cwd);
        if name.is_empty() || (self.id.is_none() && cwd.is_empty()) {
            return None;
        }
        let settings = WorkspaceSettings {
            name,
            notes: value(&self.notes),
            context_files: self.files.clone(),
            lead_agent: self.agent,
            effort: self.effort,
            model: value(&self.model),
        };
        Some(if let Some(id) = self.id {
            Operation::WsUpdate { id, settings }
        } else {
            let branch = value(&self.branch);
            Operation::WsCreate {
                cwd,
                branch: (!branch.is_empty()).then_some(branch),
                settings,
            }
        })
    }

    pub fn render(
        &self,
        disabled: bool,
        models: &[crate::engine::Model],
        error: Option<&str>,
        cx: &mut Context<Dbot>,
    ) -> impl IntoElement {
        let field = |label, input: Input| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().text_color(rgb(MUTED)).child(label))
                .child(input)
        };
        let model_list: Box<dyn Iterator<Item = &str>> = match self.agent {
            LeadAgent::Omp => Box::new(models.iter().map(|m| m.selector.as_str())),
            LeadAgent::Claude => Box::new(["opus", "sonnet", "haiku"].into_iter()),
            LeadAgent::Codex => Box::new(std::iter::empty()),
        };
        div()
            .absolute()
            .size_full()
            .bg(gpui::Rgba { a: 0.85, ..rgb(BG) })
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("session-form")
                    .w(px(570.))
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_5()
                    .gap_3()
                    .flex()
                    .flex_col()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .child(div().text_xl().child(if self.id.is_some() {
                        "세션 설정"
                    } else {
                        "새 세션"
                    }))
                    .child(field("이름", Input::new(&self.name)))
                    .child(field(
                        "작업 폴더",
                        Input::new(&self.cwd).disabled(self.id.is_some()),
                    ))
                    .when(self.id.is_none(), |s| {
                        s.child(button("choose-folder", "폴더 선택").on_click(
                            cx.listener(|v, _, window, cx| v.pick_paths(true, window, cx)),
                        ))
                        .child(field("작업 트리 브랜치 (선택)", Input::new(&self.branch)))
                    })
                    .child(field("알아야 할 것", Input::new(&self.notes)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button("context-file", "먼저 읽을 파일 추가").on_click(
                                cx.listener(|v, _, window, cx| v.pick_paths(false, window, cx)),
                            ))
                            .children(self.files.iter().enumerate().map(|(i, f)| {
                                button(("context-remove", i), format!("{} ×", basename(f)))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(f) = &mut v.form {
                                            f.files.remove(i);
                                            cx.notify();
                                        }
                                    }))
                            })),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child("BOT 에이전트"))
                    .child(
                        div().flex().gap_2().children(
                            [LeadAgent::Omp, LeadAgent::Claude, LeadAgent::Codex]
                                .into_iter()
                                .map(|agent| {
                                    button(agent.cli(), agent.cli())
                                        .when(agent == self.agent, |b| b.text_color(rgb(ACCENT)))
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            if let Some(f) = &mut v.form {
                                                f.agent = agent;
                                                cx.notify();
                                            }
                                        }))
                                }),
                        ),
                    )
                    .child(field("모델", Input::new(&self.model)))
                    .child(
                        div()
                            .id("model-options")
                            .max_h(px(88.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(model_list.enumerate().map(|(i, model)| {
                                let model = model.to_owned();
                                button(("model", i), model.clone()).on_click(cx.listener(
                                    move |v, _, window, cx| {
                                        if let Some(f) = &v.form {
                                            f.model.update(cx, |p, cx| {
                                                p.set_value(model.clone(), window, cx)
                                            });
                                        }
                                    },
                                ))
                            })),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child("추론 노력"))
                    .child(
                        div().flex().gap_2().children(
                            [
                                (Effort::Auto, "자동"),
                                (Effort::Low, "낮음"),
                                (Effort::Medium, "보통"),
                                (Effort::High, "높음"),
                            ]
                            .into_iter()
                            .map(|(effort, label)| {
                                button(label, label)
                                    .when(effort == self.effort, |b| b.text_color(rgb(ACCENT)))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(f) = &mut v.form {
                                            f.effort = effort;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ),
                    )
                    .when_some(self.id, |s, id| {
                        s.child(
                            button(
                                "delete-session",
                                if self.confirm_delete {
                                    "삭제 확인 (작업 폴더 유지)"
                                } else {
                                    "세션 삭제"
                                },
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    if disabled {
                                        return;
                                    }
                                    if v.form.as_ref().is_some_and(|f| f.confirm_delete) {
                                        v.change_workspace(Operation::WsDelete { id }, cx);
                                    } else if let Some(f) = &mut v.form {
                                        f.confirm_delete = true;
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    })
                    .when_some(error, |p, error| {
                        p.child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xf06a6a))
                                .child(error.to_owned()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button("close-session", "닫기").on_click(cx.listener(
                                |v, _, _, cx| {
                                    v.form = None;
                                    cx.notify();
                                },
                            )))
                            .child(
                                button(
                                    "save-session",
                                    if self.id.is_some() {
                                        "저장"
                                    } else {
                                        "세션 만들기"
                                    },
                                )
                                .when(!disabled, |b| b.text_color(rgb(ACCENT)))
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        if !disabled
                                            && let Some(op) =
                                                v.form.as_ref().and_then(|f| f.operation(cx))
                                        {
                                            v.change_workspace(op, cx);
                                        }
                                    },
                                )),
                            ),
                    ),
            )
    }
}

impl Dbot {
    pub fn show_form(&mut self, ws: Option<WsId>, window: &mut Window, cx: &mut Context<Self>) {
        self.form = Some(Form::new(
            ws.and_then(|id| self.workspace(id).map(|w| w.config.clone())),
            window,
            cx,
        ));
        if self.connected && self.models.is_empty() {
            self.operation(Operation::Models { refresh: false }, cx, |v, r, _| {
                v.models = r.models
            });
        }
        cx.notify();
    }

    fn pick_paths(&mut self, directories: bool, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.as_ref().map(|f| f.name.clone());
        let picked = cx.prompt_for_paths(path_options(directories));
        cx.spawn_in(window, async move |v, cx| {
            let result = picked.await;
            let _ = v.update_in(cx, |v, window, cx| {
                let Some(f) = &mut v.form else { return };
                if form.as_ref() != Some(&f.name) {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut paths))) => {
                        if directories {
                            if let Some(path) = paths.pop() {
                                f.cwd.update(cx, |p, cx| {
                                    p.set_value(path.to_string_lossy().into_owned(), window, cx)
                                });
                                if f.name.read(cx).value().is_empty() {
                                    f.name.update(cx, |p, cx| {
                                        p.set_value(basename(&path), window, cx)
                                    });
                                }
                            }
                        } else {
                            add_unique(&mut f.files, paths);
                        }
                    }
                    Ok(Err(err)) => v.error = Some(err.to_string()),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn change_workspace(&mut self, op: Operation, cx: &mut Context<Self>) {
        if self.form_busy {
            return;
        }
        self.form_busy = true;
        self.operation_with_result(op, cx, |v, result, cx| {
            v.form_busy = false;
            match result {
                Ok(r) => {
                    if let Some(ws) = r.workspace {
                        let id = ws.config.id;
                        v.upsert(ws);
                        if v.selection != Some(id) {
                            v.select(Some(id), cx);
                        }
                    }
                    v.form = None;
                }
                Err(error) => v.error = Some(error),
            }
        });
    }
}

pub fn path_options(directories: bool) -> PathPromptOptions {
    PathPromptOptions {
        files: !directories,
        directories,
        multiple: !directories,
        prompt: None,
    }
}

pub fn add_unique(files: &mut Vec<PathBuf>, paths: impl IntoIterator<Item = PathBuf>) {
    for path in paths {
        if !files.contains(&path) {
            files.push(path);
        }
    }
}

pub fn basename(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
