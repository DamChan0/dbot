use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dbot_core::{TaskId, WsId};
use dbotd::paths::Paths;
use serde_json::json;
use tauri::{AppHandle, Manager, State};

// A path from the webview alone must not grant asset access or trigger an OS launch.
enum Origin {
    Chat(PathBuf),
    Result {
        dir: PathBuf,
        files: serde_json::Value,
    },
}

impl Origin {
    fn load(paths: &Paths, workspace: Option<WsId>, task: Option<TaskId>) -> Result<Self, String> {
        match (workspace, task) {
            (Some(ws), None) => {
                let dir = paths.ws_dir(ws).join("files");
                if dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    Ok(Self::Chat(dir))
                } else {
                    Err("첨부 폴더가 없습니다".into())
                }
            }
            (None, Some(task)) => {
                let mission = task.mission();
                let snapshot = super::roundtrip(&paths.socket, &json!({"op": "snapshot"}))?;
                let files = snapshot["missions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|m| m["id"] == mission.0)
                    .and_then(|m| m["tasks"].as_array())
                    .and_then(|tasks| tasks.iter().find(|t| t["id"] == task.0))
                    .and_then(|t| t.pointer("/result/files"))
                    .cloned()
                    .ok_or("작업 결과에 첨부 파일이 없습니다")?;
                Ok(Self::Result {
                    dir: paths.task_dir(mission, task),
                    files,
                })
            }
            _ => Err("메시지나 작업 결과가 필요합니다".into()),
        }
    }

    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        let path = Path::new(raw);
        let canonical = match self {
            Self::Chat(dir) => {
                if path.parent()? != dir || !path.symlink_metadata().ok()?.is_file() {
                    return None;
                }
                let file = path.canonicalize().ok()?;
                (file.parent()? == dir.canonicalize().ok()?).then_some(file)?
            }
            Self::Result { dir, files } => {
                if !files.as_array()?.iter().any(|f| f.as_str() == Some(raw)) {
                    return None;
                }
                if path.is_absolute() {
                    path.canonicalize().ok()?
                } else {
                    let dir = dir.canonicalize().ok()?;
                    let file = dir.join(path).canonicalize().ok()?;
                    file.starts_with(dir).then_some(file)?
                }
            }
        };
        canonical.is_file().then_some(canonical)
    }
}

fn image(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

#[tauri::command(async)]
pub fn attachment_previews(
    app: AppHandle,
    paths: State<'_, Paths>,
    workspace: Option<WsId>,
    task: Option<TaskId>,
    files: Vec<String>,
) -> Result<Vec<Option<String>>, String> {
    let origin = Origin::load(&paths, workspace, task)?;
    Ok(files
        .iter()
        .map(|raw| {
            let path = origin.resolve(raw).filter(|p| image(p))?;
            let url_path = path.to_str()?.to_owned();
            // Never grant a directory, an HTML file or a wildcard scope.
            app.asset_protocol_scope().allow_file(path).ok()?;
            Some(url_path)
        })
        .collect())
}

#[tauri::command(async)]
pub fn open_attachment(
    paths: State<'_, Paths>,
    workspace: Option<WsId>,
    task: Option<TaskId>,
    file: String,
) -> Result<(), String> {
    let path = Origin::load(&paths, workspace, task)?
        .resolve(&file)
        .ok_or("첨부 파일을 찾을 수 없습니다")?;
    let status = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("첨부 파일을 열 수 없습니다: {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_checks_origin_and_relative_result_stays_in_task() {
        let root = std::env::temp_dir().join(format!("dbot-gui-scope-{}", std::process::id()));
        let dir = root.join("files");
        std::fs::create_dir_all(&dir).unwrap();
        let inside = dir.join("ok.png");
        let outside = root.join("outside.png");
        std::fs::write(&inside, b"test").unwrap();
        std::fs::write(&outside, b"test").unwrap();
        let link = dir.join("link.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let chat = Origin::Chat(dir.clone());
        assert_eq!(chat.resolve(inside.to_str().unwrap()), Some(inside.clone()));
        assert!(chat.resolve(link.to_str().unwrap()).is_none());
        let result = Origin::Result {
            dir,
            files: json!(["ok.png", "../outside.png", outside]),
        };
        assert_eq!(result.resolve("ok.png"), Some(inside));
        assert!(result.resolve("../outside.png").is_none());
        assert_eq!(result.resolve(outside.to_str().unwrap()), Some(outside));
        std::fs::remove_dir_all(root).unwrap();
    }
}
