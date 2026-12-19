//! Shared installed-game picker for full profiles and independent output EQ.

use crate::settings::GameTarget;
use egui::{vec2, Align, ColorImage, Frame, Layout, RichText, Sense, TextureHandle, TextureOptions};
use openrazer_studio_core::games::{self, Game};
use openrazer_studio_core::theme::{self, icon, ACCENT, BORDER, TEXT, TEXT_DIM};
use openrazer_studio_core::widgets::{self, Button};
use openrazer_studio_core::{t, tf};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

struct Tile {
    game: Game,
    cover: Option<TextureHandle>,
}

type Scan = Vec<(Game, Option<ColorImage>)>;

#[derive(Default)]
pub struct Library {
    tiles: Vec<Tile>,
    pending: Option<Receiver<Scan>>,
    updated: Option<Instant>,
    failed: bool,
    search: String,
    selected: Option<PathBuf>,
    executable: Option<PathBuf>,
}

fn thumbnail(path: &Path) -> Option<ColorImage> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4 * 1024 * 1024 { return None; }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(192, 108).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw()))
}

impl Library {
    pub fn scan_finished(&self) -> bool {
        self.pending.is_none() && (self.updated.is_some() || self.failed)
    }

    /// Screenshot hook: exercise the details panel without driving the user's
    /// foreground window or saving an actual link.
    pub fn preview_selection(&mut self, query: &str) -> bool {
        if self.selected.is_some() || !self.scan_finished() { return false; }
        let query = query.to_lowercase();
        let Some(tile) = self.tiles.iter().find(|tile| tile.game.name.to_lowercase().contains(&query)) else { return false; };
        self.search = query;
        self.selected = Some(tile.game.directory.clone());
        self.executable = tile.game.executables.first().cloned();
        true
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        self.selected = None;
        self.executable = None;
        self.search.clear();
        if self.updated.is_none_or(|when| when.elapsed() > Duration::from_secs(300)) {
            self.scan(ctx);
        }
    }

    fn scan(&mut self, ctx: &egui::Context) {
        if self.pending.is_some() { return; }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.failed = false;
        let started = std::thread::Builder::new().name("game-library".into()).spawn(move || {
            let result = games::discover().into_iter().map(|game| {
                let picture = game.cover.as_deref().and_then(thumbnail);
                (game, picture)
            }).collect();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        if started.is_ok() { self.pending = Some(rx); } else { self.failed = true; }
    }

    fn collect(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Ok(result) => {
                self.tiles = result.into_iter().map(|(game, picture)| {
                    let cover = picture.map(|p| ctx.load_texture(format!("game-cover-{}", game.directory.display()), p, TextureOptions::LINEAR));
                    Tile { game, cover }
                }).collect();
                self.pending = None;
                self.updated = Some(Instant::now());
                self.selected = None;
                self.executable = None;
            }
            Err(TryRecvError::Disconnected) => { self.pending = None; self.failed = true; }
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }

    /// The caller commits the returned target only as part of its existing
    /// profile/EQ assignment flow. Selecting a game never changes audio.
    pub fn picker(&mut self, ui: &mut egui::Ui) -> Option<GameTarget> {
        self.collect(ui.ctx());
        ui.horizontal(|ui| {
            widgets::text_field(ui, &mut self.search, t("Search games"), (ui.available_width() - 112.0).max(100.0));
            if ui.add(Button::secondary(t("Refresh")).icon(icon::SYNC).width(106.0).enabled(self.pending.is_none())).clicked() {
                self.scan(ui.ctx());
            }
        });
        if self.pending.is_some() {
            ui.horizontal(|ui| { ui.spinner(); ui.label(widgets::dim(t("Finding installed games…"))); });
        } else if self.failed {
            ui.label(RichText::new(t("Could not scan for games. Try refreshing.")).color(theme::WARN));
        } else {
            ui.label(widgets::faint(tf("{} installed games found", &[&self.tiles.len().to_string()])));
        }
        let query = self.search.trim().to_lowercase();
        let mut chosen = None;
        ui.columns(2, |columns| {
            let left = &mut columns[0];
            egui::ScrollArea::vertical().id_salt("installed-games").max_height(340.0).show(left, |ui| {
                let mut count = 0;
                for tile in &self.tiles {
                    let game = &tile.game;
                    if !query.is_empty() && !game.name.to_lowercase().contains(&query) && !game.source.to_lowercase().contains(&query)
                        && !game.executables.iter().any(|path| path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().contains(&query))) { continue; }
                    count += 1;
                    let active = self.selected.as_ref() == Some(&game.directory);
                    let rect = Frame::new().fill(if active { theme::SURFACE_HI } else { theme::WELL })
                        .stroke(egui::Stroke::new(1.0, if active { ACCENT } else { BORDER }))
                        .corner_radius(egui::CornerRadius::same(6)).inner_margin(8).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (place, _) = ui.allocate_exact_size(vec2(84.0, 48.0), Sense::hover());
                                ui.painter().rect_filled(place, 4.0, theme::SURFACE);
                                if let Some(cover) = &tile.cover {
                                    let size = cover.size_vec2();
                                    let scale = (place.width() / size.x).min(place.height() / size.y);
                                    let fitted = egui::Rect::from_center_size(place.center(), size * scale);
                                    ui.painter().image(cover.id(), fitted, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                                } else {
                                    ui.painter().text(place.center(), egui::Align2::CENTER_CENTER, icon::GAME, theme::icon_font(23.0), TEXT_DIM);
                                }
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&game.name).font(theme::bold(13.0)).color(TEXT));
                                    let drive = game.directory.components().next().map(|p| p.as_os_str().to_string_lossy()).unwrap_or_default();
                                    ui.label(widgets::faint(format!("{} · {}", game.source, drive)));
                                });
                            });
                        }).response;
                    if rect.interact(Sense::click()).on_hover_text(game.directory.display().to_string()).clicked() {
                        self.selected = Some(game.directory.clone());
                        self.executable = game.executables.first().cloned();
                    }
                }
                if count == 0 && self.pending.is_none() {
                    ui.label(widgets::dim(if query.is_empty() { t("No installed games found. You can still browse for an executable.") } else { t("No matching games") }));
                }
            });
            let right = &mut columns[1];
            let Some(tile) = self.tiles.iter().find(|tile| self.selected.as_ref() == Some(&tile.game.directory)) else {
                right.label(widgets::dim(t("Select a game to choose its executable.")));
                return;
            };
            let game = &tile.game;
            right.label(RichText::new(&game.name).font(theme::bold(16.0)).color(TEXT));
            right.label(widgets::faint(game.directory.display().to_string()));
            right.label(widgets::dim(t("Choose the executable that runs the game, rather than its launcher.")));
            egui::ScrollArea::vertical().id_salt("game-executables").max_height(190.0).show(right, |ui| {
                for path in &game.executables {
                    let label = path.strip_prefix(&game.directory).unwrap_or(path).display().to_string();
                    if ui.selectable_label(self.executable.as_ref() == Some(path), label).clicked() {
                        self.executable = Some(path.clone());
                    }
                }
            });
            if game.executables.is_empty() { right.label(widgets::faint(t("No executable found"))); }
            if right.add(Button::secondary(t("Browse")).icon(icon::FOLDER).small()).clicked() {
                if let Some(path) = rfd::FileDialog::new().set_directory(&game.directory).add_filter(t("Programs"), &["exe"]).pick_file().filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))) {
                    self.executable = Some(path);
                }
            }
            if let Some(path) = &self.executable {
                right.label(widgets::faint(path.display().to_string()));
                if right.add(Button::primary(t("Use this executable")).icon(icon::CHECK)).clicked() {
                    chosen = Some(GameTarget { name: game.name.clone(), path: path.clone() });
                }
            }
        });
        ui.add_space(8.0);
        if ui.add(Button::secondary(t("Browse for another game")).icon(icon::FOLDER)).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter(t("Programs"), &["exe"]).pick_file().filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))) {
                let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                chosen = Some(GameTarget { name, path });
            }
        }
        chosen
    }

    pub fn dialog(&mut self, ctx: &egui::Context, open: &mut bool) -> Option<GameTarget> {
        let mut choice = None;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("game-library")).frame(Frame::new().fill(theme::SURFACE)
            .stroke(egui::Stroke::new(1.0, theme::BORDER_HI)).corner_radius(egui::CornerRadius::same(theme::RADIUS))
            .shadow(theme::shadow()).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(680.0);
                ui.label(RichText::new(t("Game library")).font(theme::bold(18.0)).color(TEXT));
                choice = self.picker(ui);
                widgets::divider(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel = ui.add(Button::secondary(t("Cancel")).min_width(100.0)).clicked();
                });
            });
        if choice.is_some() || cancel || modal.should_close() { *open = false; }
        choice
    }
}
