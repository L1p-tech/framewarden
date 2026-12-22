//! Settings and the files Framewarden writes: the control file the Vulkan
//! layer limits by, and the MangoHud config for the optional overlay. The
//! app's own settings are stored as comments in the MangoHud config.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LimitMethod {
    /// Wait after present: lowest input latency.
    Late,
    /// Wait before present: smoothest frame pacing.
    Early,
}

impl LimitMethod {
    fn as_str(self) -> &'static str {
        match self {
            LimitMethod::Late => "late",
            LimitMethod::Early => "early",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay {
    Off,
    Compact,
    Graph,
}

impl Overlay {
    fn as_str(self) -> &'static str {
        match self {
            Overlay::Off => "off",
            Overlay::Compact => "compact",
            Overlay::Graph => "graph",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub enabled: bool,
    pub fps: u32,
    pub method: LimitMethod,
    pub overlay: Overlay,
    /// Let DXVK and VKD3D-Proton queue only one frame, so the limiter holds
    /// back the game itself instead of only the presentation.
    pub short_queue: bool,
    /// Linux: limit every Steam game, not only games started with FRAMEWARDEN=1.
    pub auto_steam: bool,
    /// Seconds after game start until a measurement starts (0 = only by hotkey).
    pub autostart_secs: u32,
    /// Length of one measurement in seconds.
    pub measure_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            fps: 60,
            method: LimitMethod::Late,
            overlay: Overlay::Off,
            short_queue: false,
            auto_steam: false,
            autostart_secs: 10,
            measure_secs: 30,
        }
    }
}

pub const FPS_RANGE: RangeInclusive<u32> = 10..=500;

pub const LOG_HOTKEY: &str = "Shift_L+F2";
pub const OVERLAY_HOTKEY: &str = "Shift_R+F12";

pub struct Paths {
    pub config_file: PathBuf,
    /// FPS remembered per game, kept apart so updating it never makes MangoHud reload.
    pub games_file: PathBuf,
    /// Read live by the Vulkan layer, which does the limiting (see layer/src/lib.rs).
    pub control_file: PathBuf,
    /// Persistent copy of the control file for the layer, used after a reboot
    /// empties /dev/shm and before the app has run again.
    pub control_backup: PathBuf,
    pub log_dir: PathBuf,
}

impl Paths {
    pub fn new() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("framewarden");
        let data_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("framewarden");
        Paths {
            config_file: config_dir.join("MangoHud.conf"),
            games_file: config_dir.join("games.conf"),
            control_file: crate::live::dir().join("framewarden.control"),
            control_backup: config_dir.join("limit.conf"),
            log_dir: data_dir.join("logs"),
        }
    }

    /// The text the user pastes into a game's Steam launch options. MangoHud
    /// is only started when its overlay is wanted.
    pub fn launch_option(&self, s: &Settings) -> String {
        let mut opt = String::from("FRAMEWARDEN=1 ");
        if s.short_queue {
            opt += "DXVK_CONFIG=\"dxgi.maxFrameLatency = 1; d3d9.maxFrameLatency = 1\" VKD3D_SWAPCHAIN_LATENCY_FRAMES=1 ";
        }
        if s.overlay != Overlay::Off {
            opt += &format!("MANGOHUD_CONFIGFILE=\"{}\" mangohud ", self.config_file.display());
        }
        opt + "%command%"
    }
}

/// Whether a `mangohud` executable is on PATH.
pub fn mangohud_installed() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("mangohud").is_file()))
}

pub fn render(s: &Settings, log_dir: &Path) -> String {
    let mut out = String::from("# Written by Framewarden. Changes here are overwritten.\n");
    out += &format!("# framewarden_enabled={}\n", s.enabled as u8);
    out += &format!("# framewarden_fps={}\n", s.fps);
    out += &format!("# framewarden_overlay={}\n", s.overlay.as_str());
    out += &format!("# framewarden_short_queue={}\n", s.short_queue as u8);
    out += &format!("# framewarden_steam={}\n", s.auto_steam as u8);

    // Framewarden's Vulkan layer limits; a second limiter in MangoHud would fight it.
    // The method is kept here only so load() can read it back.
    out += "fps_limit=0\n";
    out += &format!("fps_limit_method={}\n", s.method.as_str());

    match s.overlay {
        Overlay::Off => out += "no_display\n",
        Overlay::Compact => out += "horizontal\nhud_compact\nfps\nframetime\nframe_timing=0\ncpu_stats=0\ngpu_stats=0\n",
        Overlay::Graph => out += "fps\nframetime\nframe_timing\ncpu_stats=0\ngpu_stats=0\n",
    }
    out += "position=top-left\nbackground_alpha=0.4\n";
    out += &format!("toggle_hud={OVERLAY_HOTKEY}\n");

    out += &format!("output_folder={}\n", log_dir.display());
    out += "log_interval=0\n";
    out += &format!("log_duration={}\n", s.measure_secs);
    if s.autostart_secs > 0 {
        out += &format!("autostart_log={}\n", s.autostart_secs);
    }
    out += &format!("toggle_logging={LOG_HOTKEY}\n");
    out
}

/// What the Vulkan layer limits to.
pub fn render_control(s: &Settings) -> String {
    format!("enabled={}\nfps={}\nmethod={}\nsteam={}\n", s.enabled as u8, s.fps, s.method.as_str(), s.auto_steam as u8)
}

/// Writes via temp file + rename, so neither MangoHud nor the layer ever reads
/// half a file. Skips unchanged files: every MangoHud config write makes
/// MangoHud reload, which also ends a running measurement.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    if fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // A temp file of its own for every write, so two writers never share one.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}-{}.tmp", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    fs::write(&tmp, text)?;
    // Windows refuses to replace a file another program (a virus scanner, a
    // game reading it) holds open without delete sharing; that passes quickly.
    let mut result = fs::rename(&tmp, path);
    for _ in 0..10 {
        if !cfg!(windows) || !matches!(&result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        result = fs::rename(&tmp, path);
    }
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn save(s: &Settings, paths: &Paths) -> io::Result<()> {
    // The window and the hotkey thread (Windows) both save.
    static SAVING: Mutex<()> = Mutex::new(());
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let control = render_control(s);
    write_atomic(&paths.control_file, &control)?;
    write_atomic(&paths.control_backup, &control)?;
    fs::create_dir_all(&paths.log_dir)?;
    write_atomic(&paths.config_file, &render(s, &paths.log_dir))
}

/// Reads settings back from our own config file; unknown or missing keys keep defaults.
pub fn load(path: &Path) -> Settings {
    let mut s = Settings::default();
    let Ok(text) = fs::read_to_string(path) else {
        return s;
    };
    let mut saw_framewarden = false;
    let mut saw_autostart = false;
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("# ").unwrap_or(line);
        let (key, val) = line.split_once('=').unwrap_or((line, ""));
        match key.trim() {
            "framewarden_enabled" => {
                saw_framewarden = true;
                s.enabled = val.trim() == "1";
            }
            "framewarden_fps" => {
                saw_framewarden = true;
                s.fps = val.trim().parse().map_or(s.fps, clamp_fps);
            }
            "framewarden_overlay" => {
                saw_framewarden = true;
                s.overlay = match val.trim() {
                    "compact" => Overlay::Compact,
                    "graph" => Overlay::Graph,
                    _ => Overlay::Off,
                }
            }
            "framewarden_short_queue" => {
                saw_framewarden = true;
                s.short_queue = val.trim() == "1";
            }
            "framewarden_steam" => {
                saw_framewarden = true;
                s.auto_steam = val.trim() == "1";
            }
            "fps_limit_method" => {
                s.method = if val.trim() == "early" { LimitMethod::Early } else { LimitMethod::Late }
            }
            "log_duration" => s.measure_secs = val.trim().parse().unwrap_or(s.measure_secs),
            "autostart_log" => {
                saw_autostart = true;
                s.autostart_secs = val.trim().parse().unwrap_or(s.autostart_secs);
            }
            _ => {}
        }
    }
    if saw_framewarden && !saw_autostart {
        s.autostart_secs = 0;
    }
    s
}

pub fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(*FPS_RANGE.start(), *FPS_RANGE.end())
}

/// One-time takeover of the files from the working title SteadyFrame
/// (~/.config/steadyframe). The old files stay, nothing is deleted.
pub fn migrate_from_working_title(paths: &Paths) {
    let Some(old_dir) = dirs::config_dir().map(|d| d.join("steadyframe")) else { return };
    for (old, new) in [(old_dir.join("MangoHud.conf"), &paths.config_file), (old_dir.join("games.conf"), &paths.games_file)] {
        if new.exists() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&old) else { continue };
        if let Some(dir) = new.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(new, text.replace("steadyframe_", "framewarden_"));
    }
}

/// Reads the per-game FPS file: one `game=fps` per line.
pub fn load_games(path: &Path) -> BTreeMap<String, u32> {
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (game, fps) = l.rsplit_once('=')?;
            let game = game.trim();
            (!game.is_empty()).then(|| Some((game.to_owned(), clamp_fps(fps.trim().parse().ok()?)))).flatten()
        })
        .collect()
}

pub fn save_games(games: &BTreeMap<String, u32>, path: &Path) -> io::Result<()> {
    static SAVING: Mutex<()> = Mutex::new(());
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let text: String = games.iter().map(|(game, fps)| format!("{game}={fps}\n")).collect();
    write_atomic(path, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("framewarden-test-{}", std::process::id()));
        let paths = Paths {
            config_file: dir.join("MangoHud.conf"),
            games_file: dir.join("games.conf"),
            control_file: dir.join("framewarden.control"),
            control_backup: dir.join("limit.conf"),
            log_dir: dir.join("logs"),
        };
        let s = Settings {
            enabled: false,
            fps: 141,
            method: LimitMethod::Late,
            overlay: Overlay::Graph,
            short_queue: true,
            auto_steam: false,
            autostart_secs: 0,
            measure_secs: 45,
        };
        save(&s, &paths).unwrap();
        let text = fs::read_to_string(&paths.config_file).unwrap();
        assert!(text.contains("fps_limit=0\n"));
        assert_eq!(load(&paths.config_file), s);

        let enabled = Settings { enabled: true, ..s };
        save(&enabled, &paths).unwrap();
        let text = fs::read_to_string(&paths.config_file).unwrap();
        assert!(text.contains("fps_limit=0\n"));
        assert_eq!(load(&paths.config_file), enabled);
        assert_eq!(fs::read_to_string(&paths.control_file).unwrap(), "enabled=1\nfps=141\nmethod=late\nsteam=0\n");
        assert_eq!(fs::read_to_string(&paths.control_backup).unwrap(), "enabled=1\nfps=141\nmethod=late\nsteam=0\n");

        let games = BTreeMap::from([("witcher3.exe".to_owned(), 90), ("Cyberpunk2077.exe".to_owned(), 60)]);
        save_games(&games, &paths.games_file).unwrap();
        assert_eq!(load_games(&paths.games_file), games);

        // Empty config keeps defaults (including autostart_secs), and empty game names are ignored.
        fs::write(&paths.config_file, "").unwrap();
        assert_eq!(load(&paths.config_file), Settings::default());
        fs::write(&paths.games_file, "=60\nwitcher3.exe=90\n").unwrap();
        assert_eq!(load_games(&paths.games_file), BTreeMap::from([("witcher3.exe".to_owned(), 90)]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn launch_option() {
        let paths = Paths::new();
        let s = Settings::default();
        assert_eq!(paths.launch_option(&s), "FRAMEWARDEN=1 %command%");
        let short = Settings { short_queue: true, ..s };
        assert_eq!(
            paths.launch_option(&short),
            "FRAMEWARDEN=1 DXVK_CONFIG=\"dxgi.maxFrameLatency = 1; d3d9.maxFrameLatency = 1\" VKD3D_SWAPCHAIN_LATENCY_FRAMES=1 %command%"
        );
    }
}
