//! Numbered-toggle install menu on plain terminal I/O.

use std::io::{self, BufRead, Write};

use super::Selection;

pub(super) const HARNESSES: [(&str, &str); 7] = [
    ("claude", "Claude Code (skill + /dbot, /dbot-mode)"),
    (
        "omp",
        "OMP (skill + /dbot, /dbot-mode + dbot-mode extension per profile)",
    ),
    ("codex", "Codex"),
    ("pi", "Pi (skill + dbot-mode extension)"),
    ("gemini", "Gemini CLI"),
    ("cursor", "Cursor"),
    ("agents", "Shared ~/.agents/skills"),
];

/// What this machine has; undetected entries are shown dimmed and cannot be toggled.
pub(super) struct Menu {
    pub detected: Vec<&'static str>,
    pub herdr: bool,
    /// An OMP `includeSkills` list exists and lacks `dbot`.
    pub allowlist: bool,
    /// Worker agents found on PATH; the first is the default.
    pub agents: Vec<&'static str>,
}

struct Row {
    id: &'static str,
    label: String,
    usable: bool,
    note: &'static str,
    on: bool,
}

fn rows(menu: &Menu) -> Vec<Row> {
    let mut rows: Vec<Row> = HARNESSES
        .iter()
        .map(|&(id, label)| {
            let usable = menu.detected.contains(&id);
            Row {
                id,
                label: label.into(),
                usable,
                note: "not found",
                on: usable,
            }
        })
        .collect();
    rows.push(Row {
        id: "herdr",
        label: "herdr integration (plugin + mod)".into(),
        usable: menu.herdr,
        note: "herdr not found",
        on: menu.herdr,
    });
    rows.push(Row {
        id: "allowlist",
        label: "add dbot to OMP skills.includeSkills (backs up config.yml)".into(),
        usable: menu.allowlist,
        note: "nothing to add",
        on: menu.allowlist,
    });
    rows
}

fn draw(out: &mut impl Write, rows: &[Row], agent: &str) -> io::Result<()> {
    writeln!(out, "\nDbot install. Toggle by number (e.g. `3 5`).")?;
    for (i, row) in rows.iter().enumerate() {
        if i == 0 {
            writeln!(out, "Agent harnesses:")?;
        } else if i == HARNESSES.len() {
            writeln!(out, "Options:")?;
        }
        let n = i + 1;
        if row.usable {
            let mark = if row.on { 'x' } else { ' ' };
            writeln!(out, "  [{mark}] {n}. {}", row.label)?;
        } else {
            writeln!(out, "  \x1b[2m[-] {n}. {} ({})\x1b[0m", row.label, row.note)?;
        }
    }
    writeln!(out, "  worker agent for `dbot run`: {agent}  (a = change)")
}

/// `None` = the user quit (or input ended) before confirming.
pub(super) fn run(
    menu: &Menu,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<Option<Selection>> {
    let mut rows = rows(menu);
    let mut agent = 0;
    let mut line = String::new();
    loop {
        let name = menu.agents.get(agent).copied().unwrap_or("omp");
        draw(out, &rows, name)?;
        write!(out, "Number to toggle, Enter to continue, q to quit: ")?;
        out.flush()?;
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let answer = line.trim();
        if answer == "q" {
            return Ok(None);
        }
        if !answer.is_empty() {
            for word in answer.split_whitespace() {
                match word.parse::<usize>() {
                    Ok(n) if (1..=rows.len()).contains(&n) && rows[n - 1].usable => {
                        rows[n - 1].on ^= true;
                    }
                    _ if word == "a" && menu.agents.len() > 1 => {
                        agent = (agent + 1) % menu.agents.len();
                    }
                    _ => writeln!(out, "  ignored: {word}")?,
                }
            }
            continue;
        }
        writeln!(out, "\nSummary:")?;
        for row in rows.iter().filter(|r| r.on) {
            writeln!(out, "  install: {}", row.label)?;
        }
        let name = menu.agents.get(agent).copied().unwrap_or("omp");
        if name != "omp" {
            writeln!(
                out,
                "  worker agent: {name} (written to config.toml if absent)"
            )?;
        }
        write!(out, "Proceed? [Y/n] ")?;
        out.flush()?;
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "" | "y" | "yes" => {
                return Ok(Some(Selection {
                    off: rows
                        .iter()
                        .filter(|r| r.usable && !r.on && r.id != "allowlist")
                        .map(|r| r.id.to_owned())
                        .collect(),
                    allowlist: rows.last().is_some_and(|r| r.on),
                    agent: (name != "omp").then(|| name.to_owned()),
                }));
            }
            "q" => return Ok(None),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> Menu {
        Menu {
            detected: vec!["claude", "omp", "codex"],
            herdr: true,
            allowlist: true,
            agents: vec!["omp", "claude"],
        }
    }

    fn drive(script: &str) -> (Option<Selection>, String) {
        let mut out = Vec::new();
        let picked = run(&menu(), &mut script.as_bytes(), &mut out).unwrap();
        (picked, String::from_utf8(out).unwrap())
    }

    #[test]
    fn enter_twice_accepts_the_detected_defaults() {
        let (picked, screen) = drive("\n\n");
        let picked = picked.unwrap();
        assert!(picked.off.is_empty() && picked.allowlist && picked.agent.is_none());
        assert!(screen.contains("[x] 1. Claude Code") && screen.contains("(not found)"));
    }

    #[test]
    fn toggles_cycle_the_agent_and_ignore_undetected_rows() {
        let (picked, screen) = drive("3 4 8\na\n9\n\nn\n\n\n");
        let picked = picked.unwrap();
        assert_eq!(picked.off, ["codex", "herdr"]);
        assert!(!picked.allowlist);
        assert_eq!(picked.agent.as_deref(), Some("claude"));
        assert!(screen.contains("ignored: 4"), "{screen}");
    }

    #[test]
    fn quitting_or_eof_changes_nothing() {
        assert!(drive("q\n").0.is_none());
        assert!(drive("1\n").0.is_none());
    }
}
