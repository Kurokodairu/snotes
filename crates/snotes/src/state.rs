//! Per-machine UI state: which page was open, the sidebar selection, whether
//! the sidebar is hidden. Lives under `$XDG_STATE_HOME/snotes`, not in the
//! synced library, so each machine keeps its own place. Losing it is harmless.

use crate::store::{load_json, save_json, SCHEMA};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn schema() -> u32 {
    SCHEMA
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    #[serde(default = "schema")]
    pub schema: u32,
    /// Folder of the page that was open.
    pub last_page: Option<PathBuf>,
    /// Folder ids of the selected notebook and section.
    pub notebook: Option<String>,
    pub section: Option<String>,
    pub sidebar_hidden: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            last_page: None,
            notebook: None,
            section: None,
            sidebar_hidden: false,
        }
    }
}

/// `$XDG_STATE_HOME/snotes/state.json`, else `~/.local/state/snotes/state.json`.
pub fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("snotes").join("state.json")
}

/// The saved state, or the defaults if there is none or it cannot be read.
pub fn load(path: &Path) -> UiState {
    load_json(path).unwrap_or_default()
}

pub fn save(path: &Path, state: &UiState) -> Result<(), String> {
    save_json(path, state).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn missing_or_broken_state_gives_the_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(load(&tmp.path().join("none.json")), UiState::default());
        let bad = tmp.path().join("bad.json");
        fs::write(&bad, "{ nope").unwrap();
        assert_eq!(load(&bad), UiState::default());
        fs::write(&bad, r#"{"schema": 99}"#).unwrap();
        assert_eq!(
            load(&bad),
            UiState::default(),
            "a newer file is ignored, not fatal"
        );
    }

    #[test]
    fn state_round_trips_and_creates_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("deep/er/state.json");
        let state = UiState {
            last_page: Some("/home/x/SnoteS/fys230/lectures/2026-10-12-a".into()),
            notebook: Some("fys230".into()),
            section: Some("lectures".into()),
            sidebar_hidden: true,
            ..UiState::default()
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
    }

    #[test]
    fn unknown_or_missing_fields_do_not_break_loading() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.json");
        fs::write(
            &path,
            r#"{"schema": 1, "sidebar_hidden": true, "future": 5}"#,
        )
        .unwrap();
        let state = load(&path);
        assert!(state.sidebar_hidden);
        assert_eq!(state.last_page, None);
    }

    #[test]
    fn the_state_path_ends_in_snotes_state_json() {
        assert!(state_path().ends_with("snotes/state.json"));
    }
}
