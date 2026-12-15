use std::{collections::BTreeSet, process::Stdio};

use gpui::{Context, IntoElement, SharedString, div, prelude::*, px, rgb};
use gpui_component::{Disableable, checkbox::Checkbox};
use serde::Deserialize;

use crate::{ACCENT, BORDER, Dbot, MUTED, SURFACE, button, runtime};

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Missing,
    Installed,
    Outdated,
    Conflict,
    Skipped,
}

impl Status {
    fn label(&self) -> &'static str {
        match self {
            Self::Missing => "미설치",
            Self::Installed => "설치됨",
            Self::Outdated => "업데이트 필요",
            Self::Conflict => "충돌",
            Self::Skipped => "건너뜀",
        }
    }
}

#[derive(Deserialize)]
struct Target {
    id: String,
    #[serde(default)]
    harness: String,
    #[serde(default)]
    entry: String,
    path: String,
    status: Status,
    available: bool,
    backup: Option<String>,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Allowlist {
    path: String,
    status: String,
    backup: Option<String>,
}

#[derive(Deserialize)]
struct Report {
    location: String,
    version: String,
    installed_version: Option<String>,
    payload: Status,
    targets: Vec<Target>,
    #[serde(default)]
    integrations: Vec<Target>,
    #[serde(default)]
    integrations_update: bool,
    #[serde(default)]
    allowlist: Vec<Allowlist>,
}

#[derive(Default)]
pub struct Panel {
    pub open: bool,
    busy: bool,
    confirm: bool,
    report: Option<Report>,
    error: Option<String>,
    /// Checked install choices: harness ids, `herdr`, `omp_allowlist`.
    picks: BTreeSet<String>,
}

#[derive(Clone)]
enum Action {
    Status,
    Install(Vec<String>),
    Force,
    Uninstall,
}

const HARNESSES: [(&str, &str); 7] = [
    ("claude", "Claude Code"),
    ("omp", "OMP"),
    ("codex", "Codex"),
    ("pi", "Pi"),
    ("gemini", "Gemini CLI"),
    ("cursor", "Cursor"),
    ("agents", "Shared ~/.agents/skills"),
];
const HERDR: &str = "herdr";
const ALLOWLIST: &str = "omp_allowlist";

/// Same defaults as the CLI picker.
fn default_picks(report: &Report) -> BTreeSet<String> {
    let mut picks: BTreeSet<String> = report
        .targets
        .iter()
        .filter(|t| t.available)
        .map(|t| t.id.clone())
        .collect();
    if report.integrations.iter().any(|t| t.available) {
        picks.insert(HERDR.into());
    }
    if report.allowlist.iter().any(|a| a.status == "not listed") {
        picks.insert(ALLOWLIST.into());
    }
    picks
}

/// Extra `dbot skill install` args for the checked set; `None` when no target is checked.
fn install_args(picks: &BTreeSet<String>) -> Option<Vec<String>> {
    let only: Vec<&str> = HARNESSES
        .iter()
        .map(|(id, _)| *id)
        .chain([HERDR])
        .filter(|id| picks.contains(*id))
        .collect();
    if only.is_empty() {
        return None;
    }
    let mut args = vec!["--only".to_owned(), only.join(",")];
    if !picks.contains(ALLOWLIST) {
        args.push("--no-omp-allowlist".into());
    }
    Some(args)
}

impl Action {
    fn call(&self) -> Result<Report, String> {
        let command = match self {
            Self::Status => "status",
            Self::Install(_) | Self::Force => "install",
            Self::Uninstall => "uninstall",
        };
        let mut dbot = runtime::dbot_command().map_err(|e| e.to_string())?;
        dbot.args(["skill", command, "--json"]).stdin(Stdio::null());
        match &self {
            Self::Force => {
                dbot.arg("--force");
            }
            Self::Install(args) => {
                dbot.args(args);
            }
            _ => {}
        }
        let result = dbot.output().map_err(|e| e.to_string())?;
        if !result.status.success() {
            let detail = String::from_utf8_lossy(&result.stderr);
            return Err(format!("dbot skill {command}: {detail}").trim_end().into());
        }
        serde_json::from_slice(&result.stdout)
            .map_err(|e| format!("스킬 상태를 읽을 수 없습니다: {e}"))
    }
}

impl Dbot {
    pub fn toggle_skill_panel(&mut self, cx: &mut Context<Self>) {
        self.skill.open = !self.skill.open;
        self.skill.confirm = false;
        if self.skill.open {
            self.skill_action(Action::Status, cx);
        }
        cx.notify();
    }

    fn skill_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.skill.busy {
            return;
        }
        self.skill.busy = true;
        self.skill.confirm = false;
        self.skill.error = None;
        let job = cx.background_spawn(async move {
            let result = action.call();
            let status = if result.is_err() && !matches!(action, Action::Status) {
                Action::Status.call().ok()
            } else {
                None
            };
            (result, status)
        });
        cx.spawn(async move |view, cx| {
            let (result, status) = job.await;
            let _ = view.update(cx, |view, cx| {
                view.skill.busy = false;
                match result {
                    Ok(report) => {
                        view.skill.picks = default_picks(&report);
                        view.skill.report = Some(report);
                    }
                    Err(error) => {
                        if let Some(report) = status {
                            view.skill.picks = default_picks(&report);
                            view.skill.report = Some(report);
                        }
                        view.skill.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn skill_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .bottom_4()
            .left_4()
            .w(px(462.))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_lg().child("에이전트 스킬"))
                    .child(
                        button("close-skill", "닫기").on_click(cx.listener(|v, _, _, cx| {
                            v.toggle_skill_panel(cx);
                        })),
                    ),
            )
            .when(self.skill.busy, |p| p.child("스킬 상태 확인 중…"))
            .when_some(self.skill.error.as_deref(), |p, error| {
                p.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xf06a6a))
                        .child(error.to_owned()),
                )
            })
            .when_some(self.skill.report.as_ref(), |p, report| {
                p.child(self.skill_report(report, cx))
            })
    }

    fn skill_report(&self, report: &Report, cx: &mut Context<Self>) -> impl IntoElement {
        let managed = matches!(report.payload, Status::Installed | Status::Outdated);
        let targets = report.targets.iter().chain(&report.integrations);
        let is_conflict = targets.clone().any(|t| t.status == Status::Conflict);
        let update = report.payload == Status::Outdated
            || report.integrations_update
            || targets.clone().any(|t| t.status == Status::Outdated);
        let installable = report.payload == Status::Missing
            || update
            || targets
                .clone()
                .any(|t| t.available && t.status == Status::Missing)
            || report.allowlist.iter().any(|a| a.status == "not listed");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("skill-targets")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        report
                            .targets
                            .chunk_by(|a, b| a.harness == b.harness)
                            .map(|group| Self::skill_group(&group[0].harness, group)),
                    )
                    .when(!report.integrations.is_empty(), |list| {
                        list.child(Self::skill_group("Herdr", &report.integrations))
                    })
                    .children(report.allowlist.iter().map(Self::skill_allowlist)),
            )
            .when(report.payload == Status::Outdated, |p| {
                p.child(div().text_sm().text_color(rgb(ACCENT)).child(format!(
                    "앱의 내장 스킬로 업데이트할 수 있습니다: {} → {}",
                    report.installed_version.as_deref().unwrap_or("?"),
                    report.version
                )))
            })
            .when(report.payload == Status::Conflict, |p| {
                p.child(div().text_sm().text_color(rgb(0xf06a6a)).child(format!(
                    "다른 파일이 스킬 저장 경로를 사용 중입니다: {}",
                    report.location
                )))
            })
            .when(
                installable && !self.skill.busy && self.skill.error.is_none(),
                |p| p.child(self.skill_picker(report, cx)),
            )
            .when(!self.skill.busy && self.skill.error.is_none(), |p| {
                p.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(installable, |row| {
                            let label = if update { "업데이트" } else { "설치" };
                            row.child(button("install-skill", label).on_click(cx.listener(
                                |v, _, _, cx| {
                                    if let Some(args) = install_args(&v.skill.picks) {
                                        v.skill_action(Action::Install(args), cx);
                                    }
                                },
                            )))
                        })
                        .when(
                            managed
                                || report
                                    .integrations
                                    .iter()
                                    .any(|t| t.status == Status::Installed),
                            |row| {
                                row.child(button("uninstall-skill", "제거").on_click(
                                    cx.listener(|v, _, _, cx| {
                                        v.skill_action(Action::Uninstall, cx)
                                    }),
                                ))
                            },
                        )
                        .when(is_conflict && !self.skill.confirm, |row| {
                            row.child(button("force-skill", "덮어쓰기").on_click(cx.listener(
                                |v, _, _, cx| {
                                    v.skill.confirm = true;
                                    cx.notify();
                                },
                            )))
                        }),
                )
                .when(self.skill.confirm, |p| {
                    p.child("충돌 항목을 백업하고 설치할까요?").child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button("confirm-skill", "덮어쓰기 확인").on_click(
                                cx.listener(|v, _, _, cx| v.skill_action(Action::Force, cx)),
                            ))
                            .child(button("cancel-skill", "취소").on_click(cx.listener(
                                |v, _, _, cx| {
                                    v.skill.confirm = false;
                                    cx.notify();
                                },
                            ))),
                    )
                })
            })
    }

    fn skill_picker(&self, report: &Report, cx: &mut Context<Self>) -> impl IntoElement {
        let available = |id: &str| report.targets.iter().any(|t| t.id == id && t.available);
        let herdr = report.integrations.iter().any(|t| t.available);
        let allowlist = report.allowlist.iter().any(|a| a.status != "no allowlist");
        let rows = HARNESSES
            .iter()
            .map(|&(id, name)| (id, name, available(id)))
            .chain([(HERDR, "herdr 연동", herdr)])
            .chain(allowlist.then_some((ALLOWLIST, "OMP skills.includeSkills에 dbot 추가", true)));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows.map(|(id, name, enabled)| {
                Checkbox::new(SharedString::from(format!("pick-{id}")))
                    .label(name)
                    .checked(self.skill.picks.contains(id))
                    .disabled(!enabled)
                    .on_click(cx.listener(move |v, checked: &bool, _, cx| {
                        if *checked {
                            v.skill.picks.insert(id.into());
                        } else {
                            v.skill.picks.remove(id);
                        }
                        cx.notify();
                    }))
            }))
    }

    fn skill_allowlist(row: &Allowlist) -> impl IntoElement {
        let label = match row.status.as_str() {
            "allowed" => "등록됨",
            "not listed" => "미등록",
            "no allowlist" => "allowlist 없음",
            other => other,
        };
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .child(format!("OMP allowlist · {label}"))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(row.path.clone()),
            )
            .when_some(row.backup.as_ref(), |p, path| {
                p.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("백업: {path}")),
                )
            })
    }

    fn skill_group(name: &str, targets: &[Target]) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(!name.is_empty(), |group| {
                group.child(
                    div()
                        .text_sm()
                        .text_color(rgb(ACCENT))
                        .child(name.to_owned()),
                )
            })
            .children(targets.iter().map(Self::skill_target))
    }

    fn skill_target(target: &Target) -> impl IntoElement {
        let name = match target.entry.as_str() {
            "Skill" => "스킬",
            "" => match target.id.as_str() {
                "agents" => "공용",
                "claude" => "Claude Code",
                "herdr_plugin" => "Herdr 플러그인",
                "herdr_mod" => "herdr-app 모드",
                other => other,
            },
            entry => entry,
        };
        let reason = match target.reason.as_deref() {
            Some("herdr not found") => Some("herdr 없음"),
            Some("herdr-app mods directory not found") => Some("mods 폴더 없음"),
            reason => reason,
        };
        let label = target.status.label();
        let row = match reason {
            Some(reason) => format!("{name} · {label} ({reason})"),
            None => format!("{name} · {label}"),
        };
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .child(row)
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(target.path.clone()),
            )
            .when_some(target.backup.as_ref(), |p, path| {
                p.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("백업: {path}")),
                )
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn args_follow_checked_set() {
        assert_eq!(
            install_args(&set(&["pi", "claude", "herdr", "omp_allowlist"])).unwrap(),
            ["--only", "claude,pi,herdr"]
        );
        assert_eq!(
            install_args(&set(&["omp"])).unwrap(),
            ["--only", "omp", "--no-omp-allowlist"]
        );
        assert!(install_args(&set(&["omp_allowlist"])).is_none());
    }
}
