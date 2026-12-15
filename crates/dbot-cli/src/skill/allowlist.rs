//! OMP hides skills that `skills.includeSkills` in `config.yml` does not list. Edit that
//! list line by line (no YAML round-trip) so comments, order and quoting stay untouched.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const NAME: &str = "dbot";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    Allowed,
    NotListed,
    /// No `skills.includeSkills` list, or one shape this editor does not handle (multi-line
    /// flow list, scalar): never edited.
    NoAllowlist,
}

impl State {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::NotListed => "not listed",
            Self::NoAllowlist => "no allowlist",
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn skippable(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// `value # comment` -> `value`.
fn strip_comment(value: &str) -> &str {
    let end = value.find(" #").unwrap_or(value.len());
    value[..end].trim()
}

fn unquote(item: &str) -> &str {
    let item = strip_comment(item);
    item.strip_prefix('"')
        .and_then(|i| i.strip_suffix('"'))
        .or_else(|| item.strip_prefix('\'').and_then(|i| i.strip_suffix('\'')))
        .unwrap_or(item)
}

/// `*` matches any run of characters.
fn glob(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn listed<'a>(mut items: impl Iterator<Item = &'a str>) -> bool {
    items.any(|item| glob(unquote(item), NAME))
}

/// The value after `name:` on a `name: value` line.
fn key<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.trim_end()
        .trim_start_matches(' ')
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(':'))
        .map(strip_comment)
}

/// The state of the list in `text`, and the text with `dbot` added when it is `NotListed`.
fn check(text: &str) -> (State, Option<String>) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let Some(skills) = lines
        .iter()
        .position(|l| indent(l) == 0 && key(l, "skills") == Some(""))
    else {
        return (State::NoAllowlist, None);
    };
    let end = lines[skills + 1..]
        .iter()
        .position(|l| !skippable(l) && indent(l) == 0)
        .map_or(lines.len(), |n| skills + 1 + n);
    let Some(at) = (skills + 1..end).find(|&i| key(lines[i], "includeSkills").is_some()) else {
        return (State::NoAllowlist, None);
    };
    let key_indent = indent(lines[at]);
    let value = key(lines[at], "includeSkills").unwrap_or_default();

    if let Some(flow) = value.strip_prefix('[') {
        let Some(inner) = flow.strip_suffix(']') else {
            return (State::NoAllowlist, None);
        };
        if listed(inner.split(',')) {
            return (State::Allowed, None);
        }
        let line = lines[at];
        let code = &line[..line.find(" #").unwrap_or(line.len())];
        let close = code.rfind(']').expect("flow list closes on its line");
        let sep = if inner.trim().is_empty() || inner.trim_end().ends_with(',') {
            ""
        } else {
            ", "
        };
        let mut edited = lines.concat();
        let offset = lines[..at].iter().map(|l| l.len()).sum::<usize>() + close;
        edited.insert_str(offset, &format!("{sep}{NAME}"));
        return (State::NotListed, Some(edited));
    }
    if !matches!(value, "" | "null" | "~") {
        return (State::NoAllowlist, None);
    }

    let mut items = Vec::new();
    let mut last = at;
    let mut item_indent = key_indent + 2;
    for (i, line) in lines.iter().enumerate().take(end).skip(at + 1) {
        if skippable(line) {
            continue;
        }
        let trimmed = line.trim_end().trim_start_matches(' ');
        if indent(line) < key_indent || !(trimmed == "-" || trimmed.starts_with("- ")) {
            break;
        }
        if items.is_empty() {
            item_indent = indent(line);
        }
        items.push(trimmed[1..].trim_start());
        last = i;
    }
    if listed(items.into_iter()) {
        return (State::Allowed, None);
    }
    let mut edited = String::with_capacity(text.len() + 16);
    for (i, line) in lines.iter().enumerate() {
        edited.push_str(line);
        if i == last {
            if !line.ends_with('\n') {
                edited.push('\n');
            }
            edited.push_str(&format!("{:item_indent$}- {NAME}\n", ""));
        }
    }
    (State::NotListed, Some(edited))
}

pub(super) fn state(path: &Path) -> io::Result<State> {
    Ok(match fs::read_to_string(path) {
        Ok(text) => check(&text).0,
        Err(err) if err.kind() == io::ErrorKind::NotFound => State::NoAllowlist,
        Err(err) => return Err(err),
    })
}

/// Adds `dbot` when the list exists and lacks it; returns the backup it made first.
pub(super) fn add(path: &Path) -> io::Result<Option<PathBuf>> {
    let Some(path) = fs::canonicalize(path).ok() else {
        return Ok(None);
    };
    let (state, edited) = check(&fs::read_to_string(&path)?);
    let (State::NotListed, Some(edited)) = (state, edited) else {
        return Ok(None);
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut name = path.file_name().map(ToOwned::to_owned).unwrap_or_default();
    name.push(format!(".dbot-bak-{secs}"));
    let backup = path.with_file_name(name);
    fs::copy(&path, &backup)?;
    let dir = path.parent().expect("config file has a parent directory");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(edited.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(&path)?.permissions())?;
    file.persist(&path).map_err(|e| e.error)?;
    Ok(Some(backup))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "model: x\nskills:\n  enableClaudeUser: true # keep\n  includeSkills:\n    - a # why\n    - 'b'\n    # trailing note\n\n  other: 1\nnext: 2\n";

    fn added(text: &str) -> String {
        let (state, edited) = check(text);
        assert_eq!(state, State::NotListed);
        edited.unwrap()
    }

    #[test]
    fn appends_after_the_last_item_and_keeps_everything_else() {
        assert_eq!(
            added(BLOCK),
            BLOCK.replace("    - 'b'\n", "    - 'b'\n    - dbot\n")
        );
    }

    #[test]
    fn already_listed_by_name_quote_or_glob_is_untouched() {
        for item in ["dbot", "\"dbot\"", "'d*'", "*", "db*t # c"] {
            let text = format!("skills:\n  includeSkills:\n    - x\n    - {item}\n");
            assert_eq!(check(&text), (State::Allowed, None), "{item}");
        }
        assert_eq!(
            check("skills:\n  includeSkills: [x, dbot]\n").0,
            State::Allowed
        );
        assert_eq!(
            check("skills:\n  includeSkills:\n  - dbot\n").0,
            State::Allowed
        );
    }

    #[test]
    fn absent_key_or_section_means_no_allowlist() {
        for text in [
            "",
            "model: x\n",
            "skills:\n  enableClaudeUser: true\n",
            "other:\n  includeSkills:\n    - a\n",
            "skills:\n  includeSkills: all\n",
        ] {
            assert_eq!(check(text), (State::NoAllowlist, None), "{text:?}");
        }
    }

    #[test]
    fn flow_list_gets_one_more_item_in_place() {
        assert_eq!(
            added("skills:\n  includeSkills: [a, \"b\"] # c\nx: 1\n"),
            "skills:\n  includeSkills: [a, \"b\", dbot] # c\nx: 1\n"
        );
        assert_eq!(
            added("skills:\n  includeSkills: []\n"),
            "skills:\n  includeSkills: [dbot]\n"
        );
        assert_eq!(
            check("skills:\n  includeSkills: [a,\n    b]\n").0,
            State::NoAllowlist
        );
    }

    #[test]
    fn empty_block_and_same_indent_items_and_missing_final_newline() {
        assert_eq!(
            added("skills:\n  includeSkills:\n  other: 1\n"),
            "skills:\n  includeSkills:\n    - dbot\n  other: 1\n"
        );
        assert_eq!(
            added("skills:\n  includeSkills:\n  - a"),
            "skills:\n  includeSkills:\n  - a\n  - dbot\n"
        );
    }

    #[test]
    fn add_backs_up_edits_once_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yml");
        fs::write(&path, BLOCK).unwrap();
        let backup = add(&path).unwrap().unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), BLOCK);
        assert_eq!(state(&path).unwrap(), State::Allowed);
        let once = fs::read_to_string(&path).unwrap();
        assert_eq!(add(&path).unwrap(), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), once);
        assert_eq!(
            state(&dir.path().join("none.yml")).unwrap(),
            State::NoAllowlist
        );
    }
}
