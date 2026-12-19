//! Switching profiles when a game or app comes to the front.
//!
//! Runs on its own thread: the window is often hidden in the tray, and a
//! hidden window draws no frames, so nothing on the UI thread would notice.

use crate::settings::Settings;
use crate::worker::Command;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The rules, shared with the window that edits them.
pub type Rules = Arc<Mutex<Settings>>;

fn game_eq_updates(settings: &Settings, foreground: Option<&str>, devices: &[String], requested: &mut HashSet<String>) -> Vec<(String, Option<Value>)> {
    requested.retain(|serial| devices.contains(serial));
    let mut updates = Vec::new();
    for serial in devices {
        let desired = foreground.and_then(|exe| settings.game_eq_for(exe, serial));
        if let Some(rule) = desired {
            updates.push((serial.clone(), Some(rule.request())));
            requested.insert(serial.clone());
        } else if requested.remove(serial) {
            updates.push((serial.clone(), None));
        }
    }
    updates
}

pub fn spawn(rules: Rules, tx: Sender<Command>, serials: Arc<Mutex<Vec<String>>>) {
    std::thread::Builder::new()
        .name("app-watch".into())
        .spawn(move || {
            let mut last_exe = String::new();
            let mut last_settings: Option<Settings> = None;
            // What each device was last switched to, and whether a rule did it.
            let mut applied: HashMap<String, (String, bool)> = HashMap::new();
            let mut eq_requested: HashSet<String> = HashSet::new();
            loop {
                std::thread::sleep(Duration::from_millis(1000));
                let foreground = openrazer_studio_core::process::foreground_exe();
                let settings = rules.lock().unwrap().clone();
                let devices = serials.lock().unwrap().clone();
                // The EQ-only override has a short lease and must be renewed
                // even while the same game stays in front. Losing foreground
                // or disabling the rules explicitly restores the saved curve.
                for (serial, settings) in game_eq_updates(&settings, foreground.as_deref(), &devices, &mut eq_requested) {
                    let _ = tx.send(Command::PlaybackEqOverride { serial, settings, sampled_at: Instant::now() });
                }
                // Full profile switching retains its existing foreground
                // behavior, including ignoring the Studio window itself.
                let Some(exe) = foreground else { continue };
                if exe == openrazer_studio_core::install::APP_EXE {
                    continue;
                }
                // A rename can change a rule while the same application is
                // still in front. Re-evaluate only when switching rules change.
                let rules_changed = last_settings.as_ref().is_none_or(|last| {
                    last.auto_switch != settings.auto_switch || last.app_rules != settings.app_rules
                        || last.default_profiles != settings.default_profiles
                });
                if exe == last_exe && !rules_changed {
                    continue;
                }
                last_exe = exe.clone();
                last_settings = Some(settings.clone());
                if !settings.auto_switch {
                    continue;
                }
                for serial in devices {
                    let want = match settings.rule_for(&exe, &serial) {
                        Some(rule) => Some((rule.profile.clone(), true)),
                        // Leaving a ruled app: back to the default, if there is one.
                        None if applied.get(&serial).is_some_and(|(_, by_rule)| *by_rule || rules_changed) => {
                            settings.default_profiles.get(&serial).map(|p| (p.clone(), false))
                        }
                        None => None,
                    };
                    let Some((profile, by_rule)) = want else { continue };
                    if applied.get(&serial).is_some_and(|(p, _)| *p == profile) {
                        applied.insert(serial.clone(), (profile, by_rule));
                        continue;
                    }
                    let _ = tx.send(Command::Profile { action: "load", serial: serial.clone(), name: profile.clone(), quiet: true });
                    applied.insert(serial, (profile, by_rule));
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AppRule, GameEqRule};

    #[test]
    fn game_eq_renews_and_clears_independently_of_full_profiles() {
        let mut settings = Settings {
            auto_switch: false,
            game_eq_rules: vec![
                GameEqRule { exe: "game.exe".into(), serial: "headset".into(), preset: "game".into(), bands: vec![-2, -1, 0, 0, 1, 1, 2, 2, 1, 0] },
                GameEqRule { exe: "music.exe".into(), serial: "headset".into(), preset: "music".into(), bands: vec![2, 1, 0, 0, 0, 0, 0, 1, 1, 1] },
            ],
            app_rules: vec![AppRule { exe: "game.exe".into(), serial: "keyboard".into(), profile: "Gaming".into() }],
            ..Default::default()
        };
        let devices = vec!["headset".into(), "keyboard".into()];
        let mut requested = HashSet::new();
        let first = game_eq_updates(&settings, Some("GAME.EXE"), &devices, &mut requested);
        assert_eq!(first, vec![("headset".into(), Some(settings.game_eq_rules[0].request()))]);
        assert_eq!(game_eq_updates(&settings, Some("game.exe"), &devices, &mut requested), first);
        assert_eq!(game_eq_updates(&settings, Some("music.exe"), &devices, &mut requested), vec![("headset".into(), Some(settings.game_eq_rules[1].request()))]);
        assert_eq!(game_eq_updates(&settings, Some(openrazer_studio_core::install::APP_EXE), &devices, &mut requested), vec![("headset".into(), None)]);
        assert!(game_eq_updates(&settings, None, &devices, &mut requested).is_empty());
        game_eq_updates(&settings, Some("game.exe"), &devices, &mut requested);
        settings.playback_eq_auto_switch = false;
        assert_eq!(game_eq_updates(&settings, Some("game.exe"), &devices, &mut requested), vec![("headset".into(), None)]);
        assert!(game_eq_updates(&settings, Some("game.exe"), &devices, &mut requested).is_empty());
        settings.playback_eq_auto_switch = true;
        game_eq_updates(&settings, Some("game.exe"), &devices, &mut requested);
        assert!(game_eq_updates(&settings, Some("game.exe"), &[], &mut requested).is_empty());
        assert!(requested.is_empty());
    }
}
