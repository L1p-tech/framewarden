//! Window theme, helper widgets, and view panels (toolbar, status, limit
//! search, live frame-time graph, and settings).

use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use egui_plot::{HLine, Line, Plot, PlotPoints};

use crate::config::{self, LimitMethod, Overlay};
use crate::{App, LINUX, SUGGEST_WARMUP, SUGGEST_WINDOW, SUGGEST_WINDOWS, Suggest, live, session};

const ROW_HEIGHT: f32 = 28.0;
/// Share of frames on the refresh grid from which Framewarden says VRR is off.
const GRID_HINT_SHARE: f64 = 0.2;
/// A game below this share of the limit while the GPU is less busy than
/// SHORT_QUEUE_BUSY percent is held back, not limited by the GPU.
const SHORT_QUEUE_SHORTFALL: f64 = 0.85;
const SHORT_QUEUE_BUSY: f64 = 85.0;

pub(crate) mod theme {
    use super::Color32;
    pub const BG: Color32 = Color32::from_rgb(32, 32, 32);
    pub const FIELD: Color32 = Color32::from_rgb(45, 45, 45);
    pub const HOVER: Color32 = Color32::from_rgb(58, 58, 58);
    pub const TEXT: Color32 = Color32::from_rgb(225, 225, 225);
    pub const DIM: Color32 = Color32::from_rgb(145, 145, 145);
    pub const GUIDE: Color32 = Color32::from_rgb(105, 105, 105);
    pub const ACCENT: Color32 = Color32::from_rgb(46, 196, 134);
    pub const ACCENT_BG: Color32 = Color32::from_rgb(32, 70, 56);
    pub const CAUTION: Color32 = Color32::from_rgb(235, 180, 70);
    pub const WARN: Color32 = Color32::from_rgb(230, 120, 95);
}

pub(crate) fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = theme::BG;
    v.window_fill = theme::BG;
    v.extreme_bg_color = theme::FIELD;
    v.override_text_color = Some(theme::TEXT);
    v.selection.bg_fill = theme::ACCENT_BG;
    v.selection.stroke = Stroke::new(1.0, theme::ACCENT);
    for (w, fill) in [
        (&mut v.widgets.inactive, theme::FIELD),
        (&mut v.widgets.hovered, theme::HOVER),
        (&mut v.widgets.active, theme::HOVER),
    ] {
        w.weak_bg_fill = fill;
        w.bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
        w.corner_radius = CornerRadius::same(4);
    }
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
        s.spacing.interact_size.y = ROW_HEIGHT;
    });
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).size(11.0).color(theme::DIM));
}

fn choice(ui: &mut egui::Ui, selected: bool, text: &str) -> egui::Response {
    let rich = RichText::new(text);
    ui.add(egui::Button::selectable(selected, if selected { rich.color(theme::ACCENT) } else { rich }))
}

/// Verdict and colour for a measurement, judged by frame time jitter.
fn smoothness(jitter_ms: f64) -> (&'static str, Color32) {
    if jitter_ms < 1.0 {
        ("Smooth", theme::ACCENT)
    } else if jitter_ms < 3.0 {
        ("Minor stutters", theme::CAUTION)
    } else {
        ("Stutters", theme::WARN)
    }
}

fn method_name(m: LimitMethod) -> &'static str {
    match m {
        LimitMethod::Late => "Low latency",
        LimitMethod::Early => "Smooth",
    }
}

impl App {
    pub(crate) fn suggest_ui(&mut self, ui: &mut egui::Ui) {
        enum Action {
            Start,
            Cancel,
            Apply(u32),
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| match &self.suggest {
            None if self.live.is_some() => {
                if ui.small_button("Find best limit").on_hover_text(
                    "Lets the game run without a limit for about 20 seconds, then suggests the highest limit it holds. \
                     Your limit comes back afterwards. Play a busy scene meanwhile.",
                ).clicked() {
                    action = Some(Action::Start);
                }
            }
            None => {}
            Some(Suggest::Measuring { started, last_sample, windows, .. }) => {
                let remaining_windows = SUGGEST_WINDOWS.saturating_sub(*windows);
                let left = match last_sample {
                    None => (SUGGEST_WARMUP + SUGGEST_WINDOW * SUGGEST_WINDOWS).saturating_sub(started.elapsed()).as_secs(),
                    Some(t) => (SUGGEST_WINDOW * remaining_windows).saturating_sub(t.elapsed()).as_secs(),
                };
                ui.label(RichText::new(format!("Measuring without a limit … {left} s. Play a busy scene.")).color(theme::CAUTION));
                if ui.small_button("Cancel").clicked() {
                    action = Some(Action::Cancel);
                }
            }
            Some(Suggest::Done(s)) => {
                let why = if s.divisor {
                    format!("a divisor of your refresh rate, because Adaptive Sync is off; the game holds {:.0} FPS in 99 % of the frames", s.holds)
                } else {
                    format!("the game holds {:.0} FPS in 99 % of the frames", s.holds)
                };
                ui.label(RichText::new(format!("Suggested limit: {} FPS, {why}.", s.fps)).color(theme::ACCENT));
                if ui.small_button("Apply").clicked() {
                    action = Some(Action::Apply(s.fps));
                }
                if ui.small_button("Dismiss").clicked() {
                    action = Some(Action::Cancel);
                }
            }
            Some(Suggest::Failed(why)) => {
                ui.label(RichText::new(*why).color(theme::CAUTION));
                if ui.small_button("Dismiss").clicked() {
                    action = Some(Action::Cancel);
                }
            }
        });
        match action {
            Some(Action::Start) => {
                self.suggest = Some(Suggest::Measuring {
                    started: Instant::now(),
                    last_sample: None,
                    was_enabled: self.settings.enabled,
                    windows: 0,
                    frames: Vec::new(),
                });
                self.settings.enabled = false;
                self.save_if_due(true);
            }
            Some(Action::Cancel) => self.cancel_suggestion(),
            Some(Action::Apply(fps)) => {
                self.settings.fps = config::clamp_fps(fps);
                self.settings.enabled = true;
                self.suggest = None;
                self.save_if_due(true);
            }
            None => {}
        }
    }

    pub(crate) fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let menu = ui
                .add(egui::Button::selectable(self.show_settings, "").min_size(Vec2::new(ROW_HEIGHT + 4.0, ROW_HEIGHT)))
                .on_hover_text("Settings");
            if menu.clicked() {
                self.show_settings = !self.show_settings;
            }
            let c = menu.rect.center();
            let color = if self.show_settings { theme::ACCENT } else { theme::TEXT };
            for dy in [-4.0, 0.0, 4.0] {
                ui.painter().line_segment(
                    [egui::pos2(c.x - 6.0, c.y + dy), egui::pos2(c.x + 6.0, c.y + dy)],
                    Stroke::new(1.5, color),
                );
            }

            let on = self.settings.enabled;
            let power = egui::Button::selectable(on, RichText::new(if on { "ON" } else { "OFF" }).strong().color(if on { theme::ACCENT } else { theme::DIM }))
                .min_size(Vec2::new(48.0, ROW_HEIGHT));
            if ui.add(power).on_hover_text("Turn the limiter on or off").clicked() {
                self.settings.enabled = !on;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("FPS").color(theme::DIM));
                ui.add_enabled(
                    on,
                    egui::DragValue::new(&mut self.settings.fps)
                        .range(config::FPS_RANGE)
                        .speed(0.2)
                        .update_while_editing(false)
                        .min_size(Vec2::new(64.0, ROW_HEIGHT)),
                )
                .on_hover_text("Drag or click to type");
            });
        });
    }

    pub(crate) fn info_ui(&self, ui: &mut egui::Ui) {
        let s = &self.settings;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            match (&self.game, s.enabled) {
                (Some(g), true) => {
                    ui.label(RichText::new("Limiting:").color(theme::DIM));
                    ui.label(g).on_hover_text("The FPS limit is remembered for this game.");
                }
                (Some(g), false) => {
                    ui.label(RichText::new("Running:").color(theme::DIM));
                    ui.label(g);
                    ui.label(RichText::new("·  limiter off").color(theme::DIM));
                }
                (None, _) => {
                    ui.label(RichText::new("No game running").color(theme::DIM))
                        .on_hover_text(if LINUX && s.auto_steam {
                            "Start a Steam game; Framewarden limits it by itself. Games outside Steam need the launch option from the settings."
                        } else if LINUX {
                            "Start a game with the launch option from the settings, or enable \"Limit every Steam game\" in the settings."
                        } else {
                            "Start a Vulkan or a 64-bit Direct3D 10, 11 or 12 game; Framewarden finds it when its window is in front."
                        });
                }
            }
        });
        ui.horizontal(|ui| {
            if s.enabled {
                ui.label(RichText::new(format!(
                    "{} FPS  ·  {:.2} ms  ·  {}", s.fps, 1000.0 / s.fps as f64, method_name(s.method)
                )).color(theme::DIM));
            }
            if let Some(r) = &self.gpu_reading {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("GPU {:.0} W  ·  {:.0} °C", r.watts, r.celsius)).color(theme::DIM))
                        .on_hover_text("Live power draw and temperature of the graphics card. A limit keeps both down.");
                });
            }
        });

        let measurement = if let Some((_, st)) = &self.live {
            Some(("Live".to_owned(), st, String::new()))
        } else if let Some((_, st)) = &self.last_live {
            Some(("Last session".to_owned(), st, String::new()))
        } else {
            self.session.as_ref().map(|sess| {
                let ago = SystemTime::now().duration_since(sess.modified).unwrap_or_default().as_secs();
                let ago = if ago < 90 { format!("  ·  {ago} s ago") } else { format!("  ·  {} min ago", ago / 60) };
                let game = sess.path.file_stem().and_then(|n| n.to_str()).and_then(|n| n.split('_').next()).unwrap_or("game");
                (game.to_owned(), &sess.stats, ago)
            })
        };
        let on_screen = self.shown.as_ref().filter(|_| self.live.is_some());
        if let Some((source, st, ago)) = measurement {
            let on_screen_stats = on_screen.map(|(_, s)| s);
            let (verdict, color) = smoothness(on_screen_stats.unwrap_or(st).jitter_ms);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(format!("{source}  ·")).color(theme::DIM));
                let r = ui.label(RichText::new(verdict).color(color));
                if color != theme::ACCENT {
                    r.on_hover_text("Spikes mean the PC or the game cannot hold the target. Lower the limit or the graphics settings until the line stays flat.");
                }
                ui.label(RichText::new(format!(
                    "·  avg {:.0}  ·  1% low {:.0}  ·  jitter {:.2} ms{ago}",
                    st.avg_fps, st.low1_fps, st.jitter_ms
                )).color(theme::DIM));
                if let Some(s) = on_screen_stats {
                    ui.label(RichText::new("·").color(theme::DIM));
                    ui.label(RichText::new(format!("on screen {:.2} ms", s.jitter_ms)).color(theme::TEXT)).on_hover_text(
                        "Jitter of the frames as the display got them, reported by the driver. \
                         The verdict follows this line, because it is what you see.",
                    );
                }
            });
        }
        if let (Some((shown, _)), Some(d), Some(fps)) = (on_screen, &self.display, self.target())
            && session::on_refresh_grid(shown, d.refresh, fps) >= GRID_HINT_SHARE
        {
            let hz = d.hz();
            let fix = if LINUX { "Set Adaptive Sync to Always in System Settings → Display" } else { "Turn on Adaptive Sync for this game" };
            let fix = match (1..=8).filter(|k| hz % k == 0).map(|k| hz / k).find(|&f| f <= fps) {
                Some(even) => format!("{fix}, or limit to {even} FPS."),
                None => format!("{fix}."),
            };
            ui.label(RichText::new(format!(
                "Frames reach the screen in steps of the {hz} Hz refresh, so they look uneven although the game sends them evenly. \
                 Adaptive Sync is not active for this game. {fix}"
            )).color(theme::CAUTION));
        }
        if let (true, Some(_), Some((_, st)), Some(fps), Some(busy)) =
            (LINUX && self.settings.short_queue, &self.game, &self.live, self.target(), self.gpu_busy)
            && st.avg_fps < fps as f64 * SHORT_QUEUE_SHORTFALL
            && busy < SHORT_QUEUE_BUSY
        {
            ui.label(RichText::new(format!(
                "The game stays below the limit while the graphics card is only {busy:.0} % busy. \
                 Short render queue can keep AMD cards at a low clock: turn it off in the settings under Mode and update the launch option."
            )).color(theme::CAUTION));
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).color(theme::CAUTION));
        }
        for e in [&self.error, &self.install_error].into_iter().flatten() {
            ui.label(RichText::new(e).color(theme::WARN));
        }
    }

    pub(crate) fn graph_ui(&self, ui: &mut egui::Ui) {
        let height = ui.available_height().max(80.0);
        egui::Frame::new().fill(theme::FIELD).corner_radius(CornerRadius::same(4)).show(ui, |ui| {
            ui.set_min_size(Vec2::new(ui.available_width(), height));
            let from_layer = self.live.as_ref().or(self.last_live.as_ref());
            let data = match (from_layer, &self.session) {
                (Some((frames, stats)), _) => Some((frames, stats)),
                (None, Some(s)) => Some((&s.frametimes, &s.stats)),
                (None, None) => None,
            };
            let Some((frametimes, stats)) = data else {
                ui.centered_and_justified(|ui| {
                    let hint = if LINUX && self.settings.auto_steam {
                        "Start a Steam game. Games outside Steam need the launch option from the settings."
                    } else if LINUX {
                        "Add the launch option from the settings to a game, or turn on \"Limit every Steam game\"."
                    } else {
                        "Start a game. Framewarden finds it when its window is in front."
                    };
                    ui.label(RichText::new(hint).color(theme::DIM));
                });
                return;
            };
            let target_ms = self.target().map(|t| 1000.0 / t as f64);
            let is_live = from_layer.is_some();
            let shown = self.shown.as_ref().filter(|_| self.live.is_some()).map(|(s, _)| s);
            let max = frametimes.iter().chain(shown.into_iter().flatten()).cloned().fold(0.0, f64::max);
            // Time axis ending now, so the graph scrolls evenly whatever the frame rate.
            let timeline = |intervals: &[f64]| -> PlotPoints {
                let mut t = 0.0;
                let mut pts: Vec<[f64; 2]> = intervals.iter().rev().map(|ft| {
                    let p = [-t, *ft];
                    t += ft / 1000.0;
                    p
                }).collect();
                pts.reverse();
                pts.into()
            };
            let points: PlotPoints = if is_live {
                timeline(frametimes)
            } else {
                frametimes.iter().enumerate().map(|(i, ft)| [i as f64, *ft]).collect()
            };
            let shown_points = shown.map(|s| timeline(s));
            let mut plot = Plot::new("frametimes");
            if is_live {
                plot = plot.include_x(-live::WINDOW_MS / 1000.0).include_x(0.0);
            }
            plot
                .height(height)
                .show_background(false)
                .show_axes(false)
                .show_x(false)
                .show_y(false)
                .allow_drag(false)
                .allow_zoom(false)
                .allow_scroll(false)
                .allow_boxed_zoom(false)
                .allow_double_click_reset(false)
                .set_margin_fraction(Vec2::new(0.0, 0.05))
                .include_y(0.0)
                .include_y((max * 1.15).max(target_ms.unwrap_or(0.0) * 2.0))
                .show(ui, |p| {
                    p.line(Line::new("frame time", points).color(smoothness(stats.jitter_ms).1).width(1.5).fill(0.0).fill_alpha(0.3));
                    if let Some(points) = shown_points {
                        p.line(Line::new("on screen", points).color(theme::TEXT).width(1.0));
                    }
                    if let Some(t) = target_ms {
                        p.hline(HLine::new("target", t).color(theme::GUIDE).width(1.0));
                    }
                });
        });
    }

    pub(crate) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let display = self.display.clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let s = &mut self.settings;

            section(ui, "Presets");
            let mut presets: Vec<(u32, String, &str)> = [30, 40, 60, 90, 120, 144].iter().map(|p| (*p, p.to_string(), "")).collect();
            // Labelled presets go first among equal values, so they survive dedup_by_key.
            if let Some(d) = &display {
                let hz = d.hz();
                for (div, label, hint) in [
                    (4, "Hz/4", "A quarter of the refresh rate: every frame stays on screen for exactly four refreshes"),
                    (3, "Hz/3", "A third of the refresh rate: every frame stays on screen for exactly three refreshes"),
                    (2, "Hz/2", "Half the refresh rate: even pacing without VRR"),
                ] {
                    if hz % div == 0 {
                        let fps = hz / div;
                        presets.push((fps, format!("{fps} ({label})"), hint));
                    }
                }
                presets.push((d.vrr_cap(), format!("{} (VRR)", d.vrr_cap()), "Just below the refresh rate so FreeSync never turns off"));
                presets.push((hz, format!("{hz} (Hz)"), "Same as the refresh rate"));
            }
            presets.retain(|p| config::FPS_RANGE.contains(&p.0));
            presets.sort_by_key(|p| (p.0, p.2.is_empty()));
            presets.dedup_by_key(|p| p.0);
            ui.horizontal_wrapped(|ui| {
                for (fps, label, hint) in &presets {
                    let r = choice(ui, s.fps == *fps, label);
                    let r = if hint.is_empty() { r } else { r.on_hover_text(*hint) };
                    if r.clicked() {
                        s.fps = *fps;
                    }
                }
            });

            section(ui, "Mode");
            ui.horizontal(|ui| {
                for (m, hint) in [
                    (LimitMethod::Late, "Waits after the frame is shown. Least input lag."),
                    (LimitMethod::Early, "Waits before the frame is shown. Most even frame times, a bit more lag."),
                ] {
                    if choice(ui, s.method == m, method_name(m)).on_hover_text(hint).clicked() {
                        s.method = m;
                    }
                }
            });
            if LINUX {
                ui.checkbox(&mut s.short_queue, "Short render queue")
                    .on_hover_text("For Proton games (DXVK, VKD3D-Proton): the game may prepare only one frame ahead, \
                                    so the limit also holds back input. Cuts lag by up to a few frames. On AMD cards it can \
                                    keep the GPU at a low clock, so a game stays well below the limit: turn it off then. \
                                    Changes the launch option below.");
                ui.checkbox(&mut s.auto_steam, "Limit every Steam game")
                    .on_hover_text("Framewarden's layer takes part in every Steam game by itself, without a launch option. \
                                    Games with anti-cheat in their folder are left alone. When it is off, only games \
                                    started with the launch option below are limited.");
                ui.label(RichText::new(
                    "Games with AMD Anti-Lag hand the limit to the driver, which waits right before input is read.",
                ).size(11.0).color(theme::DIM));
            }

            section(ui, "Games");
            if self.games.is_empty() {
                let hint = if LINUX {
                    "Games you play with Framewarden show up here with their FPS."
                } else {
                    "Games you play show up here with their FPS. Supports Vulkan and 64-bit Direct3D 10, 11 and 12 games."
                };
                ui.label(RichText::new(hint).size(11.0).color(theme::DIM));
            }
            let mut remove = None;
            let mut games_changed = false;
            for (name, fps) in &mut self.games {
                let current = self.game.as_ref() == Some(name);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Remove").on_hover_text("Forget this game's FPS").clicked() {
                            remove = Some(name.clone());
                        }
                        let r = ui.add(egui::DragValue::new(fps)
                            .range(config::FPS_RANGE)
                            .speed(0.2)
                            .update_while_editing(false)
                            .min_size(Vec2::new(64.0, ROW_HEIGHT)));
                        if r.changed() {
                            games_changed = true;
                            if current {
                                s.fps = *fps;
                            }
                        }
                        let text = RichText::new(name.as_str());
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let label = ui.add(egui::Label::new(if current { text.color(theme::ACCENT) } else { text }).truncate());
                            if current {
                                label.on_hover_text("Running now");
                            }
                        });
                    });
                });
            }
            if let Some(name) = remove {
                self.games.remove(&name);
                games_changed = true;
            }
            if games_changed && let Err(e) = config::save_games(&self.games, &self.paths.games_file) {
                self.error = Some(format!("Could not save per-game FPS: {e}"));
            }

            section(ui, "Overlay");
            ui.horizontal(|ui| {
                for (val, name) in [(Overlay::Off, "Off"), (Overlay::Compact, "FPS"), (Overlay::Graph, "FPS + graph")] {
                    if choice(ui, s.overlay == val, name).clicked() {
                        s.overlay = val;
                    }
                }
            });
            if s.overlay != Overlay::Off && !LINUX {
                ui.label(RichText::new(
                    "Shows over the game while it is in front, in borderless or windowed mode, not in exclusive fullscreen.",
                ).size(11.0).color(theme::DIM));
            } else if s.overlay != Overlay::Off {
                let (text, color) = if self.mangohud_installed {
                    ("The overlay comes from MangoHud and changes the launch option below.", theme::DIM)
                } else {
                    ("The overlay needs MangoHud, which is not installed.", theme::WARN)
                };
                ui.label(RichText::new(text).size(11.0).color(color));
            }

            if LINUX {
                section(ui, "Steam launch option");
                ui.label(RichText::new(if s.auto_steam {
                    "Only needed for the short render queue, the MangoHud overlay and games outside Steam, \
                     or to limit a game with anti-cheat on purpose."
                } else {
                    "Put this into a game's Properties → Launch Options in Steam to limit it."
                }).size(11.0).color(theme::DIM));
                let opt = self.paths.launch_option(s);
                ui.horizontal(|ui| {
                    let copied = self.copied_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(if copied { "Copied" } else { "Copy" }).min_size(Vec2::new(64.0, ROW_HEIGHT))).clicked() {
                            ui.ctx().copy_text(opt.clone());
                            self.copied_at = Some(Instant::now());
                        }
                        ui.add(egui::TextEdit::singleline(&mut opt.as_str())
                            .desired_width(ui.available_width())
                            .font(egui::TextStyle::Monospace));
                    });
                });
                if s.overlay != Overlay::Off {
                    ui.label(RichText::new(format!(
                        "In game: {} record measurement  ·  {} overlay",
                        config::LOG_HOTKEY, config::OVERLAY_HOTKEY
                    )).size(11.0).color(theme::DIM));
                }
            }

            section(ui, "Hotkeys");
            ui.label(RichText::new(if LINUX {
                "On KDE Plasma these keys are set up automatically and work from the next login; change them in \
                 System Settings → Keyboard → Shortcuts → Framewarden. On other desktops, bind the commands yourself."
            } else {
                "Work in every game while Framewarden runs, also minimized."
            }).size(11.0).color(theme::DIM));
            for (keys, arg, what) in [
                ("Alt+Shift+L", "--toggle", "limiter on/off"),
                ("Alt+Shift+↑", "--fps-up", "+5 FPS"),
                ("Alt+Shift+↓", "--fps-down", "−5 FPS"),
            ] {
                ui.horizontal(|ui| {
                    ui.add_sized([84.0, ROW_HEIGHT], egui::Label::new(RichText::new(keys).size(11.0)));
                    ui.label(RichText::new(what).size(11.0).color(theme::DIM));
                    if LINUX {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cmd = format!("{} {arg}", self.exe);
                            ui.add(egui::TextEdit::singleline(&mut cmd.as_str())
                                .desired_width(ui.available_width())
                                .font(egui::TextStyle::Monospace));
                        });
                    }
                });
            }

            if let Some(d) = &display {
                section(ui, "Display");
                let vrr = match d.vrr {
                    Some(true) => RichText::new("VRR on").color(theme::ACCENT),
                    Some(false) => RichText::new("VRR off").color(theme::WARN),
                    None => RichText::new("VRR unknown").color(theme::DIM),
                };
                ui.horizontal(|ui| {
                    ui.label(format!("{}  ·  {:.0} Hz  ·", d.name, d.refresh));
                    ui.label(vrr);
                });
            }

            section(ui, "Setup");
            let mut tips: Vec<(String, Color32)> = Vec::new();
            if let Some(d) = &display {
                if s.fps > d.hz() {
                    tips.push((format!("Your limit is above {} Hz. Frames above the refresh rate are never shown.", d.hz()), theme::WARN));
                }
                match d.vrr {
                    Some(true) => tips.push((format!("Adaptive Sync is on. Keep the limit at {} FPS or lower so it stays active.", d.vrr_cap()), theme::DIM)),
                    Some(false) => tips.push(("Fixed refresh rate: turn on V-Sync in the game against tearing, or enable Adaptive Sync in System Settings → Display.".to_owned(), theme::DIM)),
                    None => {}
                }
            }
            for tip in [
                "Turn off in-game and driver frame limiters so only one limiter runs.",
                "Turn on motion blur in the game: it smooths camera movement between frames.",
                "Play with a gamepad: analog sticks feel smooth at a lower FPS than a mouse.",
            ] {
                tips.push((tip.to_owned(), theme::DIM));
            }
            for (tip, color) in tips {
                ui.label(RichText::new(format!("•  {tip}")).size(11.0).color(color));
            }
            section(ui, "Frame generation");
            ui.label(RichText::new(
                "The limit counts generated frames too. Keep at least 50–60 real FPS for responsive controls: \
                 100–120 FPS with 2×, 150–180 FPS with 3×, 200–240 FPS with 4×. \
                 With Lossless Scaling (LSFG) set the limit to 50–60 FPS; LSFG multiplies it afterwards.",
            ).size(11.0).color(theme::DIM));

            section(ui, "Anti-cheat");
            ui.label(RichText::new(if LINUX {
                "Framewarden's Vulkan layer is loaded into Steam games and into games started with the launch option. \
                 It stays out of Steam games with anti-cheat (EAC, BattlEye and others) in their folder, but cannot spot every kind. \
                 Online games may not allow a limiter. Use it for single-player games, at your own risk."
            } else {
                "Framewarden loads its DLL into the Direct3D game in front, and its Vulkan layer into every Vulkan \
                 program. Both stay out of games where they find anti-cheat (EAC, BattlEye, Vanguard and others), \
                 but cannot spot every kind. Use it for single-player games, \
                 at your own risk; online games may ban you."
            }).size(11.0).color(theme::DIM));
        });
    }
}
