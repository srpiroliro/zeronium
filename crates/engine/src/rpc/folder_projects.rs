//! `CreateFolderProject`: add a folder on this device as a project, as the desktop's
//! "Add project" does, for the `zeronium project add` CLI and the `add_project` agent
//! tool. It runs on the device that has the folder (forwarded there with
//! `targetDeviceId`), so the folder is checked where it lives: it must exist, and git is
//! detected there. A folder that already is a project on this device is handed back.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::json;
use zeronium_rpc::{RpcError, RpcReply, parse_params};

use super::EngineRpc;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    path: String,
    #[serde(default)]
    name: Option<String>,
}

const MAX_NAME_CHARS: usize = 120;

/// `path` as this device writes it: `~` is the home folder, anything else must be
/// absolute (a relative path means nothing to an engine). Trailing separators go.
fn folder_path(path: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Give the folder's path".into());
    }
    let expanded = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = home.ok_or("This device has no home folder to start `~` from")?;
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(path),
    };
    if !expanded.is_absolute() {
        return Err(format!("Give the folder's full path (from / or ~), not {path:?}"));
    }
    let text = expanded.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    Ok(PathBuf::from(if trimmed.is_empty() || trimmed.ends_with(':') { &*text } else { trimmed }))
}

fn project_name(name: Option<&str>) -> Result<Option<String>, String> {
    let Some(name) = name else { return Ok(None) };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Ok(None);
    }
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err("That project name is too long".into());
    }
    Ok(Some(name))
}

impl EngineRpc {
    pub(super) async fn create_folder_project(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        let p: Params = parse_params(params)?;
        let home = crate::repos::session_home_dir().ok();
        let path = folder_path(&p.path, home.as_deref()).map_err(RpcError::BadParams)?;
        let name = project_name(p.name.as_deref()).map_err(RpcError::BadParams)?;
        let (is_dir, git) = {
            let path = path.clone();
            tokio::task::spawn_blocking(move || (path.is_dir(), path.join(".git").exists()))
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
        };
        if !is_dir {
            return Err(RpcError::Failed(format!("There's no folder at {} on this device", path.display())));
        }
        let device_id = self.doc_host.device_id().to_owned();
        let path = path.to_string_lossy().into_owned();
        let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
        let existing = self
            .workspace
            .read_spaces()
            .map_err(failed)?
            .into_iter()
            .find(|s| s.device_id == device_id && s.path == path);
        let (space, existed) = match existing {
            Some(space) => (space, true),
            None => {
                let id = crate::new_id();
                self.workspace
                    .create_space(&id, &device_id, &path, name, git)
                    .map_err(failed)?;
                let space = self
                    .workspace
                    .space(&id)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed("The project was added but can't be read back".into()))?;
                (space, false)
            }
        };
        let mut reply = serde_json::to_value(&space).map_err(|e| RpcError::Failed(e.to_string()))?;
        reply["existed"] = json!(existed);
        RpcReply::value(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_path_is_full_or_starts_at_home() {
        let home = Path::new("/home/sam");
        let ok = |p: &str| folder_path(p, Some(home)).unwrap().to_string_lossy().into_owned();
        assert_eq!(ok("/work/app/"), "/work/app");
        assert_eq!(ok("  /work/app  "), "/work/app");
        assert_eq!(ok("~"), "/home/sam");
        assert_eq!(ok("~/code/app"), "/home/sam/code/app");
        assert_eq!(ok("/"), "/");
        assert!(folder_path("code/app", Some(home)).is_err());
        assert!(folder_path("~sam/app", Some(home)).is_err());
        assert!(folder_path("", Some(home)).is_err());
        assert!(folder_path("~/x", None).is_err());
    }

    #[test]
    fn a_name_is_tidied_or_left_to_the_folder() {
        assert_eq!(project_name(None).unwrap(), None);
        assert_eq!(project_name(Some("  ")).unwrap(), None);
        assert_eq!(project_name(Some(" My   app ")).unwrap().as_deref(), Some("My app"));
        assert!(project_name(Some(&"x".repeat(121))).is_err());
        assert!(project_name(Some("a\u{7}b")).is_err());
    }
}
