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
mod ui;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use config::{Paths, Settings};
use eframe::egui::{self, Margin};

/// Wait this long after the last change before writing, so dragging the FPS
/// value does not make MangoHud reload on every step.
const SAVE_DELAY: Duration = Duration::from_millis(400);
const KEEP_LOGS: usize = 20;
/// Linux uses the Vulkan layer in Steam games, MangoHud and KDE hotkeys; on Windows the app loads its hook into the game in front.
pub(crate) const LINUX: bool = cfg!(unix);
/// Repaint interval while live data comes in (about 60 FPS for a smoothly scrolling graph).
const LIVE_REPAINT: Duration = Duration::from_millis(16);
const LIVE_STATS_INTERVAL: Duration = Duration::from_millis(500);
/// Frames on screen needed in the live window before they count; fewer
/// means the driver does not report them.
const MIN_SHOWN: usize = 60;
/// The limit search lets the game run free for a second, then samples this
/// many windows of the live graph, one after the other.
pub(crate) const SUGGEST_WARMUP: Duration = Duration::from_secs(1);
pub(crate) const SUGGEST_WINDOW: Duration = Duration::from_millis(live::WINDOW_MS as u64);
pub(crate) const SUGGEST_WINDOWS: u32 = 4;

pub(crate) enum Suggest {
    Measuring { started: Instant, last_sample: Option<Instant>, was_enabled: bool, windows: u32, frames: Vec<f64> },
    Done(session::Suggestion),
    Failed(&'static str),
}

pub(crate) struct App {
    pub(crate) paths: Paths,
    pub(crate) settings: Settings,
    saved: Settings,
    /// When the settings last changed while not saved yet, and to what.
    changed_at: Option<(Instant, Settings)>,
    pub(crate) error: Option<String>,
    pub(crate) copied_at: Option<Instant>,
    pub(crate) show_settings: bool,
    pub(crate) game: Option<String>,
    pub(crate) games: BTreeMap<String, u32>,
    /// Windows: the thread that hooks games and draws the overlay.
    #[cfg(windows)]
    agent: std::sync::Arc<agent::Shared>,
    /// Windows: why the game in front is not limited (anti-cheat, 32-bit).
    pub(crate) notice: Option<String>,
    gpu: Option<gpu::Gpu>,
    pub(crate) gpu_reading: Option<gpu::Reading>,
    /// GPU load in percent, averaged over the last scans.
    pub(crate) gpu_busy: Option<f64>,
    /// Frame times from the Vulkan layer while a game runs, with their stats.
    pub(crate) live: Option<(Vec<f64>, session::Stats)>,
    /// Intervals between the frames on screen over the same time, with their
    /// stats, when the driver reports them.
    pub(crate) shown: Option<(Vec<f64>, session::Stats)>,
    live_file: Option<PathBuf>,
    /// The search for the best limit of the running game.
    pub(crate) suggest: Option<Suggest>,
    /// The last seconds of the most recent game, shown after it closed.
    pub(crate) last_live: Option<(Vec<f64>, session::Stats)>,
    pub(crate) mangohud_installed: bool,
    pub(crate) install_error: Option<String>,
    /// Full path of this binary, for the hotkey commands shown in the settings.
    pub(crate) exe: String,
    live_stats_at: Instant,
    pub(crate) session: Option<session::Session>,
    last_scan: Option<Instant>,
    /// Started with --minimized: minimize the window once it exists.
    minimize: bool,
    pub(crate) display: Option<display::Display>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        ui::apply_theme(ctx);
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

    pub(crate) fn cancel_suggestion(&mut self) {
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

    pub(crate) fn target(&self) -> Option<u32> {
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
    pub(crate) fn save_if_due(&mut self, now: bool) {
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
            .frame(egui::Frame::new().fill(ui::theme::BG).inner_margin(Margin::same(12)))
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
