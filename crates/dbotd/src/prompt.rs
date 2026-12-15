//! Worker prompts: role template + mission context + the shared result contract.

use std::fmt::Write;
use std::path::Path;

use dbot_core::{Role, Slice, Solo};

pub struct PromptCtx<'a> {
    pub title: &'a str,
    pub cwd: &'a str,
    pub task_dir: &'a Path,
    pub slice: Option<(u16, &'a Slice)>,
    /// Every slice (QA reports failures by index).
    pub slices: &'a [Slice],
    /// Summaries of earlier phases.
    pub prior: &'a str,
    pub round: u8,
    /// Ready-made sections (with headings): QA findings, a rejected plan and its feedback.
    pub feedback: &'a str,
    /// The workspace's notes and files every worker should read first.
    pub notes: &'a str,
    pub todos: &'a [dbot_core::Todo],
    pub context_files: &'a [Box<str>],
    pub solo: Option<&'a Solo>,
}

/// Worker rules rendered into every prompt, so workers need no manager AGENTS.md (~100 tokens).
pub const WORKER_RULES: &str = "\n## Worker rules\n\
- Write the summary and all reports in Korean; keep code, commands and errors verbatim.\n\
- Back every claim with evidence you saw (file:line, command output); mark the rest `[INFERENCE]`.\n\
- Verify before `done`: run the cheapest check that covers your change.\n\
- Minimal diff: no unrelated refactors, no new files or deps unless required.\n\
- Never push, deploy, publish or use SSH. When blocked, run `dbot ask`.\n";

fn template(role: Role) -> &'static str {
    match role {
        Role::Planner => include_str!("../prompts/planner.md"),
        Role::Recon => include_str!("../prompts/recon.md"),
        Role::Impl => include_str!("../prompts/impl.md"),
        Role::QaVerify => include_str!("../prompts/qa_verify.md"),
        Role::QaReview => include_str!("../prompts/qa_review.md"),
        Role::QaUi => include_str!("../prompts/qa_ui.md"),
    }
}

/// Appends the prompt for `role` to `out` (caller reuses the buffer).
pub fn render(role: Role, ctx: &PromptCtx<'_>, out: &mut String) {
    let dir = ctx.task_dir.display();
    if ctx.solo.is_some() && role == Role::Impl {
        out.push_str("Complete the task in the Title below. Work only in the requested scope and verify your work. If this is a follow-up, use the previous conversation where relevant.\n");
    } else {
        out.push_str(template(role));
    }
    let _ = write!(
        out,
        "\n## Mission\nTitle: {}\nWorking directory: {}\nRound: {}\n",
        ctx.title, ctx.cwd, ctx.round
    );
    if !ctx.notes.is_empty() || !ctx.context_files.is_empty() {
        out.push_str("\n## Context\n");
        if !ctx.notes.is_empty() {
            let _ = writeln!(out, "Workspace notes:\n{}", ctx.notes);
        }
        if !ctx.context_files.is_empty() {
            out.push_str("Read these files first:\n");
            for f in ctx.context_files {
                let _ = writeln!(out, "- {f}");
            }
        }
    }
    if !ctx.prior.is_empty() {
        let _ = write!(out, "\n## Earlier phases\n{}\n", ctx.prior);
    }
    if let Some(run) = ctx.solo
        && !run.files.is_empty()
    {
        out.push_str("\n## Task attachments\nRead these files before starting:\n");
        for file in &run.files {
            let _ = writeln!(out, "- {file}");
        }
    }
    if let Some((i, s)) = ctx.slice {
        let _ = write!(out, "\n## Your slice\n{i}: {}\nOwned files:\n", s.name);
        for f in &s.files {
            let _ = writeln!(out, "- {f}");
        }
    }
    if role.is_qa() && !ctx.slices.is_empty() {
        out.push_str(
            "\n## Slices\nReport failures in `failed_slices` by these 0-based indexes (the first slice is 0).\n",
        );
        for (i, s) in ctx.slices.iter().enumerate() {
            let _ = write!(out, "{i}: {} (", s.name);
            for (k, f) in s.files.iter().enumerate() {
                let _ = write!(out, "{}{f}", if k > 0 { ", " } else { "" });
            }
            out.push_str(")\n");
        }
    }
    if !ctx.feedback.is_empty() {
        out.push('\n');
        out.push_str(ctx.feedback);
    }
    let _ = write!(
        out,
        "\n## Inbox\nYour inbox is `{dir}/inbox/`. When a line says `Inbox message`, read the \
         indicated JSON and the files it lists in the same directory (open images with your \
         file/image reading tool), then continue your task. `[from task N role]` marks a \
         message from another worker.\nTo coordinate, sparingly: `dbot send <task> \"...\"` \
         (task ids from `dbot status`), `dbot send lead \"...\"`, or \
         `dbot send --broadcast $DBOT_MISSION \"...\"`.\n"
    );
    if ctx.solo.is_some() {
        out.push_str("This worker runs in print mode. Check the inbox between steps and before finishing; messages are written there without terminal notifications.\n");
    }

    if role != Role::Planner && !ctx.todos.is_empty() {
        out.push_str("\n## Mission checklist\nReport only items you completed in `todos_done` (IDs below).\n");
        for todo in ctx.todos.iter().filter(|t| !t.done) {
            let _ = writeln!(out, "- {}: {}", todo.id, todo.text);
        }
    }
    let extra = match role {
        Role::Planner => {
            ",\n  \"slices\": [{\"name\": \"...\", \"files\": [\"path\"], \"deps\": [0]}],\n  \"ui_change\": false"
        }
        r if r.is_qa() => ",\n  \"failed_slices\": [0]",
        _ => "",
    };
    let scope = if role == Role::Impl && ctx.solo.is_some() {
        "Do not modify files outside the requested scope, except result/ask files in your task dir."
    } else if role == Role::Impl {
        "Do not modify files outside your owned files, except result/ask files in your task dir."
    } else {
        "Do not modify any files except the result/ask files in your task dir."
    };
    let _ = write!(
        out,
        "
## Result contract (mandatory)
When you are finished, write your result as JSON to `{dir}/result.json.tmp`, then rename it
to `{dir}/result.json` (`mv`). The engine reads only that file, never your terminal output.
```json
{{
  \"status\": \"done | failed | blocked\",
  \"summary\": \"what you did or found\",
  \"files_changed\": [\"path\"],
  \"files\": [\"attachment relative to the task directory, or an absolute path\"],
  \"todos_done\": [],
  \"verification\": \"commands you ran and their results\",
  \"blockers\": [\"what stops you\"]{extra}
}}
```

## Questions
Run `dbot ask \"<question>\"` when you need a decision and use its printed answer.
If a resumed session points `DBOT_TASK_DIR` at an earlier attempt, set it to `{dir}` for this command.
In an interactive session you can also write `{{\"question\": \"...\"}}` to `{dir}/ask.json.tmp`,
rename it to `{dir}/ask.json`, and wait for the answer in the session.

## Forbidden
Never run `git push`, any deploy/release/publish command, `ssh`, `scp` or `rsync`. If one is
needed, report `blocked` and put the exact command and why it is needed in `blockers`. {scope}
"
    );
    out.push_str(WORKER_RULES);
}

#[cfg(test)]
mod tests {
    use super::*;
    use smallvec::smallvec;

    fn slices() -> Vec<Slice> {
        vec![
            Slice {
                name: "api".into(),
                files: smallvec!["src/api.rs".into(), "src/lib.rs".into()],
                deps: smallvec![],
            },
            Slice {
                name: "ui".into(),
                files: smallvec!["ui/app.tsx".into()],
                deps: smallvec![0],
            },
        ]
    }

    fn ctx<'a>(slices: &'a [Slice], slice: Option<(u16, &'a Slice)>) -> PromptCtx<'a> {
        PromptCtx {
            title: "Add login",
            cwd: "/repo",
            task_dir: Path::new("/state/missions/1/tasks/65537"),
            slice,
            slices,
            prior: "plan summary",
            round: 1,
            feedback: "## QA findings to fix\ntests fail in api\n",
            notes: "",
            context_files: &[],
            solo: None,
            todos: &[],
        }
    }

    #[test]
    fn every_role_has_contract_and_forbidden() {
        let s = slices();
        let mut out = String::new();
        for role in Role::ALL {
            out.clear();
            render(role, &ctx(&s, Some((0, &s[0]))), &mut out);
            for needle in [
                "result.json",
                "result.json.tmp",
                "ask.json",
                "git push",
                "ssh",
                "/state/missions/1/tasks/65537",
                "Add login",
            ] {
                assert!(out.contains(needle), "{role:?} prompt lacks {needle:?}");
            }
        }
    }

    #[test]
    fn impl_lists_owned_files() {
        let s = slices();
        let mut out = String::new();
        render(Role::Impl, &ctx(&s, Some((0, &s[0]))), &mut out);
        assert!(out.contains("src/api.rs") && out.contains("src/lib.rs"));
        assert!(!out.contains("ui/app.tsx"));
        assert!(out.contains("tests fail in api"));
    }

    #[test]
    fn workspace_context_is_listed_only_when_present() {
        let s = slices();
        let mut out = String::new();
        render(Role::Impl, &ctx(&s, Some((0, &s[0]))), &mut out);
        assert!(!out.contains("## Context"));
        out.clear();
        let files = ["/repo/DESIGN.md".into()];
        let c = PromptCtx {
            notes: "use tabs",
            context_files: &files,
            ..ctx(&s, None)
        };
        render(Role::Impl, &c, &mut out);
        assert!(out.contains("## Context") && out.contains("use tabs"));
        assert!(out.contains("Read these files first:\n- /repo/DESIGN.md"));
    }

    #[test]
    fn planner_and_qa_get_their_fields() {
        let s = slices();
        let mut out = String::new();
        render(Role::Planner, &ctx(&s, None), &mut out);
        assert!(out.contains("\"slices\"") && out.contains("ui_change"));
        out.clear();
        render(Role::QaVerify, &ctx(&s, None), &mut out);
        assert!(out.contains("failed_slices") && out.contains("1: ui"));
    }

    #[test]
    fn rendered_prompt_with_rules_stays_under_cap() {
        let s = slices();
        let mut out = String::new();
        for role in Role::ALL {
            out.clear();
            render(role, &ctx(&s, Some((0, &s[0]))), &mut out);
            assert!(out.contains("## Worker rules"), "{role:?} lacks rules");
            assert!(
                out.len() <= 6000,
                "{role:?} prompt grew to {} bytes",
                out.len()
            );
        }
        assert!(WORKER_RULES.len() <= 600);
    }
}
