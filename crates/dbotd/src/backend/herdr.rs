//! Workers in herdr-core terminals via the `hc` CLI, so they show up in herdr (app, TUI)
//! and `hc attach dbot-t<task>` watches one live. Results still come back through
//! `result.json`. Finished terminals stay listed (`hc ls --all`) until a cancel removes them.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use dbot_core::SessionId;
use serde_json::{Map, Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::{Probe, SpawnSpec};

pub const HC: &str = "hc";

/// An `hc` call that takes longer (a server gone stale, `send` waiting on a person's
/// draft) fails instead of holding up the engine.
const HC_TIMEOUT: Duration = Duration::from_secs(10);

/// Worker env vars mirrored as terminal labels, so herdr views can group by mission.
const LABELS: [(&str, &str); 5] = [
    ("DBOT_MISSION", "dbot_mission"),
    ("DBOT_TASK", "dbot_task"),
    ("DBOT_ROLE", "dbot_role"),
    ("DBOT_ROUND", "dbot_round"),
    ("DBOT_SLICE", "dbot_slice"),
];

pub struct HerdrBackend {
    /// `hc`, or a stand-in in tests.
    bin: PathBuf,
    /// Terminal per `SessionId`.
    terms: Vec<Option<Term>>,
}

struct Term {
    name: Box<str>,
    /// herdr's agent status and turn as last seen, and when they last changed (or the
    /// agent was last seen `working`).
    seen: Option<(Box<str>, u64, Instant)>,
}

impl Term {
    /// When the agent last did something, from herdr's agent status in `hc ls`: `working`
    /// = now; otherwise when its status or turn last changed, as seen by this engine
    /// (`hc ls` has no `status_ms`). `None`: herdr detects no agent there.
    fn active(&mut self, t: &Value, now: Instant) -> Option<Instant> {
        let status = t["status"].as_str()?;
        let turn = t["turn"].as_u64().unwrap_or(0);
        match &self.seen {
            Some((st, tu, at)) if status != "working" && **st == *status && *tu == turn => {
                Some(*at)
            }
            _ => {
                self.seen = Some((status.into(), turn, now));
                Some(now)
            }
        }
    }
}

/// True when a herdr-core server is up (its socket exists: `hc` would start one otherwise,
/// e.g. under a test's scratch `XDG_RUNTIME_DIR`) and answers `hc ls` within 2 s.
pub fn running() -> bool {
    let sock = std::env::var_os("HC_SOCKET")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(|d| PathBuf::from(d).join("herdr-core/default.sock"))
        });
    if !sock.is_some_and(|s| s.exists()) {
        return false;
    }
    let Ok(mut child) = std::process::Command::new(HC)
        .args(["ls", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Runs `cmd` with `input` on its stdin; its stdout on success, else hc's
/// `/error/message` (or its output).
async fn output(mut cmd: Command, input: &[u8]) -> io::Result<Vec<u8>> {
    cmd.stdin(if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let run = async {
        let mut child = cmd.spawn()?;
        if let Some(mut w) = child.stdin.take() {
            w.write_all(input).await?;
        }
        child.wait_with_output().await
    };
    let out = tokio::time::timeout(HC_TIMEOUT, run)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hc did not answer in 10 s"))??;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let msg = error_message(&out.stdout).unwrap_or_else(|| {
        let raw = if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        };
        String::from_utf8_lossy(raw).trim().to_owned()
    });
    Err(io::Error::other(format!("hc: {msg}")))
}

/// `/error/message` of an hc JSON answer (CLI and JSON-RPC errors alike).
fn error_message(out: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(out).ok()?;
    Some(v.pointer("/error/message")?.as_str()?.to_owned())
}

impl HerdrBackend {
    pub fn new(bin: PathBuf) -> Self {
        HerdrBackend {
            bin,
            terms: Vec::new(),
        }
    }

    fn hc(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(args);
        c
    }

    pub fn handle(&self, s: SessionId) -> io::Result<&str> {
        self.terms
            .get(s.0 as usize)
            .and_then(|t| t.as_ref())
            .map(|t| &*t.name)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    format!("no herdr terminal known for session {s}"),
                )
            })
    }

    /// Re-attaches a session to its terminal after an engine restart.
    pub fn restore(&mut self, s: SessionId, name: &str) {
        let i = s.0 as usize;
        if self.terms.len() <= i {
            self.terms.resize_with(i + 1, || None);
        }
        self.terms[i] = Some(Term {
            name: name.into(),
            seen: None,
        });
    }

    /// `terminal.run` through `hc connect`, so the env comes along (the CLI has no
    /// `--env`; an `env` wrapper would make herdr see every worker as agent "env"):
    /// named `dbot-t<task>`, labelled, the engine's env with the spec's on top (minus
    /// variables that describe the engine's own terminal).
    pub async fn spawn(&mut self, s: SessionId, spec: &SpawnSpec<'_>) -> io::Result<()> {
        let var = |k: &str| {
            spec.env
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.as_str())
        };
        let name = match var("DBOT_TASK") {
            Some(t) => format!("dbot-t{t}"),
            None => format!("dbot-s{s}"),
        };
        let mut labels = Map::new();
        labels.insert("dbot".into(), "1".into());
        for (k, label) in LABELS {
            if let Some(v) = var(k).filter(|v| !v.is_empty()) {
                labels.insert(label.into(), v.into());
            }
        }
        // Workers see what they would under the PTY backend: the daemon's environment (API
        // keys, DBOT_FAKE_*, PATH) with the task's own variables on top. Variables that
        // describe the daemon's own terminal would mislabel the new one, so they stay out.
        let own_terminal = |k: &str| {
            ["HERDR_", "HC_", "TERM", "TMUX", "ZELLIJ"]
                .iter()
                .any(|p| k.starts_with(p))
                || matches!(k, "COLUMNS" | "LINES")
        };
        let mut env: Map<String, Value> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| !own_terminal(k))
            .map(|(k, v)| (k, v.into()))
            .collect();
        env.extend(
            spec.env
                .iter()
                .map(|(k, v)| ((*k).into(), v.as_str().into())),
        );
        let argv: Vec<&str> = spec.cmd.iter().map(|a| &**a).chain([spec.prompt]).collect();
        let mut req = json!({"jsonrpc": "2.0", "id": 1, "method": "terminal.run", "params": {
            "argv": argv,
            "cwd": spec.cwd.to_string_lossy(),
            "name": name,
            "labels": labels,
            "env": env,
            "no_parent": true,
            "outlive_parent": true,
            "no_notify": true,
        }})
        .to_string();
        req.push('\n');
        let out = output(self.hc(&["connect"]), req.as_bytes()).await?;
        if let Some(msg) = error_message(&out) {
            return Err(io::Error::other(format!("hc: {msg}")));
        }
        self.restore(s, &name);
        Ok(())
    }

    /// hc refuses once the program has exited, so text never reaches a bare shell.
    pub async fn send(&self, s: SessionId, text: &str) -> io::Result<()> {
        output(self.hc(&["send", self.handle(s)?, text]), b"")
            .await
            .map(drop)
    }

    /// Ends the program; the finished terminal stays for `hc read` and `tail`.
    pub async fn stop(&self, s: SessionId) -> io::Result<()> {
        output(self.hc(&["kill", self.handle(s)?]), b"")
            .await
            .map(drop)
    }

    /// Ends the program and removes its terminal (cancelled missions).
    pub async fn discard(&self, s: SessionId) -> io::Result<()> {
        self.stop(s).await?;
        output(self.hc(&["rm", self.handle(s)?]), b"")
            .await
            .map(drop)
    }

    /// The screen plus `lines` lines of history, as hc prints it (plain text).
    pub async fn read(&self, s: SessionId, lines: usize, out: &mut Vec<u8>) -> io::Result<()> {
        let n = lines.to_string();
        let text = output(self.hc(&["read", self.handle(s)?, "--lines", &n]), b"").await?;
        out.extend_from_slice(&text);
        Ok(())
    }

    /// One `hc ls --all` for all sessions. Alive = a live terminal of that name (names
    /// repeat across finished terminals, but only one can be live); finished or missing =
    /// dead; no list = cannot tell. Last output = the agent's last activity (`Term::active`).
    pub async fn probe(&mut self, ss: &[SessionId]) -> Vec<Probe> {
        let list = output(
            self.hc(&["ls", "--all", "--json", "--label", "dbot=1"]),
            b"",
        )
        .await
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let listed = list
            .as_ref()
            .and_then(|v| v["terminals"].as_array())
            .map(Vec::as_slice);
        let now = Instant::now();
        ss.iter()
            .map(|&s| {
                let Some(term) = self.terms.get_mut(s.0 as usize).and_then(Option::as_mut) else {
                    return Probe::DEAD;
                };
                let Some(listed) = listed else {
                    return Probe {
                        alive: None,
                        last_output: None,
                    };
                };
                match listed
                    .iter()
                    .find(|t| t["name"] == *term.name && t["state"] == "live")
                {
                    Some(t) => Probe {
                        alive: Some(true),
                        last_output: term.active(t, now),
                    },
                    None => Probe::DEAD,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A stand-in `hc`: logs each call's argv (one per line, then `---`) and answers
    /// from canned files beside it.
    fn fake_hc(dir: &Path) -> PathBuf {
        let bin = dir.join("hc");
        std::fs::write(
            &bin,
            r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$@" --- >> "$d/argv"
case "$1" in
  connect) cat > "$d/stdin"
    if grep -q dbot-tbusy "$d/stdin"; then echo '{"error":{"code":1,"message":"name taken"},"id":1}'
    else echo '{"jsonrpc":"2.0","id":1,"result":{"address":"t9"}}'; fi ;;
  ls) cat "$d/ls.json" ;;
  read) printf 'hello\nworld\n' ;;
  send) [ "$2" = dbot-t5 ] || { echo '{"error":{"kind":"finished","message":"t9 has finished"}}'; exit 11; } ;;
esac
"#,
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A test thread forking while this file was open for writing leaves the write fd in
        // that child until it execs, and exec here fails with ETXTBSY meanwhile: wait it out
        // once, then drop the probe's log line.
        while let Err(e) = std::process::Command::new(&bin).status() {
            assert_eq!(e.raw_os_error(), Some(26), "{e}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = std::fs::remove_file(dir.join("argv"));
        bin
    }

    fn calls(dir: &Path) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(dir.join("argv")).unwrap_or_default();
        log.split_terminator("---\n")
            .map(|c| c.lines().map(str::to_owned).collect())
            .collect()
    }

    #[tokio::test]
    async fn spawn_sends_name_labels_env_over_connect() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = HerdrBackend::new(fake_hc(dir.path()));
        let cmd: Vec<Box<str>> = vec!["omp".into(), "-p".into()];
        let env = [
            ("DBOT_MISSION", "1".to_string()),
            ("DBOT_TASK", "65537".to_string()),
            ("DBOT_ROLE", "impl".to_string()),
            ("DBOT_ROUND", "2".to_string()),
            ("DBOT_SLICE", String::new()),
            ("PATH", "/x/bin".to_string()),
        ];
        let spec = SpawnSpec {
            cmd: &cmd,
            cwd: Path::new("/w d"),
            prompt: "Read /t/prompt.md",
            title: "t",
            env: &env,
        };
        b.spawn(SessionId(3), &spec).await.unwrap();
        assert_eq!(b.handle(SessionId(3)).unwrap(), "dbot-t65537");
        assert_eq!(calls(dir.path())[0], ["connect"]);
        let req: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("stdin")).unwrap())
                .unwrap();
        assert_eq!(req["method"], "terminal.run");
        let mut params = req["params"].clone();
        let env = params["env"].take();
        assert_eq!(
            params,
            json!({
                "argv": ["omp", "-p", "Read /t/prompt.md"],
                "cwd": "/w d",
                "name": "dbot-t65537",
                "labels": {"dbot": "1", "dbot_mission": "1", "dbot_task": "65537",
                    "dbot_role": "impl", "dbot_round": "2"},
                "env": null,
                "no_parent": true,
                "outlive_parent": true,
                "no_notify": true,
            })
        );
        // The spec's variables win over the engine's; the rest of the engine's env (keys,
        // HOME) comes along; the engine's own terminal identity does not.
        for (k, v) in [
            ("DBOT_TASK", "65537"),
            ("DBOT_ROLE", "impl"),
            ("DBOT_SLICE", ""),
            ("PATH", "/x/bin"),
        ] {
            assert_eq!(env[k], v, "{k}");
        }
        assert_eq!(env["HOME"].as_str(), std::env::var("HOME").ok().as_deref());
        let keys: Vec<&String> = env.as_object().unwrap().keys().collect();
        assert!(
            !keys
                .iter()
                .any(|k| k.starts_with("TERM") || k.starts_with("HERDR_")),
            "{keys:?}"
        );
        // A refused run is an error and leaves no handle.
        let env = [("DBOT_TASK", "busy".to_string())];
        let spec = SpawnSpec { env: &env, ..spec };
        let e = b.spawn(SessionId(4), &spec).await.unwrap_err();
        assert_eq!(e.to_string(), "hc: name taken");
        assert!(b.handle(SessionId(4)).is_err());
    }

    #[tokio::test]
    async fn send_read_stop_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = HerdrBackend::new(fake_hc(dir.path()));
        b.restore(SessionId(0), "dbot-t5");
        b.restore(SessionId(1), "dbot-t6");
        b.send(SessionId(0), "hi there").await.unwrap();
        let e = b.send(SessionId(1), "hi").await.unwrap_err();
        assert_eq!(e.to_string(), "hc: t9 has finished");
        assert!(b.send(SessionId(7), "hi").await.is_err());
        let mut out = Vec::new();
        b.read(SessionId(0), 40, &mut out).await.unwrap();
        assert_eq!(out, b"hello\nworld\n");
        b.discard(SessionId(1)).await.unwrap();
        let c = calls(dir.path());
        assert_eq!(c[0], ["send", "dbot-t5", "hi there"]);
        assert_eq!(c[2], ["read", "dbot-t5", "--lines", "40"]);
        assert_eq!(c[3], ["kill", "dbot-t6"]);
        assert_eq!(c[4], ["rm", "dbot-t6"]);
    }

    #[tokio::test]
    async fn probe_reads_one_listing() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = HerdrBackend::new(fake_hc(dir.path()));
        for (s, n) in ["dbot-t5", "dbot-t6", "dbot-t7"].into_iter().enumerate() {
            b.restore(SessionId(s as u32), n);
        }
        let ss = [0, 1, 2, 3].map(SessionId);
        // No ls.json: the listing fails, nothing is known (except the unknown session).
        let unknown = Probe {
            alive: None,
            last_output: None,
        };
        assert_eq!(b.probe(&ss).await, [unknown, unknown, unknown, Probe::DEAD]);
        std::fs::write(
            dir.path().join("ls.json"),
            r#"{"terminals":[
                {"address":"t1","name":"dbot-t5","state":"finished","exit_code":0},
                {"address":"t2","name":"dbot-t5","state":"live","status":"working"},
                {"address":"t3","name":"dbot-t6","state":"finished","exit_code":1}]}"#,
        )
        .unwrap();
        let alive = |last_output| Probe {
            alive: Some(true),
            last_output,
        };
        let first = b.probe(&ss).await;
        assert_eq!(first[1..], [Probe::DEAD, Probe::DEAD, Probe::DEAD]);
        let working = first[0].last_output.unwrap();
        assert_eq!(
            calls(dir.path())[0],
            ["ls", "--all", "--json", "--label", "dbot=1"]
        );

        // Activity from herdr's agent status: `working` keeps it fresh; once the agent is
        // `done` the time stays where status or turn last changed; no status = unknown.
        let ls = |status: &str, turn: u32| {
            let t = format!(
                r#"{{"terminals":[{{"name":"dbot-t5","state":"live","status":{status},"turn":{turn}}}]}}"#
            );
            std::fs::write(dir.path().join("ls.json"), t).unwrap();
        };
        let last = |p: Vec<Probe>| p[0].last_output;
        ls(r#""working""#, 1);
        let w2 = last(b.probe(&ss).await).unwrap();
        assert!(w2 > working);
        ls(r#""done""#, 1);
        let done = last(b.probe(&ss).await).unwrap();
        assert!(done > w2);
        assert_eq!(
            last(b.probe(&ss).await),
            Some(done),
            "idle: clock does not move"
        );
        ls(r#""done""#, 2);
        let next_turn = last(b.probe(&ss).await).unwrap();
        assert!(next_turn > done, "a new turn is activity");
        ls("null", 2);
        assert_eq!(b.probe(&ss).await[0], alive(None));
    }
}
