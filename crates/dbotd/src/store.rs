//! Per-mission append-only `events.jsonl`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use dbot_core::{Event, MissionId};

use crate::paths::Paths;

pub struct Store {
    paths: Paths,
    /// Open logs of active missions; closed when a mission ends, reopened on demand.
    open: Vec<(MissionId, File)>,
    buf: Vec<u8>,
}

impl Store {
    pub fn new(paths: &Paths) -> Self {
        Store {
            paths: paths.clone(),
            open: Vec::new(),
            buf: Vec::with_capacity(512),
        }
    }

    /// One `write` per event: a crash leaves at most a truncated last line. Each line is
    /// the event plus `"ts"` (unix ms), which replay ignores.
    pub fn append(&mut self, m: MissionId, ev: &Event) -> io::Result<()> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        self.buf.clear();
        write!(self.buf, "{{\"ts\":{ts}")?;
        let at = self.buf.len();
        serde_json::to_writer(&mut self.buf, ev)?;
        // The event is a JSON object: its `{` becomes the separator after "ts".
        self.buf[at] = b',';
        self.buf.push(b'\n');
        let i = match self.open.iter().position(|(id, _)| *id == m) {
            Some(i) => i,
            None => {
                let dir = self.paths.mission_dir(m);
                fs::create_dir_all(&dir)?;
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("events.jsonl"))?;
                self.open.push((m, f));
                self.open.len() - 1
            }
        };
        self.open[i].1.write_all(&self.buf)
    }

    pub fn close(&mut self, m: MissionId) {
        self.open.retain(|(id, _)| *id != m);
    }

    /// All missions' events plus the unix-ms time of each log's last event, sorted by id.
    /// Unparseable lines (a torn last write) are skipped.
    pub fn replay(paths: &Paths) -> io::Result<Vec<(MissionId, Vec<Event>, u64)>> {
        let dir = match fs::read_dir(paths.missions()) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        let mut line = String::new();
        for entry in dir {
            let entry = entry?;
            let Some(id) = entry.file_name().to_str().and_then(|s| s.parse().ok()) else {
                continue;
            };
            let Ok(f) = File::open(entry.path().join("events.jsonl")) else {
                continue;
            };
            let mut r = BufReader::new(f);
            let mut events = Vec::new();
            let mut last = 0;
            loop {
                line.clear();
                if r.read_line(&mut line)? == 0 {
                    break;
                }
                match serde_json::from_str(line.trim_end()) {
                    Ok(ev) => {
                        events.push(ev);
                        last = line_ts(&line).unwrap_or(last);
                    }
                    Err(e) => eprintln!("dbotd: mission {id}: skipping bad event line: {e}"),
                }
            }
            out.push((MissionId(id), events, last));
        }
        out.sort_by_key(|(id, ..)| *id);
        Ok(out)
    }

    /// The id the next mission gets: ids are never reused, even after the newest
    /// mission's directory was deleted.
    pub fn next_id(paths: &Paths) -> u32 {
        fs::read_to_string(paths.state.join("next_mission"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    pub fn set_next_id(paths: &Paths, next: u32) -> io::Result<()> {
        fs::create_dir_all(&paths.state)?;
        let tmp = paths.state.join("next_mission.tmp");
        fs::write(&tmp, next.to_string())?;
        fs::rename(tmp, paths.state.join("next_mission"))
    }
}

/// The `"ts"` every line starts with (see `append`).
fn line_ts(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("{\"ts\":")?;
    rest[..rest.find(|c: char| !c.is_ascii_digit())?]
        .parse()
        .ok()
}
