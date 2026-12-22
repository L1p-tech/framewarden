#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod display;
mod game;
mod gpu;
mod install;
mod live;
#[cfg(windows)]
mod agent;
#[cfg(windows)]
mod inject;
#[cfg(any(windows, test))]
mod known;
mod session;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use config::{LimitMethod, Overlay, Paths, Settings};
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, Stroke, Vec2};
use egui_plot::{HLine, Line, Plot, PlotPoints};

/// Wait this long after the last change before writing, so dragging the FPS
/// value does not make MangoHud reload on every step.
const SAVE_DELAY: Duration = Duration::from_millis(400);
const KEEP_LOGS: usize = 20;
/// Linux uses the Vulkan layer in Steam games, MangoHud and KDE hotkeys; on Windows the app loads its hook into the game in front.
const LINUX: bool = cfg!(unix);
const ROW_HEIGHT: f32 = 28.0;
/// Repaint interval while live data comes in (about 60 FPS for a smoothly scrolling graph).
const LIVE_REPAINT: Duration = Duration::from_millis(16);
const LIVE_STATS_INTERVAL: Duration = Duration::from_millis(500);
/// Frames on screen needed in the live window before they count; fewer
/// means the driver does not report them.
const MIN_SHOWN: usize = 60;
/// Share of frames on the refresh grid from which Framewarden says VRR is off.
const GRID_HINT_SHARE: f64 = 0.2;
/// A game below this share of the limit while the GPU is less busy than
/// SHORT_QUEUE_BUSY percent is held back, not limited by the GPU.
const SHORT_QUEUE_SHORTFALL: f64 = 0.85;
const SHORT_QUEUE_BUSY: f64 = 85.0;
/// The limit search lets the game run free for a second, then samples this
/// many windows of the live graph, one after the other.
const SUGGEST_WARMUP: Duration = Duration::from_secs(1);
const SUGGEST_WINDOW: Duration = Duration::from_millis(live::WINDOW_MS as u64);
const SUGGEST_WINDOWS: u32 = 4;

enum Suggest {
    Measuring { started: Instant, last_sample: Option<Instant>, was_enabled: bool, windows: u32, frames: Vec<f64> },
    Done(session::Suggestion),
    Failed(&'static str),
}

mod theme {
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

fn apply_theme(ctx: &egui::Context) {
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

struct App {
    paths: Paths,
    settings: Settings,
    saved: Settings,
    /// When the settings last changed while not saved yet, and to what.
    changed_at: Option<(Instant, Settings)>,
    error: Option<String>,
    copied_at: Option<Instant>,
    show_settings: bool,
    game: Option<String>,
    games: BTreeMap<String, u32>,
    /// Windows: the thread that hooks games and draws the overlay.
    #[cfg(windows)]
    agent: std::sync::Arc<agent::Shared>,
    /// Windows: why the game in front is not limited (anti-cheat, 32-bit).
    notice: Option<String>,
    gpu: Option<gpu::Gpu>,
    gpu_reading: Option<gpu::Reading>,
    /// GPU load in percent, averaged over the last scans.
    gpu_busy: Option<f64>,
    /// Frame times from the Vulkan layer while a game runs, with their stats.
    live: Option<(Vec<f64>, session::Stats)>,
    /// Intervals between the frames on screen over the same time, with their
    /// stats, when the driver reports them.
    shown: Option<(Vec<f64>, session::Stats)>,
    live_file: Option<PathBuf>,
    /// The search for the best limit of the running game.
    suggest: Option<Suggest>,
    /// The last seconds of the most recent game, shown after it closed.
    last_live: Option<(Vec<f64>, session::Stats)>,
    mangohud_installed: bool,
    install_error: Option<String>,
    /// Full path of this binary, for the hotkey commands shown in the settings.
    exe: String,
    live_stats_at: Instant,
    session: Option<session::Session>,
    last_scan: Option<Instant>,
    /// Started with --minimized: minimize the window once it exists.
    minimize: bool,
    display: Option<display::Display>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        apply_theme(ctx);
        let paths = Paths::new();
        config::migrate_from_working_title(&paths);
        let settings = config::load(&paths.config_file);
        let error = config::save(&settings, &paths).err().map(|e| format!("Could not write config: {e}"));
        session::prune(&paths.log_dir, KEEP_LOGS);
        let mut games = config::load_games(&paths.games_file);
        games.retain(|g, _| !game::is_helper(g));
        let install_error = install::layer().and_then(|()| install::kde_shortcuts()).err();
        let mut app = App {
            paths,
            saved: settings.clone(),
            settings,
            changed_at: None,
            error,
            copied_at: None,
            show_settings: false,
            game: None,
            games,
            #[cfg(windows)]
            agent: agent::start(),
            notice: None,
            gpu: gpu::Gpu::detect(),
            gpu_reading: None,
            gpu_busy: None,
            live: None,
            suggest: None,
            shown: None,
            live_file: None,
            last_live: None,
            mangohud_installed: config::mangohud_installed(),
            install_error,
            exe: std::env::current_exe().map_or_else(|_| "framewarden".to_owned(), |p| p.display().to_string()),
            live_stats_at: Instant::now(),
            session: None,
            last_scan: None,
            minimize: false,
            display: display::detect(),
        };
        app.scan();
        app
    }

    /// Takes the next window of the live graph while the limit search runs, and
    /// ends it with the result, or without one when the game closes.
    fn advance_suggestion(&mut self) {
        let Some(Suggest::Measuring { started, last_sample, was_enabled, windows, frames }) = &mut self.suggest else { return };
        let was_enabled = *was_enabled;
        let Some((live, _)) = &self.live else {
            self.settings.enabled = was_enabled;
            self.suggest = Some(Suggest::Failed("The game closed before the measurement was done."));
            self.save_if_due(true);
            return;
        };
        let due = match *last_sample {
            None => started.elapsed() >= SUGGEST_WARMUP + SUGGEST_WINDOW,
            Some(t) => t.elapsed() >= SUGGEST_WINDOW,
        };
        if due {
            frames.extend_from_slice(live);
            *last_sample = Some(Instant::now());
            *windows += 1;
        }
        if *windows < SUGGEST_WINDOWS {
            return;
        }
        self.settings.enabled = was_enabled;
        self.suggest = Some(match session::suggest_limit(frames, self.display.as_ref()) {
            Some(s) => Suggest::Done(s),
            None => Suggest::Failed("The measurement did not give a usable limit. Try again while the game is busy."),
        });
        self.save_if_due(true);
    }

    fn cancel_suggestion(&mut self) {
        let was_measuring = if let Some(Suggest::Measuring { was_enabled, .. }) = &self.suggest {
            self.settings.enabled = *was_enabled;
            true
        } else {
            false
        };
        self.suggest = None;
        if was_measuring {
            self.save_if_due(true);
        }
    }

    fn suggest_ui(&mut self, ui: &mut egui::Ui) {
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

    fn target(&self) -> Option<u32> {
        self.settings.enabled.then_some(self.settings.fps)
    }

    fn scan(&mut self) {
        self.last_scan = Some(Instant::now());
        self.gpu_reading = self.gpu.as_ref().and_then(|g| g.read());
        let busy = self.gpu_reading.as_ref().and_then(|r| r.busy);
        self.gpu_busy = busy.map(|b| self.gpu_busy.map_or(b, |avg| avg * 0.7 + b * 0.3));
        self.live_file = live::find();
        self.adopt_external_change();
        let game = game::running(self.settings.auto_steam);
        if game != self.game {
            if let Some(g) = &game {
                match self.games.get(g) {
                    Some(&fps) => self.settings.fps = fps,
                    None => self.remember_fps(g.clone()),
                }
            }
            self.game = game;
        }
        let Some((path, modified)) = session::newest_log(&self.paths.log_dir) else { return };
        let is_new = self.session.as_ref().is_none_or(|s| s.path != path || s.modified != modified);
        if is_new
            && let Some(s) = session::load(&path, modified, self.target())
        {
            self.session = Some(s);
        }
    }

    /// Picks up what the background thread found.
    #[cfg(windows)]
    fn sync_agent(&mut self) {
        self.notice = self.agent.notice.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(e) = self.agent.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.error = Some(e);
        }
    }

    /// Picks up settings changed outside the window, e.g. by a hotkey command,
    /// unless an own change is still waiting to be saved.
    fn adopt_external_change(&mut self) {
        if self.settings != self.saved || !self.paths.config_file.exists() {
            return;
        }
        let on_disk = config::load(&self.paths.config_file);
        if on_disk != self.saved {
            self.settings = on_disk.clone();
            self.saved = on_disk;
            self.remember_current_fps();
        }
    }

    fn remember_current_fps(&mut self) {
        if let Some(g) = self.game.clone()
            && self.games.get(&g) != Some(&self.settings.fps)
        {
            self.remember_fps(g);
        }
    }

    fn remember_fps(&mut self, game: String) {
        self.games.insert(game, self.settings.fps);
        if let Err(e) = config::save_games(&self.games, &self.paths.games_file) {
            self.error = Some(format!("Could not save per-game FPS: {e}"));
        }
    }

    /// Saves once the settings stayed the same for SAVE_DELAY, or right away
    /// with `now` (when the window closes).
    fn save_if_due(&mut self, now: bool) {
        if self.settings == self.saved {
            self.changed_at = None;
            return;
        }
        if self.changed_at.as_ref().is_none_or(|(_, pending)| *pending != self.settings) {
            self.changed_at = Some((Instant::now(), self.settings.clone()));
        }
        if !now && self.changed_at.as_ref().is_some_and(|(t, _)| t.elapsed() < SAVE_DELAY) {
            return;
        }
        self.changed_at = None;
        match config::save(&self.settings, &self.paths) {
            Ok(()) => {
                self.saved = self.settings.clone();
                self.error = None;
                let target = self.target();
                if let Some(s) = &mut self.session {
                    s.stats = session::compute(&s.frametimes, target);
                }
                self.remember_current_fps();
            }
            Err(e) => self.error = Some(format!("Could not write config: {e}")),
        }
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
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

    fn info_ui(&self, ui: &mut egui::Ui) {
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

    fn graph_ui(&self, ui: &mut egui::Ui) {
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

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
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
    fn refresh_live(&mut self) {
        let read = self.live_file.as_deref().and_then(live::read_with_shown);
        let previous = self.live.take();
        let previous_shown = self.shown.take();
        match (read, previous) {
            (Some((frames, shown)), previous) => {
                // The graph follows every repaint; the numbers only twice a second so they stay readable.
                let due = previous.is_none() || self.live_stats_at.elapsed() >= LIVE_STATS_INTERVAL;
                if due {
                    self.live_stats_at = Instant::now();
                }
                let stats = match previous {
                    Some((_, stats)) if !due => stats,
                    _ => session::compute(&frames, self.target()),
                };
                self.live = Some((frames, stats));
                if shown.len() >= MIN_SHOWN {
                    let stats = match previous_shown {
                        Some((_, stats)) if !due => stats,
                        _ => session::compute(&shown, self.target()),
                    };
                    self.shown = Some((shown, stats));
                }
            }
            (None, Some(previous)) => self.last_live = Some(previous),
            (None, None) => {}
        }
    }
}

// Frame lifecycle:
// - `logic()` runs before every `ui()` frame AND every 250 ms while minimized.
//   It handles all background state updates: 1 s process/GPU/session scan,
//   Windows `agent` notices/errors, reading the live frame ring buffer,
//   advancing "Find best limit" sampling, and debounced config writes (`SAVE_DELAY`).
// - `ui()` only draws the already-updated state and requests 60 FPS (`LIVE_REPAINT`)
//   while the live graph is actually visible.
// - `on_exit()` cancels any running measurement and flushes pending saves immediately.
impl eframe::App for App {
    /// Also runs while the window is minimized, so the per-game FPS, limit
    /// measurements and settings keep following the game.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.minimize) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if self.last_scan.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            self.scan();
        }
        #[cfg(windows)]
        self.sync_agent();
        self.refresh_live();
        self.advance_suggestion();
        self.save_if_due(false);
        // Keep polling for new logs and pending saves without burning CPU.
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                self.toolbar_ui(ui);
                ui.add_space(2.0);
                self.info_ui(ui);
                if !self.show_settings {
                    self.suggest_ui(ui);
                }
                if self.show_settings {
                    self.settings_ui(ui);
                } else {
                    self.graph_ui(ui);
                }
            });
        if self.live.is_some() && !self.show_settings {
            ctx.request_repaint_after(LIVE_REPAINT);
        }
    }

    /// A change made just before closing is saved too.
    fn on_exit(&mut self) {
        self.cancel_suggestion();
        self.save_if_due(true);
    }
}

const FPS_STEP: u32 = 5;

/// Command line actions for installers and desktop shortcuts. They change the
/// saved settings; the layer applies them within a quarter second, an open
/// window within a second. --install sets up the layer manifests and hotkeys
/// without opening the window.
fn run_command(cmd: &str) -> i32 {
    if cmd == "--install" {
        return match install::layer().and_then(|()| install::kde_shortcuts()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    let paths = Paths::new();
    let mut s = config::load(&paths.config_file);
    match cmd {
        "--toggle" => s.enabled = !s.enabled,
        "--fps-up" => s.fps = config::clamp_fps(s.fps + FPS_STEP),
        "--fps-down" => s.fps = config::clamp_fps(s.fps.saturating_sub(FPS_STEP)),
        _ => {
            eprintln!("Usage: framewarden [--install | --toggle | --fps-up | --fps-down | --minimized]");
            return 2;
        }
    }
    match config::save(&s, &paths) {
        Ok(()) => {
            println!("Limiter {}, {} FPS", if s.enabled { "on" } else { "off" }, s.fps);
            0
        }
        Err(e) => {
            eprintln!("Could not write config: {e}");
            1
        }
    }
}

/// Two windows would fight over the hotkeys and load the hook twice, so a
/// second start brings the running window to the front instead; a second
/// start at sign-in just ends.
#[cfg(windows)]
fn already_running(minimized: bool) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let name = wide("Local\\Framewarden");
    // The mutex stays open for the life of the process.
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if mutex.is_null() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        return false;
    }
    if !minimized {
        let (class, title) = (wide("Window Class"), wide("Framewarden"));
        let window = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
        if !window.is_null() {
            unsafe {
                ShowWindow(window, SW_RESTORE);
                SetForegroundWindow(window);
            }
        }
    }
    true
}

/// Linux: two windows would overwrite each other's settings, so a second
/// start ends. The lock is held by an open file until the process ends.
#[cfg(unix)]
fn already_running() -> bool {
    let Some(path) = dirs::runtime_dir().or_else(dirs::config_dir).map(|d| d.join("framewarden.lock")) else { return false };
    let Ok(file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path) else { return false };
    if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
        eprintln!("Framewarden is already running.");
        return true;
    }
    std::mem::forget(file);
    false
}

fn main() -> eframe::Result {
    let arg = std::env::args().nth(1);
    let minimized = arg.as_deref() == Some("--minimized");
    if let Some(cmd) = arg.filter(|_| !minimized) {
        std::process::exit(run_command(&cmd));
    }
    #[cfg(windows)]
    if already_running(minimized) {
        return Ok(());
    }
    #[cfg(unix)]
    if already_running() {
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/framewarden.png")).expect("embedded icon is a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Framewarden")
            .with_app_id("framewarden")
            .with_icon(icon)
            .with_inner_size([560.0, 440.0])
            .with_min_inner_size([420.0, 300.0]),
        ..Default::default()
    };
    eframe::run_native("Framewarden", options, Box::new(move |cc| {
        let mut app = App::new(&cc.egui_ctx);
        app.minimize = minimized;
        Ok(Box::new(app))
    }))
}
