//! Studio's own settings: how the window behaves, the macro library, and
//! which profile each app switches to.  The daemon keeps everything about
//! the devices themselves.

use crate::layout::Variant;
use openrazer_studio_core::i18n::Lang;
use openrazer_studio_core::widgets::Look;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A library selection identifies the actual executable, even when two games
/// use the same file name. Old/manual rules still match by file name alone.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct GameTarget {
    pub name: String,
    pub path: PathBuf,
}

impl GameTarget {
    pub fn exe(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
    }
}

pub fn same_target(exe: &str, game: Option<&GameTarget>, other_exe: &str, other_game: Option<&GameTarget>) -> bool {
    match (game, other_game) {
        (Some(a), Some(b)) => openrazer_studio_core::games::path_key(&a.path) == openrazer_studio_core::games::path_key(&b.path),
        (None, None) => exe.eq_ignore_ascii_case(other_exe),
        _ => false,
    }
}

pub fn target_label(exe: &str, game: Option<&GameTarget>) -> String {
    game.map_or_else(|| exe.to_owned(), |g| format!("{} ({exe})", g.name))
}

/// "When `exe` is in front, `serial` shows `profile`."
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppRule {
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameTarget>,
    pub serial: String,
    pub profile: String,
}

/// A temporary output EQ for an executable. The ten bands are a snapshot
/// when the rule is created, independent of the current full audio profile.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GameEqRule {
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameTarget>,
    pub serial: String,
    pub preset: String,
    pub bands: Vec<i64>,
}

impl GameEqRule {
    pub fn request(&self) -> Value {
        serde_json::json!({"enabled": true, "preset": self.preset, "bands": self.bands})
    }
}

/// A macro kept in the library, ready to put on any key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LibraryMacro {
    pub name: String,
    /// A binding as the daemon stores it: `{"type": "keys", "events": [...]}`, etc.
    pub action: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Lang,
    /// How pages are drawn: a list or cards. Both are offered while people
    /// vote on which to keep.
    pub look: Look,
    pub close_to_tray: bool,
    pub check_updates: bool,
    /// Which colour each device is, by serial, for those that cannot say.
    pub colours: BTreeMap<String, String>,
    /// A keyboard layout chosen by hand, by serial, over the one worked out.
    pub key_layouts: BTreeMap<String, Variant>,
    pub auto_switch: bool,
    pub app_rules: Vec<AppRule>,
    pub playback_eq_auto_switch: bool,
    pub game_eq_rules: Vec<GameEqRule>,
    /// What each device goes back to when no app with a rule is in front.
    pub default_profiles: BTreeMap<String, String>,
    pub macros: Vec<LibraryMacro>,
    /// Brightness before "Lights off", by serial and zone, to put back.
    pub lights_before: BTreeMap<String, BTreeMap<String, f64>>,
    /// The effect before "Lights off" of zones with no brightness, only on
    /// and off (the DeathAdder 3.5G, issue #29), by serial and zone.
    pub effects_before: BTreeMap<String, BTreeMap<String, String>>,
    pub recent_colours: Vec<[u8; 3]>,
    /// Games given the stand-in for Razer's Chroma SDK DLL, by their program.
    pub chroma_games: Vec<String>,
    /// The name each device has in the tray, by serial, where it isn't its own.
    pub tray_names: BTreeMap<String, String>,
    /// Devices left out of the tray, by serial.
    pub tray_hidden: BTreeSet<String>,
    /// Each device in the tray also has an icon of its own with its charge
    /// on it (issue #45).
    pub tray_battery_icons: bool,
    pub low_battery_warning: bool,
    /// The charge, in percent, the warning comes at.
    pub low_battery_warn_at: u8,
    /// The charge a device has to be charged past to be warned about again.
    pub low_battery_rearm_at: u8,
    /// Whether the warning is a window of Studio's, and for how many seconds.
    pub low_battery_popup: bool,
    pub low_battery_popup_seconds: u16,
    /// Whether it is a Windows notification, too or instead.
    pub low_battery_system_notification: bool,
    /// Show a mouse's DPI and profile changes on screen for a moment
    /// (issue #60). An experiment, so off unless switched on.
    pub osd: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: Lang::System,
            look: Look::default(),
            close_to_tray: true,
            check_updates: true,
            colours: BTreeMap::new(),
            key_layouts: BTreeMap::new(),
            auto_switch: true,
            app_rules: Vec::new(),
            playback_eq_auto_switch: true,
            game_eq_rules: Vec::new(),
            default_profiles: BTreeMap::new(),
            macros: Vec::new(),
            lights_before: BTreeMap::new(),
            effects_before: BTreeMap::new(),
            recent_colours: Vec::new(),
            chroma_games: Vec::new(),
            tray_names: BTreeMap::new(),
            tray_hidden: BTreeSet::new(),
            tray_battery_icons: false,
            low_battery_warning: true,
            low_battery_warn_at: 15,
            low_battery_rearm_at: 25,
            low_battery_popup: true,
            low_battery_popup_seconds: 10,
            low_battery_system_notification: false,
            osd: false,
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        openrazer_studio_core::paths::studio_dir().join("settings.json")
    }

    /// The saved settings; a file that will not read is set aside, not lost.
    pub fn load() -> Settings {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else { return Settings::default() };
        match serde_json::from_str(&text) {
            Ok(settings) => settings,
            Err(_) => {
                let _ = std::fs::rename(&path, path.with_extension("json.unreadable"));
                Settings::default()
            }
        }
    }

    pub fn save(&self) {
        let _ = self.save_checked();
    }

    pub fn save_checked(&self) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        openrazer_studio_core::paths::write_atomic(&Self::path(), text.as_bytes())
    }

    /// Keep a renamed profile's links and default on this device only.
    pub fn rename_profile_links(&mut self, serial: &str, old: &str, new: &str) -> bool {
        let wanted = old.to_lowercase();
        let mut changed = false;
        for rule in &mut self.app_rules {
            if rule.serial == serial && rule.profile.to_lowercase() == wanted && rule.profile != new {
                rule.profile = new.to_string();
                changed = true;
            }
        }
        if let Some(default) = self.default_profiles.get_mut(serial) {
            if default.to_lowercase() == wanted && default.as_str() != new {
                *default = new.to_string();
                changed = true;
            }
        }
        changed
    }

    pub fn remember_colour(&mut self, colour: egui::Color32) {
        let rgb = [colour.r(), colour.g(), colour.b()];
        self.recent_colours.retain(|c| *c != rgb);
        self.recent_colours.insert(0, rgb);
        self.recent_colours.truncate(8);
    }

    /// The independent playback EQ to use while this application is in front.
    pub fn game_eq_for(&self, exe: &str, path: Option<&Path>, serial: &str) -> Option<&GameEqRule> {
        if !self.playback_eq_auto_switch || exe.eq_ignore_ascii_case(openrazer_studio_core::install::APP_EXE) {
            return None;
        }
        self.game_eq_rules.iter().find(|r| r.serial == serial && path_matches(r.game.as_ref(), path))
            .or_else(|| self.game_eq_rules.iter().find(|r| r.game.is_none() && r.exe.eq_ignore_ascii_case(exe) && r.serial == serial))
    }

    /// The profile `serial` should show while `exe` is in front, if any.
    pub fn rule_for(&self, exe: &str, path: Option<&Path>, serial: &str) -> Option<&AppRule> {
        self.app_rules.iter().find(|r| r.serial == serial && path_matches(r.game.as_ref(), path))
            .or_else(|| self.app_rules.iter().find(|r| r.game.is_none() && r.exe.eq_ignore_ascii_case(exe) && r.serial == serial))
    }
}

fn path_matches(game: Option<&GameTarget>, path: Option<&Path>) -> bool {
    game.zip(path).is_some_and(|(game, path)| openrazer_studio_core::games::path_key(&game.path) == openrazer_studio_core::games::path_key(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_preserves_default_and_app_links_for_the_matching_device() {
        let mut settings = Settings { app_rules: vec![
            AppRule { exe: "game.exe".into(), game: None, serial: "headset".into(), profile: "Music".into() },
            AppRule { exe: "player.exe".into(), game: None, serial: "headset".into(), profile: "MUSIC".into() },
            AppRule { exe: "game.exe".into(), game: None, serial: "keyboard".into(), profile: "Music".into() },
            AppRule { exe: "other.exe".into(), game: None, serial: "headset".into(), profile: "Other".into() },
        ], ..Settings::default() };
        settings.default_profiles.insert("headset".into(), "Music".into());
        settings.default_profiles.insert("keyboard".into(), "Music".into());
        assert!(settings.rename_profile_links("headset", "Music", "New name"));
        assert_eq!(settings.rule_for("game.exe", None, "headset").unwrap().profile, "New name");
        assert_eq!(settings.rule_for("player.exe", None, "headset").unwrap().profile, "New name");
        assert_eq!(settings.rule_for("game.exe", None, "keyboard").unwrap().profile, "Music");
        assert_eq!(settings.rule_for("other.exe", None, "headset").unwrap().profile, "Other");
        assert_eq!(settings.default_profiles["headset"], "New name");
        assert_eq!(settings.default_profiles["keyboard"], "Music");
        assert!(!settings.rename_profile_links("headset", "Music", "New name"));
    }

    #[test]
    fn library_rules_match_exact_paths_before_legacy_names() {
        let mut settings: Settings = serde_json::from_str(r#"{"app_rules":[{"exe":"game.exe","serial":"h","profile":"Old"}]}"#).unwrap();
        let target = GameTarget { name: "Game".into(), path: PathBuf::from(r"D:\Games\One\game.exe") };
        settings.app_rules.push(AppRule { exe: "game.exe".into(), game: Some(target.clone()), serial: "h".into(), profile: "One".into() });
        settings.game_eq_rules.push(GameEqRule { exe: "game.exe".into(), game: Some(target), serial: "h".into(), preset: "game".into(), bands: vec![0;10] });
        assert_eq!(settings.rule_for("game.exe", Some(Path::new(r"d:\games\ONE\GAME.exe")), "h").unwrap().profile, "One");
        assert_eq!(settings.rule_for("game.exe", Some(Path::new(r"D:\Games\Two\game.exe")), "h").unwrap().profile, "Old");
        assert!(settings.game_eq_for("game.exe", Some(Path::new(r"D:\Games\Two\game.exe")), "h").is_none());
        assert!(settings.game_eq_for("game.exe", Some(Path::new(r"D:\Games\One\game.exe")), "h").is_some());
        let restored: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored.app_rules, settings.app_rules);
        assert_eq!(restored.game_eq_rules, settings.game_eq_rules);
    }

    #[test]
    fn an_older_or_partial_file_fills_in_the_rest() {
        let settings: Settings = serde_json::from_str(r#"{"close_to_tray": false, "language": "ru"}"#).unwrap();
        assert!(!settings.close_to_tray);
        assert_eq!(settings.language, Lang::Ru);
        assert!(settings.check_updates && settings.auto_switch);
        assert!(!settings.osd, "on-screen hints stay off until asked for");
        assert!(!Settings::default().osd);
    }

    #[test]
    fn recent_colours_keep_the_newest_eight_once_each() {
        let mut settings = Settings::default();
        for i in 0..10u8 {
            settings.remember_colour(egui::Color32::from_rgb(i, 0, 0));
        }
        settings.remember_colour(egui::Color32::from_rgb(5, 0, 0));
        assert_eq!(settings.recent_colours.len(), 8);
        assert_eq!(settings.recent_colours[0], [5, 0, 0]);
        assert_eq!(settings.recent_colours.iter().filter(|c| **c == [5, 0, 0]).count(), 1);
    }
}
