//! Result contract: workers write `result.json` / `ask.json` (via `*.tmp` + rename) into
//! their task dir; inotify tells us when. No polling, no output scraping.

use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use dbot_core::{MissionId, TaskId, WorkerResult};
use notify::event::{AccessKind, AccessMode, ModifyKind, RenameMode};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum WatchMsg {
    Result(MissionId, TaskId, WorkerResult),
    BadResult(MissionId, TaskId, Box<str>),
    Ask(MissionId, TaskId, Box<str>),
    Turn(MissionId, TaskId),
}

#[derive(Clone, Copy)]
enum Kind {
    Result,
    Ask,
    Turn,
}

/// Watches `<root>/missions` recursively. Only completed `result.json`/`ask.json`
/// (renamed into place, or closed after writing) count; `*.tmp` never does.
pub fn spawn_watcher(
    root: PathBuf,
    tx: mpsc::Sender<WatchMsg>,
) -> notify::Result<RecommendedWatcher> {
    let missions = root.join("missions");
    std::fs::create_dir_all(&missions)?;
    let mut buf = Vec::with_capacity(4096);
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        let path = match ev.kind {
            // inotify also reports `Both` for the same rename; `To` alone avoids duplicates.
            EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::Any)) => {
                ev.paths.last()
            }
            EventKind::Access(AccessKind::Close(AccessMode::Write)) => ev.paths.first(),
            _ => None,
        };
        let Some((p, (m, t, kind))) = path.and_then(|p| Some((p, parse(p)?))) else {
            return;
        };
        if matches!(kind, Kind::Turn) {
            let _ = tx.blocking_send(WatchMsg::Turn(m, t));
            return;
        }
        buf.clear();
        if File::open(p)
            .and_then(|mut f| f.read_to_end(&mut buf))
            .is_err()
        {
            return;
        }
        let msg = match kind {
            Kind::Turn => unreachable!("handled without reading the file"),
            Kind::Result => match serde_json::from_slice::<WorkerResult>(&buf) {
                Ok(r) => WatchMsg::Result(m, t, r),
                Err(e) => WatchMsg::BadResult(m, t, e.to_string().into()),
            },
            Kind::Ask => {
                #[derive(Deserialize)]
                struct Ask<'a> {
                    #[serde(borrow)]
                    question: Cow<'a, str>,
                }
                let q: Box<str> = match serde_json::from_slice::<Ask>(&buf) {
                    Ok(a) => a.question.into(),
                    Err(_) => String::from_utf8_lossy(&buf).into(),
                };
                WatchMsg::Ask(m, t, q)
            }
        };
        let _ = tx.blocking_send(msg);
    })?;
    w.watch(&missions, RecursiveMode::Recursive)?;
    Ok(w)
}

/// `.../missions/<m>/tasks/<t>/{result,ask}.json`
fn parse(p: &Path) -> Option<(MissionId, TaskId, Kind)> {
    let kind = match p.file_name()?.to_str()? {
        "result.json" => Kind::Result,
        "ask.json" => Kind::Ask,
        "turn.done" => Kind::Turn,
        _ => return None,
    };
    let num = |p: &Path| p.file_name()?.to_str()?.parse::<u32>().ok();
    let tdir = p.parent()?;
    let tasks = tdir.parent()?;
    if tasks.file_name()? != "tasks" {
        return None;
    }
    let m = MissionId(num(tasks.parent()?)?);
    let t = TaskId(num(tdir)?);
    (t.mission() == m).then_some((m, t, kind))
}
