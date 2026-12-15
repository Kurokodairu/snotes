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
    /// Width the user dragged the sidebar to, in logical pixels. None keeps
    /// the default. Narrow windows may show it narrower.
    pub sidebar_width: Option<u32>,
    /// User-placed palette in logical canvas pixels. None follows the layout.
    pub palette_position: Option<(i32, i32)>,
    /// Light or dark, or whatever the system says.
    pub appearance: Appearance,
    /// Mouse and finger draw instead of moving the page (the pen always draws).
    pub pointer_draw: bool,
    /// Sections the user folded shut, as `<notebook id>/<section id>`.
    pub closed_sections: Vec<String>,
    /// The four saved pens in the header.
    pub pen_presets: Vec<PenPreset>,
    /// The colour last picked with the custom swatch (red, green, blue).
    pub custom_colour: Option<[f32; 3]>,
    /// Paper pattern for all pages (a view setting, not stored in pages).
    pub paper: PaperPattern,
    /// How the pen feels: pressure, smoothing, eraser and second button.
    pub ink: InkSettings,
    /// Send handwriting to the transcription service in the background
    /// (opt-in: it uploads the ink).
    pub transcribe: bool,
}

/// Pen feel settings for this machine (the pen differs between machines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InkSettings {
    pub pressure: PenPressure,
    /// Smooth the pen's path while writing (rnote's modelled path); off
    /// keeps the raw points.
    pub smoothing: bool,
    pub eraser: EraserMode,
    /// What the pen's second button does while held.
    pub side_button: SideButton,
}

impl Default for InkSettings {
    fn default() -> Self {
        Self {
            pressure: PenPressure::Off,
            smoothing: true,
            eraser: EraserMode::WholeStrokes,
            side_button: SideButton::Select,
        }
    }
}

/// How hard the pen has to press for a full-width line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PenPressure {
    /// Pressure is ignored: every line is the chosen width. Handwriting
    /// stays even, which is what notes need.
    #[default]
    Off,
    /// A light touch already gives a thick line.
    Light,
    /// Width follows pressure.
    Normal,
    /// Only a firm press gives a thick line.
    Firm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EraserMode {
    /// Touching a stroke removes all of it.
    #[default]
    WholeStrokes,
    /// Only the part under the eraser goes; the rest is split off.
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideButton {
    /// The stroke selects ink (lasso).
    #[default]
    Select,
    /// The stroke erases.
    Erase,
    /// The button is ignored: the pen writes.
    Nothing,
}

/// One saved pen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PenPreset {
    /// A highlighter rather than a pen.
    pub highlighter: bool,
    /// Red, green, blue; `None` is the scheme's default (white on dark paper,
    /// black on white paper), so it follows the scheme.
    pub colour: Option<[f32; 3]>,
    pub width: f64,
}

pub const PRESET_SLOTS: usize = 4;

/// The pens a fresh install has: fine, medium, bold, yellow highlighter.
pub fn default_presets() -> [PenPreset; PRESET_SLOTS] {
    let pen = |width| PenPreset {
        highlighter: false,
        colour: None,
        width,
    };
    [
        pen(1.5),
        pen(2.5),
        pen(4.0),
        PenPreset {
            highlighter: true,
            colour: Some([1.0, 0.85, 0.0]),
            width: 2.0,
        },
    ]
}

/// Exactly four presets: missing slots get their default, extras are dropped.
pub fn fixed_presets(saved: &[PenPreset]) -> [PenPreset; PRESET_SLOTS] {
    let mut presets = default_presets();
    for (slot, saved) in presets.iter_mut().zip(saved) {
        *slot = *saved;
    }
    presets
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaperPattern {
    #[default]
    Plain,
    Squared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            last_page: None,
            notebook: None,
            section: None,
            sidebar_hidden: false,
            sidebar_width: None,
            palette_position: None,
            appearance: Appearance::System,
            pointer_draw: false,
            closed_sections: Vec::new(),
            pen_presets: default_presets().to_vec(),
            custom_colour: None,
            paper: PaperPattern::Plain,
            ink: InkSettings::default(),
            transcribe: false,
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

/// Per-machine export settings, in `export.json` beside `state.json`. Kept
/// out of [`UiState`] because the sidebar owns that file and writes its whole
/// copy back on every change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    #[serde(default = "schema")]
    pub schema: u32,
    /// The Obsidian vault the Markdown export writes into (under `SnoteS/`).
    pub obsidian_vault: Option<PathBuf>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            obsidian_vault: None,
        }
    }
}

/// `export.json` next to [`state_path`].
pub fn export_settings_path() -> PathBuf {
    state_path().with_file_name("export.json")
}

/// The saved export settings, or the defaults if there are none or they
/// cannot be read.
pub fn load_export_settings(path: &Path) -> ExportSettings {
    load_json(path).unwrap_or_default()
}

pub fn save_export_settings(path: &Path, settings: &ExportSettings) -> Result<(), String> {
    save_json(path, settings).map_err(|e| e.to_string())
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
            sidebar_width: Some(340),
            palette_position: Some((245, 80)),
            appearance: Appearance::Dark,
            pointer_draw: true,
            closed_sections: vec!["fys230/exercises".into()],
            pen_presets: vec![
                PenPreset {
                    highlighter: false,
                    colour: Some([0.1, 0.3, 0.9]),
                    width: 3.5,
                },
                default_presets()[1],
                default_presets()[2],
                default_presets()[3],
            ],
            custom_colour: Some([0.5, 0.25, 0.75]),
            paper: PaperPattern::Squared,
            ink: InkSettings {
                pressure: PenPressure::Firm,
                smoothing: false,
                eraser: EraserMode::Partial,
                side_button: SideButton::Erase,
            },
            transcribe: true,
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
        assert_eq!(state.palette_position, None);
        assert_eq!(state.sidebar_width, None);
        assert_eq!(state.last_page, None);
        assert_eq!(state.appearance, Appearance::System);
        assert!(!state.pointer_draw);
        assert!(state.closed_sections.is_empty());
        assert_eq!(state.pen_presets, default_presets().to_vec());
        assert_eq!(state.custom_colour, None);
        assert_eq!(state.paper, PaperPattern::Plain);
        assert_eq!(state.ink, InkSettings::default());
    }

    #[test]
    fn old_state_files_get_todays_pen_behaviour() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.json");
        // A state file from before the ink settings existed.
        fs::write(
            &path,
            r#"{"schema": 2, "pointer_draw": true, "paper": "squared", "pen_presets": []}"#,
        )
        .unwrap();
        let ink = load(&path).ink;
        assert_eq!(ink.pressure, PenPressure::Off);
        assert!(ink.smoothing);
        assert_eq!(ink.eraser, EraserMode::WholeStrokes);
        assert_eq!(ink.side_button, SideButton::Select);
        // A partly written ink block keeps the defaults for the rest.
        fs::write(&path, r#"{"schema": 2, "ink": {"eraser": "partial"}}"#).unwrap();
        let ink = load(&path).ink;
        assert_eq!(ink.eraser, EraserMode::Partial);
        assert!(ink.smoothing);
        assert_eq!(ink.side_button, SideButton::Select);
    }

    #[test]
    fn old_state_files_leave_transcription_off() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.json");
        fs::write(&path, r#"{"schema": 2, "pointer_draw": true, "ink": {}}"#).unwrap();
        assert!(!load(&path).transcribe);
        fs::write(&path, r#"{"schema": 2, "transcribe": true}"#).unwrap();
        assert!(load(&path).transcribe);
    }

    #[test]
    fn the_default_pens_follow_the_scheme_and_short_lists_are_filled_up() {
        let defaults = default_presets();
        assert!(defaults[..3]
            .iter()
            .all(|p| !p.highlighter && p.colour.is_none()));
        assert!(defaults[3].highlighter && defaults[3].colour.is_some());
        let one = [PenPreset {
            highlighter: false,
            colour: Some([0.0, 1.0, 0.0]),
            width: 9.0,
        }];
        let fixed = fixed_presets(&one);
        assert_eq!(fixed[0], one[0]);
        assert_eq!(fixed[1..], defaults[1..]);
        assert_eq!(fixed_presets(&[defaults[3]; 7])[0], defaults[3]);
    }

    #[test]
    fn export_settings_round_trip_and_old_or_missing_files_have_no_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("snotes/export.json");
        assert_eq!(load_export_settings(&path), ExportSettings::default());
        assert_eq!(load_export_settings(&path).obsidian_vault, None);
        // A file written before the vault setting existed, or by a newer
        // version with more fields.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"schema": 2}"#).unwrap();
        assert_eq!(load_export_settings(&path).obsidian_vault, None);
        fs::write(
            &path,
            r#"{"schema": 2, "later": true, "obsidian_vault": "/v"}"#,
        )
        .unwrap();
        assert_eq!(
            load_export_settings(&path).obsidian_vault,
            Some(PathBuf::from("/v"))
        );
        let settings = ExportSettings {
            obsidian_vault: Some("/home/x/Obsidian/Studier".into()),
            ..ExportSettings::default()
        };
        save_export_settings(&path, &settings).unwrap();
        assert_eq!(load_export_settings(&path), settings);
        assert!(export_settings_path().ends_with("snotes/export.json"));
    }

    #[test]
    fn the_state_path_ends_in_snotes_state_json() {
        assert!(state_path().ends_with("snotes/state.json"));
    }
}
