//! A headset's sound settings and the Windows audio processing it supports.
//!
//! Hardware settings live in the headset. Windows endpoint controls are
//! shown separately for devices that expose them.

use super::app::App;
use crate::settings::{same_target, target_label, GameEqRule};
use crate::worker::{Command, Detail, Device, Snapshot, Then};
use openrazer_studio_core::theme::{self, icon, ACCENT};
use openrazer_studio_core::widgets::{self, Button};
use openrazer_studio_core::t;
use serde_json::{json, Value};
use std::cell::Cell;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// How often to refresh the audio state while it is on screen.
const MIC_POLL: Duration = Duration::from_secs(3);

fn preset_label(preset: &str) -> &'static str {
    match preset {
        "flat" => t("Flat"),
        "default" => t("Default"),
        "game" => t("Game"),
        "music" => t("Music"),
        "movie" => t("Movie"),
        "custom" => t("Custom"),
        "mic_boost" => t("Mic Boost"),
        "broadcast" => t("Broadcast"),
        "conference" => t("Conference"),
        _ => "—",
    }
}

fn led_label(mode: &str) -> &'static str {
    match mode {
        "off" => t("Off"),
        "link" => t("Connection"),
        "battery" => t("Battery"),
        "warning" => t("Warnings"),
        _ => "—",
    }
}

fn band_label(frequency: i64) -> String {
    if frequency >= 1000 {
        format!("{} kHz", frequency / 1000)
    } else {
        format!("{frequency} Hz")
    }
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn call(serial: &str, method: &str, argument: Value) -> Command {
    Command::Call { serial: serial.into(), method: method.into(), args: vec![argument], zone: None, then: Then::Audio }
}

fn profile_call(serial: &str, method: &str, argument: Value, revision: u64) -> Command {
    Command::AudioProfileCall { serial: serial.into(), method: method.into(), argument, revision }
}

pub fn enhancements_page(app: &mut App, ui: &mut egui::Ui, device: &Device, snap: &Snapshot) {
    let Some(detail) = snap.details.get(&device.serial) else { return };
    let (Some(caps), Some(audio)) = (detail.caps.as_ref(), detail.audio.as_ref()) else {
        ui.label(widgets::dim(t("Not reported yet.")));
        return;
    };
    if app.device_ui.audio_read.is_none_or(|at| at.elapsed() >= MIC_POLL) {
        app.device_ui.audio_read = Some(Instant::now());
        app.send(Command::ReadAudio(device.serial.clone()));
    }
    if audio["connected"] != true {
        let (title, text) = unreachable(audio);
        widgets::plain_panel(ui, |ui| widgets::empty_state(ui, title, &text, |_| {}));
        return;
    }
    let selection_id = egui::Id::new(("enhancement-selection", &device.serial));
    let groups = ["playback", "microphone"].map(|direction| {
        (direction, names(&caps["audio"]["host_enhancements"][direction])
            .into_iter().filter(|name| effect_info(name).is_some()).collect::<Vec<_>>())
    });
    let first = groups.iter().find_map(|(direction, effects)| {
        effects.first().map(|name| (direction.to_string(), name.clone()))
    });
    let mut selected = ui.data_mut(|data| {
        data.get_temp::<Option<(String, String)>>(selection_id).unwrap_or(first)
    });
    if selected.as_ref().is_some_and(|(direction, name)| {
        !groups.iter().any(|(group, effects)| *group == direction && effects.contains(name))
    }) {
        selected = None;
    }

    let edit = app.edits.entry(device.serial.clone()).or_default();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for (direction, effects) in &groups {
            if effects.is_empty() {
                continue;
            }
            let state = &audio["host_equalizer"][*direction];
            ui.horizontal(|ui| {
                widgets::icon(ui, if *direction == "playback" { icon::HEADSET } else { icon::MICROPHONE }, 15.0, theme::TEXT_DIM);
                widgets::section_title(ui, direction_label(direction));
            });
            let width = ui.available_width();
            let gap = theme::SPACING;
            let columns = ((width + gap) / (152.0 + gap)).floor().max(1.0) as usize;
            let columns = columns.min(effects.len()).min(4);
            let tile_width = (width - gap * (columns - 1) as f32) / columns as f32;
            for row in effects.chunks(columns) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for name in row {
                        let key = (direction.to_string(), name.clone());
                        let open = selected.as_ref() == Some(&key);
                        let pending = edit.audio.host_enhancements.get(&key).is_some_and(|draft| draft.dirty);
                        let active = state["enhancements"][name]["enabled"] == true;
                        let ready = state["status"] == "ready" && effect_component_ready(state, name);
                        let Some((title, description, glyph)) = effect_info(name) else { continue };
                        if effect_tile(ui, tile_width, (title, description, glyph), open, active, pending, ready).clicked() {
                            selected = if open { None } else { Some(key) };
                        }
                    }
                });
            }
            ui.add_space(8.0);
        }
    });
    ui.data_mut(|data| data.insert_temp(selection_id, selected.clone()));
    if let Some((direction, name)) = selected {
        enhancement(app, ui, device, &audio["host_equalizer"][&direction], &direction, &name);
    }
}

fn direction_label(direction: &str) -> &'static str {
    if direction == "playback" { t("Playback") } else { t("Microphone") }
}

fn effect_info(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match name {
        "bass_boost" => (t("Bass boost"), t("Adds depth to low frequencies, with automatic headroom."), icon::MUSIC),
        "voice_clarity" => (t("Voice clarity"), t("Emphasizes speech frequencies and reduces muddiness."), icon::CHAT),
        "normalization" => (t("Volume normalization"), t("Smoothly brings quiet and loud sounds closer together."), icon::SWITCH),
        "voice_gate" => (t("Voice gate"), t("Reduces microphone sound below the chosen level. Higher thresholds require a louder voice."), icon::FILTER),
        "noise_suppression" => (t("Noise suppression"), t("Reduces steady background noise during speech. High strength can soften quiet speech details."), icon::SHIELD),
        _ => return None,
    })
}

fn effect_component_ready(state: &Value, name: &str) -> bool {
    match name {
        "noise_suppression" => state["noise_ready"] == true,
        "normalization" | "voice_gate" => state["dynamics_ready"] == true,
        _ => true,
    }
}

/// The tile opens one editor. Its green state comes from the applied effect,
/// while an unapplied draft is marked independently.
fn effect_tile(ui: &mut egui::Ui, width: f32, info: (&str, &str, &str), open: bool, active: bool, pending: bool, ready: bool) -> egui::Response {
    let (title, description, glyph) = info;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 96.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), open, title));
    let active = active && ready;
    let hovered = response.hovered() || response.has_focus();
    let fill = if active { theme::SURFACE_ACTIVE } else if hovered || open { theme::SURFACE_HI } else { theme::SURFACE };
    let edge = if active {
        if open || hovered { ACCENT } else { theme::ACCENT_DIM }
    } else if hovered || open { theme::BORDER_HOVER } else { theme::BORDER };
    let painter = ui.painter();
    painter.rect(rect, egui::CornerRadius::same(theme::RADIUS), fill, egui::Stroke::new(if open { 2.0_f32 } else { 1.0 }, edge), egui::StrokeKind::Inside);
    let muted = if active { ACCENT } else { theme::TEXT_DIM };
    painter.text(rect.left_top() + egui::vec2(13.0, 9.0), egui::Align2::LEFT_TOP, glyph, theme::icon_font(22.0), muted);
    painter.text(rect.right_top() + egui::vec2(-13.0, 12.0), egui::Align2::RIGHT_TOP,
        if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, theme::icon_font(12.0), theme::TEXT_DIM);
    let text = painter.layout(title.to_string(), theme::bold(14.0), theme::TEXT, (width - 26.0).max(1.0));
    painter.galley(rect.left_top() + egui::vec2(13.0, 36.0), text, theme::TEXT);
    let (status, colour) = if pending { (t("Pending changes"), theme::WARN) }
        else if !ready { (t("Unavailable"), theme::TEXT_FAINT) }
        else if active { (t("On"), ACCENT) }
        else { (t("Off"), theme::TEXT_DIM) };
    let dot = rect.left_bottom() + egui::vec2(16.0, -14.0);
    painter.circle_filled(dot, 3.0, colour);
    let state_text = widgets::galley_fit(ui, status, theme::body(12.0), colour, width - 36.0);
    painter.galley(dot + egui::vec2(9.0, -state_text.size().y / 2.0), state_text, colour);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(description)
}

fn enhancement(app: &mut App, ui: &mut egui::Ui, device: &Device, state: &Value, direction: &str, name: &str) {
    let Some((effect_title, description, _)) = effect_info(name) else { return };
    let title = format!("{} · {}", direction_label(direction), effect_title);
    let serial = device.serial.clone();
    let edit = app.edits.entry(serial.clone()).or_default();
    let revision = edit.audio_profile_revision;
    let Some(draft) = edit.audio.host_enhancements.get_mut(&(direction.to_string(), name.to_string())) else { return };
    let ready = state["status"] == "ready";
    let dynamics_ready = effect_component_ready(state, name);
    let mut apply = false;
    widgets::group(ui, &title, |g| {
        if !ready {
            g.intro(t("Attach Equalizer APO to this headset endpoint in its Device Selector and enable Windows audio enhancements."));
        } else if !dynamics_ready && name == "noise_suppression" {
            g.intro(t("Install the OpenRazer noise suppression component to use this effect."));
        } else if !dynamics_ready {
            g.intro(t("Install the OpenRazer dynamics component to use this effect."));
        }
        g.field(t("Status"), description, |ui| {
            let options = [(false, t("Off").to_string()), (true, t("On").to_string())];
            draft.dirty |= widgets::segmented(ui, &options, &mut draft.enabled);
        });
        g.field(if name == "voice_gate" { t("Threshold") } else { t("Strength") }, "", |ui| {
            let can_apply = ready && draft.dirty && (dynamics_ready || !draft.enabled);
            let button = if can_apply { Button::primary(t("Apply")) } else { Button::secondary(t("Apply")) };
            apply = ui.add(button.small().enabled(can_apply)).clicked();
            ui.add_enabled_ui(draft.enabled, |ui| {
                if name == "voice_gate" {
                    let mut threshold = -60.0 + 0.4 * draft.strength;
                    if widgets::slider_field(ui, ("host-gate", &serial), &mut threshold, -60.0..=-20.0, 0.4, 1, t("dBFS"), 84.0) {
                        draft.strength = ((threshold + 60.0) / 0.4).round().clamp(0.0, 100.0);
                        draft.dirty = true;
                    }
                } else if widgets::slider_field(ui, ("host-effect", &serial, direction, name), &mut draft.strength, 0.0..=100.0, 1.0, 0, "%", 72.0) {
                    draft.dirty = true;
                }
            });
        });
    });
    if apply {
        let request = json!({"direction": direction, "name": name, "enabled": draft.enabled, "strength": draft.strength.round() as i64});
        draft.dirty = false;
        edit.touch();
        app.send(profile_call(&serial, "set_host_enhancement", request, revision));
    }
}

pub fn page(app: &mut App, ui: &mut egui::Ui, device: &Device, snap: &Snapshot) {
    let Some(detail) = snap.details.get(&device.serial) else { return };
    let Some(caps) = detail.caps.clone() else { return };
    let Some(audio) = detail.audio.clone() else {
        ui.label(widgets::dim(t("Not reported yet.")));
        return;
    };
    if app.device_ui.audio_read.is_none_or(|at| at.elapsed() >= MIC_POLL) {
        app.device_ui.audio_read = Some(Instant::now());
        app.send(Command::ReadAudio(device.serial.clone()));
    }
    let tx = app.tx.clone();
    // Reported of the BlackShark V2 HyperSpeed, and not known of any other.
    if !snap.synapse.is_empty() && caps["protocol"] == "blackshark" {
        widgets::banner(
            ui,
            theme::WARN,
            icon::WARNING,
            t("Razer Synapse is running"),
            t("With Synapse open, this headset's mute button can leave the microphone level in Windows at zero. Close it and the button simply mutes, and everything on this page still works."),
            |ui| {
                if ui.add(Button::primary(t("Close Synapse")).small()).clicked() {
                    let _ = tx.send(Command::CloseSynapse);
                }
            },
        );
    }
    let leds = names(&caps["audio"]["dongle_led_modes"]);
    let connected = audio["connected"] == true;
    if !connected {
        if app.device_ui.microphone_test_owner.as_deref() == Some(&device.serial) {
            app.clear_microphone_test();
        }
        let (title, text) = unreachable(&audio);
        widgets::plain_panel(ui, |ui| widgets::empty_state(ui, title, &text, |_| {}));
        receiver(app, ui, device, &audio, &leds);
        return;
    }
    // A headset whose equalizer is not worked out (the BlackShark V2 Pro,
    // issue #32) has the rest without an empty column beside it.
    let has_equalizer = !names(&caps["audio"]["equalizer_presets"]).is_empty();
    if caps["audio"]["host_equalizer"].is_object() {
        super::device::tab_columns(ui, true, 0.5, |ui, column| {
            if column == 0 {
                playback(app, ui, device, &audio, &caps);
                host_equalizer(app, ui, device, &caps, &audio, "playback");
                if caps["audio"]["playback_eq_by_app"] == true {
                    game_equalizer(app, ui, device, &caps, &audio);
                }
            } else {
                microphone(app, ui, device, &audio, &caps);
                host_equalizer(app, ui, device, &caps, &audio, "microphone");
            }
        });
        receiver(app, ui, device, &audio, &leds);
        return;
    }
    super::device::tab_columns(ui, has_equalizer, 0.46, |ui, column| {
        if column == 0 {
            if caps["audio"]["playback_volume"] == true || caps["audio"]["microphone_test"].is_object() {
                playback(app, ui, device, &audio, &caps);
            }
            microphone(app, ui, device, &audio, &caps);
            receiver(app, ui, device, &audio, &leds);
        } else if has_equalizer {
            equalizer(app, ui, device, &caps);
        }
    });
}

/// A preset uses the same canonical bands as the normal output EQ. Custom
/// captures the currently applied base curve, not an unsaved slider draft.
fn game_eq_bands(presets: &Value, state: &Value, preset: &str) -> Option<Vec<i64>> {
    let source = if preset == "custom" {
        if state["status"] != "ready" { return None; }
        &state["bands"]
    } else {
        &presets[preset]
    };
    let bands: Vec<i64> = source.as_array()?.iter().map(Value::as_i64).collect::<Option<_>>()?;
    (bands.len() == 10 && bands.iter().all(|gain| (-12..=12).contains(gain))).then_some(bands)
}

fn game_eq_label(preset: &str) -> &'static str {
    if preset == "default" { t("Flat") } else { preset_label(preset) }
}

fn game_eq_picker(ui: &mut egui::Ui, id: impl std::hash::Hash, preset: &str, presets: &Value, state: &Value) -> Option<String> {
    let mut selected = None;
    widgets::select(ui, id, game_eq_label(preset), 126.0, |ui| {
        for choice in ["default", "game", "movie", "music", "custom"] {
            if game_eq_bands(presets, state, choice).is_some()
                && widgets::option(ui, choice == preset, game_eq_label(choice)).clicked() {
                selected = Some(choice.to_string());
            }
        }
    });
    selected
}

fn game_equalizer(app: &mut App, ui: &mut egui::Ui, device: &Device, caps: &Value, audio: &Value) {
    let serial = &device.serial;
    let presets = &caps["audio"]["host_equalizer"]["presets"]["playback"];
    let state = &audio["host_equalizer"]["playback"];
    let mut changed = false;
    widgets::group(ui, t("Output EQ by app"), |g| {
        changed |= g.switch(t("Switch equalizer by app"), t("Use a separate output EQ while a linked game or app is in front. Your regular curve returns when you leave it."), &mut app.settings.playback_eq_auto_switch);
        if let Some(preset) = state["playback_override"]["preset"].as_str() {
            g.custom(|ui| ui.label(widgets::dim(openrazer_studio_core::tf("Active app EQ: {}", &[&game_eq_label(preset)]))));
        }
        if state["status"] != "ready" {
            g.intro(t("Attach Equalizer APO to the headset output before app EQ switching can take effect."));
        }
        let rules: Vec<_> = app.settings.game_eq_rules.iter().filter(|rule| rule.serial == *serial).cloned().collect();
        for rule in rules {
            g.custom(|ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label(target_label(&rule.exe, rule.game.as_ref()));
                    if let Some(game) = &rule.game { label.on_hover_text(game.path.display().to_string()); }
                    if let Some(preset) = game_eq_picker(ui, ("game-eq-rule", serial, &rule.exe, &rule.game), &rule.preset, presets, state) {
                        if let Some(bands) = game_eq_bands(presets, state, &preset) {
                            if let Some(saved) = app.settings.game_eq_rules.iter_mut().find(|saved| saved.serial == *serial && same_target(&saved.exe, saved.game.as_ref(), &rule.exe, rule.game.as_ref())) {
                                saved.preset = preset;
                                saved.bands = bands;
                                changed = true;
                            }
                        }
                    }
                    if ui.add(Button::ghost(t("Unlink")).icon(icon::CLOSE).small()).clicked() {
                        app.settings.game_eq_rules.retain(|saved| saved.serial != *serial || !same_target(&saved.exe, saved.game.as_ref(), &rule.exe, rule.game.as_ref()));
                        changed = true;
                    }
                });
            });
        }
        g.intro(t("Custom saves the currently applied output EQ bands for that app."));
        g.custom(|ui| {
            if ui.add(Button::secondary(t("Game library")).icon(icon::GAME)).clicked() {
                app.device_ui.eq_library_open = true;
                app.device_ui.library.open(ui.ctx());
            }
            if let Some(game) = &app.device_ui.eq_game {
                ui.label(widgets::dim(&game.name)).on_hover_text(game.path.display().to_string());
            }
            ui.horizontal(|ui| {
                if widgets::text_field(ui, &mut app.device_ui.eq_app_name, "game.exe", (ui.available_width() - 112.0).max(80.0)).changed() {
                    app.device_ui.eq_game = None;
                }
                if ui.add(Button::secondary(t("Browse")).icon(icon::FOLDER).width(100.0)).clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter(t("Programs"), &["exe"]).set_title(t("Which app should switch the output EQ?")).pick_file() {
                        app.device_ui.eq_app_name = path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
                        app.device_ui.eq_game = None;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                widgets::select(ui, ("game-eq-running-apps", serial), t("Apps open now"), 148.0, |ui| {
                    for exe in openrazer_studio_core::process::windowed_apps() {
                        if !exe.eq_ignore_ascii_case(openrazer_studio_core::install::APP_EXE) && widgets::option(ui, false, &exe).clicked() {
                            app.device_ui.eq_app_name = exe;
                            app.device_ui.eq_game = None;
                        }
                    }
                });
                if app.device_ui.eq_app_preset.is_empty() {
                    app.device_ui.eq_app_preset = "game".into();
                }
                let selected = &app.device_ui.eq_app_preset;
                if let Some(preset) = game_eq_picker(ui, ("new-game-eq", serial), selected, presets, state) {
                    app.device_ui.eq_app_preset = preset;
                }
                let exe = app.device_ui.eq_app_name.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
                let preset = &app.device_ui.eq_app_preset;
                let bands = game_eq_bands(presets, state, preset);
                let valid = exe.ends_with(".exe") && exe.len() > 4 && !exe.eq_ignore_ascii_case(openrazer_studio_core::install::APP_EXE) && bands.is_some();
                if ui.add(Button::primary(t("Add")).icon(icon::ADD).small().enabled(valid)).clicked() {
                    if let Some(bands) = bands {
                        let game = app.device_ui.eq_game.take();
                        app.settings.game_eq_rules.retain(|rule| rule.serial != *serial || !same_target(&rule.exe, rule.game.as_ref(), &exe, game.as_ref()));
                        app.settings.game_eq_rules.push(GameEqRule { exe, game, serial: serial.clone(), preset: preset.clone(), bands });
                        app.device_ui.eq_app_name.clear();
                        changed = true;
                    }
                }
            });
        });
    });
    if changed {
        app.save_settings();
    }
}

fn microphone_test(app: &mut App, g: &mut widgets::Group<'_>, device: &Device, audio: &Value, caps: &Value, open: bool) {
    let capability = &caps["audio"]["microphone_test"];
    if !capability.is_object() {
        return;
    }
    let state = &audio["microphone_test"];
    let phase = state["state"].as_str().unwrap_or("idle");
    let recording = phase == "recording";
    let playing = phase == "playing";
    let busy = recording || playing || phase == "clearing";
    let stopping = state["stopping"] == true;
    let duration = state["duration_ms"].as_f64().unwrap_or(0.0);
    let elapsed = state["elapsed_ms"].as_f64().unwrap_or(0.0);
    let maximum = capability["max_seconds"].as_f64().unwrap_or(10.0) * 1000.0;
    let serial = device.serial.clone();
    if busy && open {
        let interval = Duration::from_millis(200);
        if app.device_ui.microphone_test_read.is_none_or(|at| at.elapsed() >= interval) {
            app.device_ui.microphone_test_read = Some(Instant::now());
            app.send(Command::ReadMicrophoneTest(serial.clone()));
        }
        g.ui.ctx().request_repaint_after(interval);
    }
    let mut action = None;
    g.intro(t("Record a short clip and listen at a reduced level. Audio stays in memory and is cleared after two minutes or when the test closes."));
    if let Some(error) = state["error"].as_str() {
        g.custom(|ui| { ui.label(egui::RichText::new(error).color(theme::DANGER)); });
    }
    g.custom(|ui| {
        ui.horizontal(|ui| {
            if stopping || phase == "clearing" {
                widgets::badge(ui, t("Stopping…"), theme::WARN);
            } else if recording {
                widgets::badge(ui, t("Recording"), theme::DANGER);
            } else if playing {
                widgets::badge(ui, t("Playing recording"), ACCENT);
            } else if duration > 0.0 {
                widgets::badge(ui, t("Recording ready"), ACCENT);
            } else {
                ui.label(widgets::dim(t("No recording yet.")));
            }
            let shown = if busy { elapsed } else { duration };
            let limit = if recording || duration == 0.0 { maximum } else { duration };
            ui.label(format!("{:.1} / {:.1} {}", shown / 1000.0, limit / 1000.0, t("s")));
        });
        let limit = if recording || duration == 0.0 { maximum } else { duration };
        let shown = if busy { elapsed } else { duration };
        ui.add(egui::ProgressBar::new((shown / limit.max(1.0)).clamp(0.0, 1.0) as f32)
            .desired_height(8.0).fill(if recording { theme::DANGER } else { ACCENT }));
    });
    if recording || duration > 0.0 {
        g.field(if recording { t("Microphone level") } else { t("Recording peak") }, "", |ui| {
            let peak = state["peak"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
            ui.label(format!("{peak:.0}%"));
            ui.add(egui::ProgressBar::new((peak / 100.0) as f32).desired_width(100.0)
                .desired_height(8.0).fill(if peak >= 100.0 { theme::DANGER } else { ACCENT }));
        });
    }
    g.custom(|ui| {
        ui.horizontal_wrapped(|ui| {
            if recording {
                if ui.add(Button::danger(t("Stop recording")).icon(icon::STOP).small().enabled(!stopping)).clicked() {
                    action = Some("stop");
                }
            } else if ui.add(Button::primary(t("Record")).icon(icon::RECORD).small().enabled(!busy)).clicked() {
                action = Some("record");
            }
            if playing {
                if ui.add(Button::secondary(t("Stop playback")).icon(icon::STOP).small().enabled(!stopping)).clicked() {
                    action = Some("stop");
                }
            } else if ui.add(Button::secondary(t("Play recording")).icon(icon::PLAY).small().enabled(!busy && duration > 0.0)).clicked() {
                action = Some("play");
            }
            if ui.add(Button::ghost(t("Clear")).icon(icon::CLEAR).small().enabled(!stopping && (busy || duration > 0.0))).clicked() {
                action = Some("clear");
            }
        });
    });
    if let Some(action) = action.filter(|_| open) {
        if matches!(action, "record" | "play") {
            app.device_ui.microphone_test_owner = Some(serial.clone());
        } else if action == "clear" {
            app.device_ui.microphone_test_owner = None;
        }
        app.send(Command::Call { serial, method: "set_microphone_test".to_string(), args: vec![json!(action)],
                                 zone: None, then: Then::MicrophoneTest });
    }
}

/// Quick-EQ is available when the headset reports both host EQ directions.
pub fn has_quick_eq(caps: &Value) -> bool {
    let presets = &caps["audio"]["host_equalizer"]["presets"];
    presets["playback"].is_object() && presets["microphone"].is_object()
}

/// Report whether any usable host equalizer is enabled, using applied state only.
pub fn quick_eq_active(audio: Option<&Value>) -> Option<bool> {
    let audio = audio.filter(|audio| audio["connected"] == true)?;
    let mut states = ["playback", "microphone"].into_iter()
        .map(|direction| &audio["host_equalizer"][direction])
        .filter(|state| state["status"] == "ready")
        .filter_map(|state| state["enabled"].as_bool());
    let first = states.next()?;
    Some(first || states.any(|enabled| enabled))
}

/// Keep the Home status lamps current even while their menus are closed.
pub fn poll_home_quick_eq(app: &mut App, ui: &egui::Ui, snap: &Snapshot) {
    let mut devices = snap.devices.iter().filter(|device| {
        snap.details.get(&device.serial).and_then(|detail| detail.caps.as_ref()).is_some_and(has_quick_eq)
    }).peekable();
    if devices.peek().is_none() {
        return;
    }
    if app.device_ui.audio_read.is_none_or(|at| at.elapsed() >= MIC_POLL) {
        app.device_ui.audio_read = Some(Instant::now());
        for device in devices {
            app.send(Command::ReadAudio(device.serial.clone()));
        }
    }
    ui.ctx().request_repaint_after(MIC_POLL);
}

pub fn quick_eq_popup_id(serial: &str) -> egui::Id {
    egui::Id::new(("quick-eq-popup", serial))
}

/// An anchored, non-modal popup leaves the Home controls usable.
pub fn quick_eq_popup(app: &mut App, ui: &mut egui::Ui, device: &Device, caps: &Value, audio: Option<&Value>, trigger: &egui::Response) {
    let serial = &device.serial;
    let id = quick_eq_popup_id(serial);
    if trigger.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(id));
    }
    if !ui.memory(|memory| memory.is_popup_open(id)) {
        if app.device_ui.quick_eq.as_deref() == Some(serial) {
            app.device_ui.quick_eq = None;
        }
        return;
    }
    app.device_ui.quick_eq = Some(serial.clone());
    let screen = ui.ctx().screen_rect();
    let above = trigger.rect.top() - screen.top();
    let below = screen.bottom() - trigger.rect.bottom();
    let position = if below < 390.0 && above > below { egui::AboveOrBelow::Above } else { egui::AboveOrBelow::Below };
    let vertical_room = if position == egui::AboveOrBelow::Above { above } else { below };
    egui::popup::popup_above_or_below_widget(ui, id, trigger, position, egui::popup::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_width((screen.width() - 48.0).clamp(280.0, 530.0));
        ui.spacing_mut().item_spacing.y = 6.0;
        if let Some(audio) = audio {
            if audio["connected"] == true {
                // The popup starts at its trigger's small size; give the scroll
                // area its intended viewport before measuring the two editors.
                let height = (vertical_room - 16.0).clamp(160.0, 365.0);
                ui.set_height(height);
                egui::ScrollArea::vertical().id_salt(("quick-eq-scroll", serial))
                    .max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                        quick_eq_editor(app, ui, device, caps, audio, "playback");
                        ui.add_space(4.0);
                        widgets::divider(ui);
                        ui.add_space(4.0);
                        quick_eq_editor(app, ui, device, caps, audio, "microphone");
                    });
            } else {
                let (title, text) = unreachable(audio);
                widgets::empty_state(ui, title, &text, |_| {});
            }
        } else {
            ui.spinner();
        }
    });
    if !ui.memory(|memory| memory.is_popup_open(id)) {
        app.device_ui.quick_eq = None;
    }
}

/// A two-position amplifier-style rocker. The O side is neutral, I green.
/// The selected position is the draft; the nearby status reports the applied EQ.
fn eq_power_rocker(ui: &mut egui::Ui, enabled: &mut bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(64.0, 28.0), egui::Sense::hover());
    let painter = ui.painter().clone();
    painter.rect(rect, egui::CornerRadius::same(5), theme::WELL, egui::Stroke::new(1.0_f32, theme::BORDER_HI), egui::StrokeKind::Inside);
    let mut changed = false;
    for (index, on, label) in [(0, false, t("Off")), (1, true, t("On"))] {
        let cell = egui::Rect::from_min_size(rect.min + egui::vec2(2.0 + index as f32 * 30.0, 2.0), egui::vec2(30.0, 24.0));
        let hit = ui.interact(cell, response.id.with(index), egui::Sense::click());
        let selected = *enabled == on;
        hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), selected, label));
        let hovered = ui.is_enabled() && (hit.hovered() || hit.has_focus());
        let colour = if !ui.is_enabled() { theme::TEXT_FAINT }
            else if selected && on { ACCENT }
            else if selected || hovered { theme::TEXT }
            else { theme::TEXT_DIM };
        if selected || hovered {
            let fill = if selected && on && ui.is_enabled() { theme::SURFACE_ACTIVE } else { theme::SURFACE_HOVER };
            let edge = if selected && on && ui.is_enabled() { theme::ACCENT_DIM } else { theme::BORDER_HOVER };
            painter.rect(cell, egui::CornerRadius::same(3), fill, egui::Stroke::new(1.0_f32, edge), egui::StrokeKind::Inside);
        }
        if on {
            painter.line_segment([cell.center() - egui::vec2(0.0, 5.0), cell.center() + egui::vec2(0.0, 5.0)], egui::Stroke::new(2.0_f32, colour));
        } else {
            painter.circle_stroke(cell.center(), 5.0, egui::Stroke::new(1.6_f32, colour));
        }
        if hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label).clicked() && !selected {
            *enabled = on;
            changed = true;
        }
    }
    changed
}

fn quick_eq_editor(app: &mut App, ui: &mut egui::Ui, device: &Device, caps: &Value, audio: &Value, direction: &str) {
    let serial = &device.serial;
    let config = &caps["audio"]["host_equalizer"];
    let state = &audio["host_equalizer"][direction];
    let ready = state["status"] == "ready";
    let Some(presets) = config["presets"][direction].as_object() else { return };
    let Some(frequencies) = config["frequencies"].as_array() else { return };
    let range = config["range"][0].as_f64().unwrap_or(-12.0)..=config["range"][1].as_f64().unwrap_or(12.0);
    let edit = app.edits.entry(serial.clone()).or_default();
    let Some(draft) = edit.audio.host_equalizers.get_mut(direction) else {
        ui.spinner();
        return;
    };
    let title = if direction == "playback" { t("Output equalizer") } else { t("Microphone equalizer") };
    let mut apply = false;
    ui.push_id(("quick-eq", serial, direction), |ui| {
        ui.horizontal(|ui| {
            widgets::icon(ui, if direction == "playback" { icon::HEADSET } else { icon::MICROPHONE }, 16.0, theme::TEXT_DIM);
            widgets::heading(ui, title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(ready, |ui| {
                    draft.dirty |= eq_power_rocker(ui, &mut draft.enabled);
                });
                let active = state["enabled"] == true;
                let (label, colour) = if !ready { (t("Unavailable"), theme::WARN) }
                    else if active { (t("On"), ACCENT) }
                    else { (t("Off"), theme::TEXT_DIM) };
                widgets::badge(ui, label, colour);
                if draft.dirty {
                    widgets::badge(ui, t("Pending changes"), theme::WARN);
                }
            });
        });
        if !ready {
            widgets::help(ui, if state["status"] == "attach" {
                t("Attach Equalizer APO to this headset endpoint in its Device Selector and enable Windows audio enhancements.")
            } else {
                t("Install Equalizer APO to use this equalizer.")
            });
        }
        // Keep the presets and editing actions on one line to leave room for both curves.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_apply = ready && draft.dirty;
                let button = if can_apply { Button::primary(t("Apply")) } else { Button::secondary(t("Apply")) };
                apply = ui.add(button.small().enabled(can_apply)).clicked();
                if ui.add(widgets::IconButton::new(icon::REFRESH, t("Reset bands")).enabled(ready && draft.enabled)).clicked() {
                    draft.bands.fill(0.0);
                    draft.preset = "default".into();
                    draft.dirty = true;
                }
                ui.add_enabled_ui(ready && draft.enabled, |ui| host_eq_presets(ui, presets, draft));
            });
        });
        // Keep both curves visible, even with their EQ switched off.
        ui.add_enabled_ui(ready && draft.enabled, |ui| {
            ui.spacing_mut().interact_size.y = 22.0;
            host_eq_bands(ui, frequencies, draft, range, 52.0);
        });
    });
    if apply {
        apply_host_eq(app, serial, direction);
    }
}

fn host_eq_presets(ui: &mut egui::Ui, presets: &serde_json::Map<String, Value>, draft: &mut super::edit::HostEqEdit) {
    let options: Vec<(String, String)> = ["default", "game", "movie", "music", "mic_boost", "broadcast", "conference", "custom"]
        .into_iter().filter(|preset| presets.contains_key(*preset))
        .map(|preset| (preset.to_string(), preset_label(preset).to_string())).collect();
    if widgets::segmented(ui, &options, &mut draft.preset) {
        if draft.preset != "custom" {
            if let Some(bands) = presets[&draft.preset].as_array() {
                draft.bands = bands.iter().filter_map(Value::as_f64).collect();
            }
        }
        draft.dirty = true;
    }
}

fn host_eq_bands(ui: &mut egui::Ui, frequencies: &[Value], draft: &mut super::edit::HostEqEdit, range: RangeInclusive<f64>, height: f32) {
    // Split the octave layout into two rows only when one would be too narrow.
    let count = if ui.available_width() >= 470.0 { 10 } else { 5 };
    let original_width = ui.spacing().slider_width;
    ui.spacing_mut().slider_width = height;
    for start in (0..frequencies.len()).step_by(count) {
        ui.columns(count, |columns| {
            for (offset, column) in columns.iter_mut().enumerate() {
                let index = start + offset;
                let Some(frequency) = frequencies.get(index).and_then(Value::as_i64) else { continue };
                let Some(gain) = draft.bands.get_mut(index) else { continue };
                column.push_id(index, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(format!("{gain:+.0} {}", t("dB"))).size(12.0));
                        if ui.add(egui::Slider::new(gain, range.clone()).vertical().step_by(1.0).show_value(false)).changed() {
                            draft.preset = "custom".into();
                            draft.dirty = true;
                        }
                        ui.label(egui::RichText::new(band_label(frequency)).size(11.0));
                    });
                });
            }
        });
    }
    ui.spacing_mut().slider_width = original_width;
}

fn apply_host_eq(app: &mut App, serial: &str, direction: &str) {
    let edit = app.edits.entry(serial.to_string()).or_default();
    let revision = edit.audio_profile_revision;
    let Some(draft) = edit.audio.host_equalizers.get_mut(direction) else { return };
    let gains: Vec<i64> = draft.bands.iter().map(|gain| gain.round() as i64).collect();
    let request = json!({"direction": direction, "enabled": draft.enabled, "preset": draft.preset, "bands": gains});
    draft.dirty = false;
    edit.touch();
    app.send(profile_call(serial, "set_host_equalizer", request, revision));
}

fn host_equalizer(app: &mut App, ui: &mut egui::Ui, device: &Device, caps: &Value, audio: &Value, direction: &str) {
    let serial = device.serial.clone();
    let config = &caps["audio"]["host_equalizer"];
    let state = &audio["host_equalizer"][direction];
    let ready = state["status"] == "ready";
    let edit = app.edits.entry(serial.clone()).or_default();
    let Some(draft) = edit.audio.host_equalizers.get_mut(direction) else { return };
    let Some(presets) = config["presets"][direction].as_object() else { return };
    let Some(frequencies) = config["frequencies"].as_array() else { return };
    let title = if direction == "playback" { t("Output equalizer") } else { t("Microphone equalizer") };
    let low = config["range"][0].as_f64().unwrap_or(-12.0);
    let high = config["range"][1].as_f64().unwrap_or(12.0);
    let mut disclosure = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(), egui::Id::new(("host-eq-panel", &serial, direction)), draft.enabled);
    let mut apply = false;
    widgets::group(ui, title, |g| {
        if ready {
            g.intro(t("Windows audio processing through Equalizer APO. Changes take effect after Apply."));
        } else {
            g.intro(if state["status"] == "attach" {
                t("Attach Equalizer APO to this headset endpoint in its Device Selector and enable Windows audio enhancements.")
            } else {
                t("Install Equalizer APO to use this equalizer.")
            });
            g.custom(|ui| {
                if ui.add(Button::secondary(t("Equalizer APO setup")).small()).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://sourceforge.net/p/equalizerapo/wiki/Documentation/"));
                }
            });
        }
        draft.dirty |= g.switch(t("Use the equalizer"), "", &mut draft.enabled);
        disclosure.set_open(draft.enabled);
        g.collapsing_rows(&mut disclosure, |g| {
            g.custom(|ui| {
                widgets::stacked(ui, t("Preset"), |ui| host_eq_presets(ui, presets, draft));
            });
            g.custom(|ui| {
                ui.push_id(("host-eq", &serial, direction), |ui| host_eq_bands(ui, frequencies, draft, low..=high, 100.0));
            });
        });
        // A disabled, dirty draft still needs Apply to send the off setting.
        if draft.enabled || draft.dirty {
            g.custom(|ui| {
                ui.horizontal(|ui| {
                    if draft.enabled && ui.add(Button::secondary(t("Reset bands")).small()).clicked() {
                        draft.bands.fill(0.0);
                        draft.preset = "default".into();
                        draft.dirty = true;
                    }
                    let can_apply = ready && draft.dirty;
                    let button = if can_apply { Button::primary(t("Apply")) } else { Button::secondary(t("Apply")) };
                    apply = ui.add(button.small().enabled(can_apply)).clicked();
                });
            });
        }
    });
    if apply {
        apply_host_eq(app, &serial, direction);
    }
}

pub fn microphone_test_panel_id(serial: &str) -> egui::Id {
    egui::Id::new(("microphone-test-panel", serial))
}

/// Unlike the sidetone status tab, this is a temporary recording tool.
/// Blue indicates the open panel, and red is reserved for an actual recording.
fn microphone_test_tab(ui: &mut egui::Ui, open: bool, recording: bool) -> egui::Response {
    let title = t("Microphone test");
    let label = widgets::galley(ui, title, theme::body(13.5), theme::TEXT, 0.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(label.size().x + 55.0, theme::CONTROL_H_SM), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), open, title));
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered() || response.has_focus();
        let symbol = if recording { theme::DANGER } else if open { theme::INFO } else { theme::TEXT_DIM };
        let fill = if hovered { theme::SURFACE_HOVER } else { theme::SURFACE_HI };
        let edge = if recording { theme::DANGER } else if open { theme::INFO.gamma_multiply(0.7) }
            else if hovered { theme::BORDER_HOVER } else { theme::BORDER_HI };
        let painter = ui.painter();
        painter.rect(rect, egui::CornerRadius::same(14), fill, egui::Stroke::new(1.0_f32, edge), egui::StrokeKind::Inside);
        painter.text(rect.left_center() + egui::vec2(16.0, 0.0), egui::Align2::CENTER_CENTER,
            icon::MICROPHONE, theme::icon_font(15.0), symbol);
        painter.galley(rect.left_center() + egui::vec2(30.0, -label.size().y / 2.0), label, theme::TEXT);
        let arrow = rect.right_center() - egui::vec2(13.0, 0.0);
        let direction = if open { -1.0 } else { 1.0 };
        painter.add(egui::Shape::line(vec![
            arrow + egui::vec2(-3.5, -2.0 * direction),
            arrow + egui::vec2(0.0, 1.5 * direction),
            arrow + egui::vec2(3.5, -2.0 * direction),
        ], egui::Stroke::new(1.3_f32, symbol)));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn playback(app: &mut App, ui: &mut egui::Ui, device: &Device, audio: &Value, caps: &Value) {
    let serial = device.serial.clone();
    let has_test = caps["audio"]["microphone_test"].is_object();
    let has_playback = caps["audio"]["playback_volume"] == true || caps["audio"]["host_equalizer"].is_object();
    let mut disclosure = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), microphone_test_panel_id(&serial), false);
    let open = Cell::new(disclosure.is_open());
    let mut level_change = None;
    let mut settings = None;
    widgets::inline_headed_group(ui, t("Playback"), |ui| {
        let recording = audio["microphone_test"]["state"] == "recording";
        if has_test && microphone_test_tab(ui, open.get(), recording).clicked() {
            open.set(!open.get());
        }
    }, |g| {
        if has_test {
            disclosure.set_open(open.get());
            if !open.get() && app.device_ui.microphone_test_owner.as_deref() == Some(&serial) {
                // A collapsed recording tool must not keep recording or playing in the background.
                app.clear_microphone_test();
            }
            g.collapsing_rows(&mut disclosure, |g| microphone_test(app, g, device, audio, caps, open.get()));
        }
        if has_playback {
            let edit = app.edits.entry(serial.clone()).or_default();
            if audio["playback_volume"].is_number() {
                let mut changed = false;
                g.field(t("Output volume"), t("Adjusts the headset's Windows output volume."), |ui| {
                    changed = widgets::slider_field(ui, ("playback-volume", &serial), &mut edit.audio.playback_volume, 0.0..=100.0, 1.0, 0, "%", 72.0);
                });
                if changed {
                    level_change = Some((edit.audio.playback_volume.round() as i64, edit.audio_profile_revision));
                    edit.touch();
                }
            } else {
                g.intro(t("Not reported yet."));
            }
            if cfg!(windows) {
                g.field(t("Windows audio"), "", |ui| {
                    if ui.add(Button::secondary(t("Sound settings")).small()).clicked() {
                        settings = Some(false);
                    }
                    if ui.add(Button::secondary(t("Volume mixer")).small()).clicked() {
                        settings = Some(true);
                    }
                });
            }
        }
    });
    if let Some((level, revision)) = level_change {
        app.debounce(format!("playback-volume:{serial}"), profile_call(&serial, "set_playback_volume", json!(level), revision), 250);
    }
    if settings.is_some_and(|mixer| !crate::shell::open_audio_settings(mixer)) {
        app.toast(t("Could not open Windows sound settings."), true);
    }
}

pub fn sidetone_panel_id(serial: &str) -> egui::Id {
    egui::Id::new(("sidetone-panel", serial))
}

fn sidetone_tab(ui: &mut egui::Ui, active: bool, open: bool) -> egui::Response {
    let title = t("Sidetone");
    let label = widgets::galley(ui, title, theme::body(13.5), theme::TEXT, 0.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2((label.size().x + 59.0).max(116.0), theme::CONTROL_H_SM), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), open, title));
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let radius = egui::CornerRadius::same(theme::RADIUS_SM + 1);
        let (fill, edge, dot) = if active {
            let fill = if hovered { egui::Color32::from_rgb(35, 57, 29) } else { theme::SURFACE_ACTIVE };
            let edge = if open || hovered { ACCENT } else { egui::Color32::from_rgb(62, 177, 42) };
            let glow = egui::epaint::Shadow { offset: [0, 0], blur: 10, spread: 1, color: ACCENT.gamma_multiply(0.20) };
            ui.painter().add(glow.as_shape(rect, radius));
            (fill, edge, ACCENT)
        } else {
            let fill = if hovered || open { theme::SURFACE_HI } else { theme::SURFACE };
            let edge = if hovered || open { theme::BORDER_HOVER } else { theme::BORDER_HI };
            (fill, edge, theme::TEXT_FAINT)
        };
        let painter = ui.painter();
        painter.rect(rect, radius, fill, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        let indicator = egui::pos2(rect.left() + 14.0, rect.center().y);
        if active {
            painter.circle_filled(indicator, 5.5, ACCENT.gamma_multiply(0.16));
        }
        painter.circle_filled(indicator, 3.0, dot);
        painter.galley(egui::pos2(rect.left() + 25.0, rect.center().y - label.size().y / 2.0), label, theme::TEXT);
        let chevron = egui::pos2(rect.right() - 13.0, rect.center().y);
        let direction = if open { -1.0 } else { 1.0 };
        painter.add(egui::Shape::line(vec![
            chevron + egui::vec2(-3.5, -2.0 * direction),
            chevron + egui::vec2(0.0, 1.5 * direction),
            chevron + egui::vec2(3.5, -2.0 * direction),
        ], egui::Stroke::new(1.3, if active { ACCENT } else { theme::TEXT_DIM })));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn microphone(app: &mut App, ui: &mut egui::Ui, device: &Device, audio: &Value, caps: &Value) {
    let serial = device.serial.clone();
    let mut send: Vec<Command> = Vec::new();
    let mut later: Vec<(String, Command)> = Vec::new();
    let edit = app.edits.entry(serial.clone()).or_default();
    let revision = edit.audio_profile_revision;
    // A headset with nothing to set about its microphone still has the rest.
    let has_sidetone = audio["sidetone"].is_boolean();
    let title = if has_sidetone || audio["microphone_muted"].is_boolean() || audio["microphone_noise_cancelling"].is_boolean() { t("Microphone") } else { t("Headset") };
    let mut disclosure = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), sidetone_panel_id(&serial), false);
    let open = Cell::new(disclosure.is_open());
    let active = edit.audio.sidetone;
    widgets::inline_headed_group(ui, title, |ui| {
        if has_sidetone && sidetone_tab(ui, active, open.get()).clicked() {
            open.set(!open.get());
        }
    }, |g| {
        if has_sidetone {
            disclosure.set_open(open.get());
            g.collapsing_rows(&mut disclosure, |g| {
                let write_only = caps["audio"]["sidetone_readback"] == false;
                let hint = if write_only { t("The headset cannot report its current setting. Controls show the last requested value or the initial default.") } else { t("The microphone played back quietly in the headset, so you do not shout.") };
                if g.switch(t("Hear your own voice"), hint, &mut edit.audio.sidetone) {
                    let command = profile_call(&serial, "set_sidetone", json!(edit.audio.sidetone), revision);
                    if write_only {
                        // Replace a pending level write so turning it off cannot turn it back on.
                        later.push((format!("sidetone:{serial}"), command));
                    } else {
                        send.push(command);
                    }
                }
                let top = caps["audio"]["sidetone_max"].as_f64().unwrap_or(15.0);
                g.field(t("Level"), "", |ui| {
                    // This row is laid out right to left; reserve the right edge
                    // for Apply before the slider takes the remaining width.
                    if write_only {
                        let button = if edit.audio.sidetone { Button::primary(t("Apply")) } else { Button::secondary(t("Apply")) };
                        if ui.add(button.small().min_width(68.0).enabled(edit.audio.sidetone)).clicked() {
                            later.push((format!("sidetone:{serial}"), profile_call(&serial, "set_sidetone_level", json!(edit.audio.sidetone_level.round() as i64), revision)));
                        }
                    }
                    ui.add_enabled_ui(edit.audio.sidetone, |ui| {
                        if widgets::slider_field(ui, ("sidetone", &serial), &mut edit.audio.sidetone_level, 0.0..=top, 1.0, 0, "", 72.0) {
                            later.push((format!("sidetone:{serial}"), profile_call(&serial, "set_sidetone_level", json!(edit.audio.sidetone_level.round() as i64), revision)));
                        }
                    });
                });
            });
        }
        // Headsets differ in what they have: a setting one lacks is not in
        // what it reports, and gets no row.
        if audio["microphone_muted"].is_boolean() {
            g.field(t("Right now"), t("The mute button on the headset decides this."), |ui| {
                if audio["microphone_muted"] == true {
                    widgets::badge(ui, t("Muted"), theme::WARN);
                } else {
                    widgets::badge(ui, t("On"), ACCENT);
                }
            });
        }
        if caps["audio"]["microphone_volume"] == true && audio["microphone_volume"].is_number() {
            g.field(t("Microphone input level"), t("Adjusts the headset's hardware microphone gain through Windows."), |ui| {
                if widgets::slider_field(ui, ("microphone-volume", &serial), &mut edit.audio.microphone_volume, 0.0..=100.0, 1.0, 0, "%", 72.0) {
                    later.push((format!("microphone-volume:{serial}"), profile_call(&serial, "set_microphone_volume", json!(edit.audio.microphone_volume.round() as i64), revision)));
                }
            });
        }
        if audio["microphone_noise_cancelling"].is_boolean() && g.switch(t("Noise cancelling"), t("Takes background noise out of what the microphone picks up."), &mut edit.audio.noise_cancelling) {
            send.push(call(&serial, "set_microphone_noise_cancelling", json!(edit.audio.noise_cancelling)));
        }
        if audio["do_not_disturb"].is_boolean() && g.switch(t("Do not disturb"), t("Silences Bluetooth calls while you are on the 2.4 GHz receiver."), &mut edit.audio.do_not_disturb) {
            send.push(call(&serial, "set_do_not_disturb", json!(edit.audio.do_not_disturb)));
        }
        if audio["power_saving"].is_boolean() && g.switch(t("Power saving"), t("The headset's own setting for its 2.4 GHz link."), &mut edit.audio.power_saving) {
            send.push(call(&serial, "set_power_saving", json!(edit.audio.power_saving)));
        }
    });
    if !send.is_empty() || !later.is_empty() {
        edit.touch();
    }
    for command in send {
        app.send(command);
    }
    for (key, command) in later {
        app.debounce(key, command, 250);
    }
}

fn equalizer(app: &mut App, ui: &mut egui::Ui, device: &Device, caps: &Value) {
    let serial = device.serial.clone();
    let presets = names(&caps["audio"]["equalizer_presets"]);
    let frequencies: Vec<i64> = caps["audio"]["equalizer_frequencies"].as_array().map(|f| f.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    let low = caps["audio"]["equalizer_range"][0].as_f64().unwrap_or(-9.0);
    let high = caps["audio"]["equalizer_range"][1].as_f64().unwrap_or(6.0);
    // The BlackShark V3 X's equalizer is always on, and it has no custom
    // preset: each preset keeps a curve of its own, there to be changed.
    let has_switch = caps["audio"]["equalizer_switch"] != false;
    let per_preset = caps["audio"]["equalizer_curve_per_preset"] == true;
    // Decibels, unless the headset says its bands are in something else.
    let unit = caps["audio"]["equalizer_unit"].as_str().map_or(t("dB"), |_| "");
    let mut send: Vec<Command> = Vec::new();
    let mut later: Vec<(String, Command)> = Vec::new();
    let edit = app.edits.entry(serial.clone()).or_default();
    widgets::group(ui, t("Equalizer"), |g| {
        g.intro(t("Kept in the headset, so it also works on a phone or a console."));
        if has_switch && g.switch(t("Use the equalizer"), "", &mut edit.audio.equalizer) {
            send.push(call(&serial, "set_equalizer", json!(edit.audio.equalizer)));
        }
        let enabled = edit.audio.equalizer || !has_switch;
        let options: Vec<(String, String)> = presets.iter().map(|p| (p.clone(), preset_label(p).to_string())).collect();
        g.custom(|ui| {
            ui.add_enabled_ui(enabled, |ui| {
                widgets::stacked(ui, t("Preset"), |ui| {
                    if widgets::segmented(ui, &options, &mut edit.audio.preset) {
                        send.push(call(&serial, "set_equalizer_preset", json!(edit.audio.preset)));
                    }
                });
            });
        });
        if edit.audio.preset == "custom" || per_preset {
            if per_preset {
                g.ui.add_enabled_ui(enabled, |ui| {
                    widgets::note(ui, icon::INFO, theme::TEXT_FAINT, t("Each preset keeps a curve of its own. Moving a band changes the chosen preset, in the headset."));
                });
            }
            {
                // Just after another preset is chosen the curve here is still
                // the last one's: moved now, it would be written over the new
                // preset's own. The bands wait for the headset to say.
                let current = !per_preset || edit.audio.bands_of == edit.audio.preset;
                if !current {
                    g.ui.ctx().request_repaint_after(Duration::from_millis(300));
                }
                let mut changed = false;
                for (band, frequency) in frequencies.iter().enumerate() {
                    let Some(gain) = edit.audio.bands.get_mut(band) else { continue };
                    g.field(&band_label(*frequency), "", |ui| {
                        ui.add_enabled_ui(enabled && current, |ui| {
                            changed |= widgets::slider_field(ui, ("band", &serial, band), gain, low..=high, 1.0, 0, unit, 72.0);
                        });
                    });
                }
                if changed {
                    let gains: Vec<i64> = edit.audio.bands.iter().map(|g| g.round() as i64).collect();
                    later.push((format!("bands:{serial}"), call(&serial, "set_equalizer_bands", json!(gains))));
                }
            }
        }
    });
    if !send.is_empty() || !later.is_empty() {
        edit.touch();
    }
    for command in send {
        app.send(command);
    }
    for (key, command) in later {
        app.debounce(key, command, 300);
    }
}

/// The light on the USB receiver, which answers with the headset off too.
fn receiver(app: &mut App, ui: &mut egui::Ui, device: &Device, audio: &Value, leds: &[String]) {
    if leds.is_empty() {
        return;
    }
    let serial = device.serial.clone();
    let current = audio["dongle_led"].as_str().unwrap_or_default().to_string();
    let mut chosen = None;
    widgets::group(ui, t("Receiver"), |g| {
        g.field(t("Its light shows"), "", |ui| {
            widgets::select(ui, ("dongle-led", &serial), led_label(&current), ui.available_width().min(200.0), |ui| {
                for mode in leds {
                    if widgets::option(ui, *mode == current, led_label(mode)).clicked() {
                        chosen = Some(mode.clone());
                    }
                }
            });
        });
    });
    if let Some(mode) = chosen {
        app.send(call(&serial, "set_dongle_led", json!(mode)));
    }
}

/// Why a headset's settings cannot be shown, and what to do about it: it is
/// switched off, its receiver has stopped answering, or reading it failed.
fn unreachable(audio: &Value) -> (&'static str, String) {
    if audio["receiver_silent"] == true {
        (t("The receiver has stopped answering"), t("Unplug it and plug it back in. Some do this after hours with the headset switched off.").to_string())
    } else if let Some(error) = audio["error"].as_str() {
        (t("The headset could not be read"), error.to_string())
    } else {
        (t("The headset is switched off"), t("Switch it on to see and change its settings.").to_string())
    }
}

/// The one sound setting worth having on Home.
pub fn quick(app: &mut App, ui: &mut egui::Ui, device: &Device, detail: &Detail, caps: &Value) {
    let Some(audio) = detail.audio.as_ref().filter(|audio| audio["connected"] == true) else {
        let title = detail.audio.as_ref().map_or(t("The headset is switched off"), |audio| unreachable(audio).0);
        ui.label(widgets::dim(title));
        return;
    };
    let serial = device.serial.clone();
    let presets = names(&caps["audio"]["equalizer_presets"]);
    let current = if audio["equalizer"] == true { audio["equalizer_preset"].as_str().unwrap_or_default() } else { "" };
    let mut chosen = None;
    if !presets.is_empty() {
        widgets::row(ui, t("Equalizer"), "", |ui| {
        widgets::select(ui, ("home-eq", &serial), if current.is_empty() { t("Off") } else { preset_label(current) }, ui.available_width(), |ui| {
            for preset in &presets {
                if widgets::option(ui, preset == current, preset_label(preset)).clicked() {
                    chosen = Some(preset.clone());
                }
            }
        });
        });
    }
    if let Some(preset) = chosen {
        app.send(call(&serial, "set_equalizer_preset", json!(preset)));
    }
    // Only for a headset that says where its mute button stands.
    if audio["microphone_muted"].is_boolean() {
        widgets::row(ui, t("Microphone"), "", |ui| {
            if audio["microphone_muted"] == true {
                widgets::badge(ui, t("Muted"), theme::WARN);
            } else {
                widgets::badge(ui, t("On"), ACCENT);
            }
        });
    }
}

#[cfg(test)]
mod game_eq_tests {
    use super::*;

    #[test]
    fn quick_eq_requires_both_host_equalizers() {
        assert!(has_quick_eq(&json!({"audio": {"host_equalizer": {"presets": {"playback": {}, "microphone": {}}}}})));
        assert!(!has_quick_eq(&json!({"audio": {"host_equalizer": {"presets": {"playback": {}}}}})));
        assert!(!has_quick_eq(&json!({"audio": {"equalizer_presets": ["game"]}})));
    }

    #[test]
    fn quick_eq_activity_uses_both_applied_ready_directions() {
        let mut audio = json!({"connected": true, "host_equalizer": {
            "playback": {"status": "ready", "enabled": false},
            "microphone": {"status": "ready", "enabled": false}
        }});
        assert_eq!(quick_eq_active(Some(&audio)), Some(false));
        audio["host_equalizer"]["microphone"]["enabled"] = json!(true);
        assert_eq!(quick_eq_active(Some(&audio)), Some(true));
        audio["host_equalizer"]["microphone"]["status"] = json!("attach");
        assert_eq!(quick_eq_active(Some(&audio)), Some(false));
        audio["host_equalizer"]["playback"]["enabled"] = json!(true);
        assert_eq!(quick_eq_active(Some(&audio)), Some(true));
        audio["host_equalizer"]["playback"]["status"] = json!("attach");
        assert_eq!(quick_eq_active(Some(&audio)), None);
        audio["connected"] = json!(false);
        assert_eq!(quick_eq_active(Some(&audio)), None);
        assert_eq!(quick_eq_active(None), None);
    }

    #[test]
    fn custom_rule_copies_applied_base_bands_instead_of_effective_override() {
        let presets = json!({"game": [-2,-1,0,0,1,1,2,2,1,0]});
        let state = json!({"status": "ready", "bands": [3,0,1,0,0,0,0,0,0,0],
                           "playback_override": {"bands": [-2,-1,0,0,1,1,2,2,1,0]}});
        assert_eq!(game_eq_bands(&presets, &state, "custom"), Some(vec![3,0,1,0,0,0,0,0,0,0]));
        assert_eq!(game_eq_bands(&presets, &state, "game"), Some(vec![-2,-1,0,0,1,1,2,2,1,0]));
        assert!(game_eq_bands(&presets, &json!({"status":"attach", "bands":[0,0,0,0,0,0,0,0,0,0]}), "custom").is_none());
        assert!(game_eq_bands(&presets, &state, "unknown").is_none());
    }
}
