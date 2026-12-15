//! `dbot watch`: full-screen mission board drawn with ANSI escapes over raw termios.
//! Redraws on daemon events (subscribe) and every `--interval` for the tails.

use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use dbotd::backend::plain_tail;
use dbotd::paths::Paths;
use serde_json::{Value, json};

use crate::{call, fail, print_status, tail_lines};

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const NORMAL: &str = "\x1b[22m";
const HELP: &str = "q quit  j/k move  a approve  r retry  c cancel  t tail  enter open/tail";

pub fn run(paths: &Paths, only: Option<u16>, interval: Duration) -> ExitCode {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return match call(paths, &json!({"op": "snapshot"})) {
            Ok(mut v) => {
                if let (Some(o), Some(ms)) = (only, v["missions"].as_array_mut()) {
                    ms.retain(|m| m["id"] == o);
                }
                print_status(&v, paths);
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    let mut board = Board {
        paths,
        only,
        header: String::new(),
        rows: Vec::new(),
        sel: 0,
        key: None,
        top: 0,
        msg: String::new(),
        mode: Mode::Board,
    };
    match board.run(interval) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// What a selectable row points at: a mission header, or one of its tasks.
struct Target {
    mission: u64,
    phase: String,
    task: Option<u64>,
    terminal: Option<String>,
    session: Option<u64>,
    orca: bool,
}

struct Row {
    text: String,
    target: Option<Target>,
}

enum Mode {
    Board,
    Confirm(u64),
    Tail(String, Vec<String>),
}

enum Action {
    Quit,
    Attach(String),
}

struct Board<'a> {
    paths: &'a Paths,
    only: Option<u16>,
    header: String,
    rows: Vec<Row>,
    /// Index into `rows`; always a selectable row when any exists.
    sel: usize,
    /// (mission, task) of the selection, kept across refreshes.
    key: Option<(u64, Option<u64>)>,
    top: usize,
    msg: String,
    mode: Mode,
}

impl Board<'_> {
    fn run(&mut self, interval: Duration) -> Result<(), String> {
        let mut term = Term::enter().map_err(|e| e.to_string())?;
        let mut sub = subscribe(self.paths);
        let mut pending = Vec::new();
        let mut next = Instant::now();
        let mut size = (0, 0);
        let mut dirty = true;
        loop {
            if Instant::now() >= next {
                self.refresh();
                if sub.is_none() {
                    sub = subscribe(self.paths);
                }
                next = Instant::now() + interval;
                dirty = true;
            }
            if term_size() != size {
                size = term_size();
                dirty = true;
            }
            if dirty {
                self.draw(size.0).map_err(|e| e.to_string())?;
                dirty = false;
            }
            let mut fds = [
                libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: sub.as_ref().map_or(-1, |s| s.as_raw_fd()),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // Capped so a resize shows within a quarter second.
            let wait = next
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            // SAFETY: `fds` is a valid array of 2 pollfds for the duration of the call;
            // a negative fd is ignored by poll(2).
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, wait.as_millis() as i32) };
            if n <= 0 {
                continue;
            }
            if fds[1].revents != 0
                && let Some(s) = sub.as_mut()
            {
                match drain_events(s, &mut pending) {
                    Ok(true) => next = Instant::now(),
                    Ok(false) => {}
                    Err(()) => sub = None,
                }
            }
            if fds[0].revents != 0 {
                let mut buf = [0u8; 64];
                let n = io::stdin().read(&mut buf).map_err(|e| e.to_string())?;
                for k in keys(&buf[..n]) {
                    match self.key(k) {
                        Some(Action::Quit) => return Ok(()),
                        Some(Action::Attach(t)) => {
                            drop(term);
                            let res = Command::new("hc").args(["attach", &t]).status();
                            term = Term::enter().map_err(|e| e.to_string())?;
                            self.msg = match res {
                                Ok(s) if s.success() => format!("back from {t}"),
                                Ok(s) => format!("hc attach {t}: {s}"),
                                Err(e) => format!("hc attach {t}: {e}"),
                            };
                            next = Instant::now();
                        }
                        None => {}
                    }
                }
                dirty = true;
            }
        }
    }

    fn refresh(&mut self) {
        match call(self.paths, &json!({"op": "snapshot"})) {
            Ok(v) => self.build(&v),
            Err(e) => self.msg = format!("snapshot: {e}"),
        }
    }

    fn build(&mut self, v: &Value) {
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        let backend = v["backend"].as_str();
        let missions = v["missions"].as_array().map_or(&[][..], Vec::as_slice);
        self.header = format!(
            "{BOLD}dbot watch{NORMAL}  backend {}  {} missions{}",
            s(&v["backend"]),
            missions.len(),
            crate::session::summary(v),
        );
        self.rows.clear();
        for m in missions
            .iter()
            .rev()
            .filter(|m| self.only.is_none_or(|o| m["id"] == o))
        {
            let id = m["id"].as_u64().unwrap_or(0);
            let phase = s(&m["phase"]);
            let tasks = m["tasks"].as_array().map_or(&[][..], Vec::as_slice);
            let cancelled = m["cancelled"] == true;
            let collapsed = self.only.is_none() && (cancelled || phase == "done");
            let shown = if cancelled { "cancelled" } else { &phase };
            let color = match shown {
                "plan_review" => "33",
                "blocked" => "31",
                "done" => "32",
                "cancelled" => "90",
                _ => "36",
            };
            let extra = if collapsed {
                format!("  {DIM}{} tasks{NORMAL}", tasks.len())
            } else if phase == "plan_review" {
                format!("  {BOLD}plan ready: a approve{NORMAL}")
            } else {
                String::new()
            };
            let ws = m["workspace"]
                .as_str()
                .map_or(String::new(), |w| format!(" ({w})"));
            let from = Some(crate::session::origin_label(v, m))
                .filter(|l| !l.is_empty())
                .map_or(String::new(), |l| format!("  {DIM}from {l}{NORMAL}"));
            let (done, total) = crate::todo_progress(m);
            self.rows.push(Row {
                text: format!(
                    "{BOLD}#{id}{NORMAL} [\x1b[{color}m{shown}\x1b[39m r{}] {done}/{total} todos{ws}{extra}{from}  {BOLD}{}{NORMAL}",
                    m["round"],
                    first_line(m["title"].as_str()),
                ),
                target: Some(Target {
                    mission: id,
                    phase: phase.clone(),
                    task: None,
                    terminal: None,
                    session: None,
                    orca: false,
                }),
            });
            if collapsed {
                continue;
            }
            if self.only.is_some() {
                for todo in m["todos"].as_array().into_iter().flatten() {
                    self.rows.push(Row {
                        text: format!("     {}", crate::todo_line(todo)),
                        target: None,
                    });
                }
            }
            if phase == "plan_review" {
                for (i, sl) in m["slices"].as_array().into_iter().flatten().enumerate() {
                    self.rows.push(Row {
                        text: format!(
                            "     {DIM}slice {i}: {}  files {}  deps {}{NORMAL}",
                            s(&sl["name"]),
                            sl["files"],
                            sl["deps"]
                        ),
                        target: None,
                    });
                }
            }
            for t in tasks {
                let status = s(&t["status"]);
                let terminal = t["terminal"].as_str().map(str::to_owned);
                let session = t["session"].as_u64();
                let place = terminal
                    .clone()
                    .or_else(|| session.map(|x| format!("session {x}")))
                    .unwrap_or_default();
                let summary = t["ask"].as_str().map_or_else(
                    || {
                        first_line(t["result"]["summary"].as_str().or(t["reason"].as_str()))
                            .to_string()
                    },
                    |q| format!("asks: {}", first_line(Some(q))),
                );
                let color = match status.as_str() {
                    "running" => "36",
                    "done" => "32",
                    "failed" | "blocked" => "31",
                    "stalled" => "33",
                    _ => "90",
                };
                self.rows.push(Row {
                    text: format!(
                        "   {:>8} {:<9} {:<4} r{} \x1b[{color}m{status:<8}\x1b[39m {place:<14} {summary}",
                        t["id"],
                        s(&t["role"]),
                        t["slice"].as_u64().map_or(String::new(), |x| format!("#{x}")),
                        t["round"],
                    ),
                    target: Some(Target {
                        mission: id,
                        phase: phase.clone(),
                        task: t["id"].as_u64(),
                        terminal: terminal.filter(|_| backend == Some("herdr")),
                        session,
                        orca: backend == Some("orca") && t["backend"] == "orca",
                    }),
                });
                if !matches!(status.as_str(), "stalled" | "blocked" | "failed") {
                    continue;
                }
                if t["result"].is_object()
                    && let Some(r) = t["reason"].as_str()
                {
                    self.rows.push(Row {
                        text: format!("            reason: {}", first_line(Some(r))),
                        target: None,
                    });
                }
                for l in crate::guide_lines(&t["usage_limit"]) {
                    self.rows.push(Row {
                        text: format!("            \x1b[33m{l}{NORMAL}"),
                        target: None,
                    });
                }
                if let Some(ti) = t["id"].as_u64() {
                    for l in tail_lines(self.paths, id, ti, 3) {
                        self.rows.push(Row {
                            text: format!("            {DIM}| {l}{NORMAL}"),
                            target: None,
                        });
                    }
                }
            }
        }
        let found = self.key.and_then(|k| {
            self.rows
                .iter()
                .position(|r| r.target.as_ref().is_some_and(|t| (t.mission, t.task) == k))
        });
        self.sel = found.unwrap_or(self.sel.min(self.rows.len().saturating_sub(1)));
        // Detail rows always follow a selectable row.
        while self.sel > 0 && self.rows[self.sel].target.is_none() {
            self.sel -= 1;
        }
        self.key = self.target().map(|t| (t.mission, t.task));
    }

    fn target(&self) -> Option<&Target> {
        self.rows.get(self.sel)?.target.as_ref()
    }

    fn step(&mut self, down: bool) {
        let next = if down {
            (self.sel + 1..self.rows.len()).find(|&i| self.rows[i].target.is_some())
        } else {
            (0..self.sel).rev().find(|&i| self.rows[i].target.is_some())
        };
        if let Some(i) = next {
            self.sel = i;
            self.key = self.target().map(|t| (t.mission, t.task));
        }
    }

    fn draw(&mut self, height: u16) -> io::Result<()> {
        let body = (height as usize).saturating_sub(2);
        let mut out = format!("\x1b[H{}\x1b[0m\x1b[K\r\n", self.header);
        let mut used = 0;
        let footer = match &self.mode {
            Mode::Tail(title, lines) => {
                for l in &lines[lines.len().saturating_sub(body)..] {
                    out.push_str(l);
                    out.push_str("\x1b[K\r\n");
                    used += 1;
                }
                format!("{BOLD}{title}{NORMAL}  any key: back")
            }
            mode => {
                if self.sel < self.top {
                    self.top = self.sel;
                } else if self.sel >= self.top + body {
                    self.top = self.sel + 1 - body;
                }
                if self.rows.is_empty() {
                    out.push_str("no missions\x1b[K\r\n");
                    used += 1;
                }
                for (i, r) in self.rows.iter().enumerate().skip(self.top).take(body) {
                    if i == self.sel {
                        out.push_str("\x1b[7m");
                    }
                    out.push_str(&r.text);
                    out.push_str("\x1b[0m\x1b[K\r\n");
                    used += 1;
                }
                match mode {
                    Mode::Confirm(m) => {
                        format!("{BOLD}cancel mission {m} and stop its workers? y/n")
                    }
                    _ if self.msg.is_empty() => format!("{DIM}{HELP}"),
                    _ => format!("{}  {DIM}{HELP}", self.msg),
                }
            }
        };
        for _ in used..body {
            out.push_str("\x1b[K\r\n");
        }
        out.push_str(&footer);
        out.push_str("\x1b[0m\x1b[K");
        let mut so = io::stdout().lock();
        so.write_all(out.as_bytes())?;
        so.flush()
    }

    fn key(&mut self, k: Key) -> Option<Action> {
        match std::mem::replace(&mut self.mode, Mode::Board) {
            Mode::Tail(..) => return None,
            Mode::Confirm(m) => {
                self.msg = if k == Key::Char(b'y') {
                    self.act(
                        json!({"op": "cancel", "mission": m}),
                        format!("cancelled mission {m}"),
                    )
                } else {
                    "not cancelled".into()
                };
                return None;
            }
            Mode::Board => {}
        }
        let Some(t) = self.target() else {
            return matches!(k, Key::Char(b'q' | 3)).then_some(Action::Quit);
        };
        let (mission, task, session) = (t.mission, t.task, t.session);
        let (phase, terminal) = (t.phase.clone(), t.terminal.clone());
        let need_task = "select a task row";
        match k {
            Key::Char(b'q' | 3) => return Some(Action::Quit),
            Key::Char(b'j') | Key::Down => self.step(true),
            Key::Char(b'k') | Key::Up => self.step(false),
            Key::Char(b'a') if phase != "plan_review" => {
                self.msg = format!("mission {mission} is {phase}, not plan_review");
            }
            Key::Char(b'a') => {
                self.msg = self.act(
                    json!({"op": "approve", "mission": mission}),
                    format!("approved mission {mission}"),
                );
            }
            Key::Char(b'r') => {
                self.msg = match task {
                    Some(t) => self.act(
                        json!({"op": "retry", "task": t}),
                        format!("retried task {t}"),
                    ),
                    None => need_task.into(),
                };
            }
            Key::Char(b'c') => self.mode = Mode::Confirm(mission),
            Key::Char(b't') | Key::Enter => {
                if k == Key::Enter {
                    if let Some(term) = terminal {
                        return Some(Action::Attach(term));
                    }
                    if let Some(s) = session.filter(|_| t.orca) {
                        self.msg = self.act(
                            json!({"op": "open", "session": s}),
                            format!("opened session {s}"),
                        );
                        return None;
                    }
                }
                if let Some(id) = task {
                    self.mode = Mode::Tail(format!("task {id} tail"), self.tail(id));
                } else {
                    self.msg = need_task.into();
                }
            }
            _ => {}
        }
        None
    }

    /// Calls the daemon; the footer shows `done` or the error.
    fn act(&mut self, req: Value, done: String) -> String {
        match call(self.paths, &req) {
            Ok(_) => {
                self.refresh();
                done
            }
            Err(e) => format!("error: {e}"),
        }
    }

    /// Live output of the selected task: its herdr terminal, else the PTY ring, else
    /// the `tail.txt` the engine saved when it stalled or crashed.
    fn tail(&self, task: u64) -> Vec<String> {
        let Some(t) = self.target() else {
            return Vec::new();
        };
        let raw = t
            .terminal
            .as_ref()
            .and_then(|term| Command::new("hc").args(["read", term]).output().ok())
            .filter(|o| o.status.success())
            .map(|o| o.stdout)
            .or_else(|| {
                let v = call(self.paths, &json!({"op": "tail", "session": t.session?})).ok()?;
                dbotd::ipc::b64_decode(v["bytes"].as_str()?)
            });
        match raw {
            Some(raw) => plain_tail(&raw).lines().map(str::to_owned).collect(),
            None => {
                let lines = tail_lines(self.paths, t.mission, task, usize::MAX);
                if lines.is_empty() {
                    vec!["(no output saved for this task)".into()]
                } else {
                    lines
                }
            }
        }
    }
}

fn first_line(s: Option<&str>) -> &str {
    s.unwrap_or("").lines().next().unwrap_or("")
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Char(u8),
    Up,
    Down,
    Enter,
    Other,
}

fn keys(buf: &[u8]) -> Vec<Key> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        out.push(match buf[i] {
            0x1b if matches!(buf.get(i + 1), Some(b'[' | b'O')) => {
                i += 2;
                match buf.get(i) {
                    Some(b'A') => Key::Up,
                    Some(b'B') => Key::Down,
                    _ => Key::Other,
                }
            }
            b'\r' | b'\n' => Key::Enter,
            0x1b => Key::Other,
            c => Key::Char(c),
        });
        i += 1;
    }
    out
}

/// Event stream of the daemon, or `None` while it is down (no auto-start from here).
fn subscribe(paths: &Paths) -> Option<UnixStream> {
    let mut s = UnixStream::connect(&paths.socket).ok()?;
    writeln!(s, "{}", json!({"op": "subscribe"})).ok()?;
    s.set_nonblocking(true).ok()?;
    Some(s)
}

/// Reads what arrived; `Ok(true)` when a mission event (not just activity) came in,
/// `Err` when the daemon closed the stream.
fn drain_events(s: &mut UnixStream, pending: &mut Vec<u8>) -> Result<bool, ()> {
    let mut buf = [0u8; 8192];
    loop {
        match s.read(&mut buf) {
            Ok(0) => return Err(()),
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(_) => return Err(()),
        }
    }
    let mut changed = false;
    while let Some(i) = pending.iter().position(|&b| b == b'\n') {
        changed |= !pending.starts_with(b"{\"activity\"");
        pending.drain(..=i);
    }
    Ok(changed)
}

fn term_size() -> (u16, u16) {
    // SAFETY: TIOCGWINSZ writes one `winsize` into the zeroed struct we pass.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } != 0 || ws.ws_row == 0 {
        return (24, 80);
    }
    (ws.ws_row, ws.ws_col)
}

/// Raw mode + alternate screen, cursor hidden, line wrap off (the terminal clips long
/// rows); restored on drop.
struct Term {
    saved: libc::termios,
}

impl Term {
    fn enter() -> io::Result<Term> {
        // SAFETY: termios is plain data; tcgetattr fills it for fd 0.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = saved;
        // SAFETY: `raw` is a valid termios copied from the current settings.
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut so = io::stdout();
        so.write_all(b"\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[2J")?;
        so.flush()?;
        Ok(Term { saved })
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let mut so = io::stdout();
        let _ = so.write_all(b"\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l");
        let _ = so.flush();
        // SAFETY: restores the settings read in `enter` on the same fd.
        unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &self.saved) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_parse_arrows_and_enter() {
        assert_eq!(
            keys(b"j\x1b[A\x1bOB\rq\x1b"),
            [
                Key::Char(b'j'),
                Key::Up,
                Key::Down,
                Key::Enter,
                Key::Char(b'q'),
                Key::Other
            ]
        );
    }
}
