//! Herdr's exec bridge is request/response, not streaming. Each call returns the
//! current snapshot if it changed, or blocks on the existing Unix subscription.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use dbotd::paths::Paths;
use serde_json::Value;

// Renew before Herdr exec's 10-minute limit, even with no events.
const LEASE: Duration = Duration::from_secs(540);

pub fn run(paths: &Paths, after: Option<u64>) -> ExitCode {
    match next(paths, after) {
        Ok(Some((revision, snapshot))) => {
            let state = serde_json::to_string(&paths.state.to_string_lossy())
                .expect("serializing state path");
            println!(
                "{{\"revision\":\"{revision}\",\"state\":{state},\"data\":{}}}",
                snapshot.trim_end()
            );
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(e) => super::fail(e),
    }
}

fn next(paths: &Paths, after: Option<u64>) -> io::Result<Option<(u64, String)>> {
    let mut sub = UnixStream::connect(&paths.socket)?;
    writeln!(sub, r#"{{"op":"subscribe"}}"#)?;
    sub.set_read_timeout(Some(LEASE))?;
    let mut reader = BufReader::new(sub);
    let mut line = String::new();
    read_line(&mut reader, &mut line)?;
    let mut digest = DefaultHasher::new();
    line.hash(&mut digest);
    let revision = digest.finish();
    if Some(revision) != after {
        return Ok(Some((revision, line)));
    }

    let until = Instant::now() + LEASE;
    loop {
        line.clear();
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        reader.get_ref().set_read_timeout(Some(remaining))?;
        match read_line(&mut reader, &mut line) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
            Ok(()) => {}
        }
        if serde_json::from_str::<Value>(&line).is_ok_and(|v| {
            v.get("event").is_some()
                || matches!(
                    v["t"].as_str(),
                    Some("MissionDeleted" | "Sessions" | "Reviewer" | "Worker")
                )
        }) {
            // Subscribe again to take an up-to-date snapshot. Do not wait on that
            // subscription, even when the event ended up not affecting the snapshot.
            return next(paths, None);
        }
    }
}

fn read_line(reader: &mut impl BufRead, line: &mut String) -> io::Result<()> {
    if reader.read_line(line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "engine disconnected",
        ));
    }
    Ok(())
}
