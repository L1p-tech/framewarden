//! Frame pacing shared by Framewarden's Vulkan layer and its Windows hook DLL:
//! the limiter, the control file it follows and the frame log the app reads.
//!
//! Control file, written by the app and re-read a few times per second so
//! changes apply in the running game. Linux: /dev/shm/framewarden.control,
//! Windows: %TEMP%\framewarden.control. When it is missing (after a reboot
//! empties /dev/shm), the app's persistent copy framewarden/limit.conf in the
//! config directory is used instead:
//!   enabled=1
//!   fps=90
//!   method=late    (late: wait after present, lowest latency;
//!                   early: wait before present, most even frame times)
//!   steam=1        (Linux: limit every Steam game, not only those started
//!                   with FRAMEWARDEN=1; off when missing)
//!
//! Frame log framewarden-<pid> next to the control file, little endian:
//!   0..4   magic "FWL3"
//!   4..8   u32 number of ring slots
//!   8..16  u64 frames written so far
//!   16..24 u64 time of the last frame, milliseconds since the Unix epoch
//!   24..32 u64 frames on screen written so far
//!   32..   ring of u32 present intervals in nanoseconds, slot = frame % slots,
//!          then a ring of the same size of u32 intervals between frames on
//!          screen, as far as the driver reports them (Linux Vulkan layer)

use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CONTROL_POLL: Duration = Duration::from_millis(250);
/// The last part of every wait is spun instead of slept, because the kernel
/// can wake a sleeping thread late: by tens of microseconds on Linux, by up to
/// about a millisecond on Windows even with the high-resolution timer that
/// Rust's thread::sleep uses there.
const SPIN: Duration = Duration::from_micros(if cfg!(windows) { 1200 } else { 600 });
/// The game's last frame counts as current while it is this recent.
const FRESH_MS: u64 = 1500;
/// A driver-side limiter (AMD Anti-Lag) counts as in charge while the game
/// called it this recently.
const DRIVER_HOLD: Duration = Duration::from_secs(1);

pub const MAGIC: &[u8; 4] = b"FWL3";
pub const SLOTS: u32 = 2048;
pub const HEADER_LEN: u64 = 32;

static PAUSED: AtomicBool = AtomicBool::new(false);
static LIMITER: Mutex<Limiter> = Mutex::new(Limiter::new());
static RECORDER: LazyLock<Mutex<Option<Recorder>>> = LazyLock::new(|| Mutex::new(Recorder::open()));

/// A panic must never cross into the game, so poisoned locks are used as they are.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the control file and the frame logs live.
fn shared_dir() -> PathBuf {
    if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/dev/shm") }
}

fn control_backup() -> Option<PathBuf> {
    let config = if cfg!(windows) {
        std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|home| PathBuf::from(home).join(".config")))
    }?;
    Some(config.join("framewarden").join("limit.conf"))
}

fn read_control() -> String {
    fs::read_to_string(shared_dir().join("framewarden.control"))
        .or_else(|e| control_backup().map_or(Err(e), fs::read_to_string))
        .unwrap_or_default()
}

fn unix_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(unix)]
fn write_at(file: &File, data: &[u8], offset: u64) {
    use std::os::unix::fs::FileExt;
    let _ = file.write_at(data, offset);
}

#[cfg(windows)]
fn write_at(file: &File, data: &[u8], offset: u64) {
    use std::os::windows::fs::FileExt;
    let _ = file.seek_write(data, offset);
}

fn log_path() -> PathBuf {
    shared_dir().join(format!("framewarden-{}", std::process::id()))
}

struct Recorder {
    file: File,
    last: Option<Instant>,
    frames: u64,
    shown: u64,
}

impl Recorder {
    fn open() -> Option<Recorder> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // Windows: keep the log in the file cache instead of writing it to disk.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::attributes(&mut options, 0x100 /* FILE_ATTRIBUTE_TEMPORARY */);
        let file = options.open(log_path()).ok()?;
        file.set_len(HEADER_LEN + SLOTS as u64 * 8).ok()?;
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(MAGIC);
        header[4..8].copy_from_slice(&SLOTS.to_le_bytes());
        write_at(&file, &header, 0);
        Some(Recorder { file, last: None, frames: 0, shown: 0 })
    }

    fn shown(&mut self, nanos: u32) {
        let slot = self.shown % SLOTS as u64;
        write_at(&self.file, &nanos.to_le_bytes(), HEADER_LEN + (SLOTS as u64 + slot) * 4);
        self.shown += 1;
        write_at(&self.file, &self.shown.to_le_bytes(), 24);
    }

    fn frame(&mut self) {
        let now = Instant::now();
        let Some(last) = self.last.replace(now) else { return };
        let nanos = u32::try_from(now.saturating_duration_since(last).as_nanos()).unwrap_or(u32::MAX);
        let slot = self.frames % SLOTS as u64;
        write_at(&self.file, &nanos.to_le_bytes(), HEADER_LEN + slot * 4);
        self.frames += 1;
        let mut counters = [0u8; 16];
        counters[..8].copy_from_slice(&self.frames.to_le_bytes());
        counters[8..].copy_from_slice(&unix_millis().to_le_bytes());
        write_at(&self.file, &counters, 8);
    }
}

pub struct Limiter {
    fps: Option<u32>,
    interval: Option<Duration>,
    early: bool,
    checked: Option<Instant>,
    deadline: Option<Instant>,
    driver_at: Option<Instant>,
}

impl Limiter {
    const fn new() -> Limiter {
        Limiter { fps: None, interval: None, early: false, checked: None, deadline: None, driver_at: None }
    }

    fn refresh(&mut self) {
        if self.checked.is_some_and(|t| t.elapsed() < CONTROL_POLL) {
            return;
        }
        self.checked = Some(Instant::now());
        self.apply(&read_control());
    }

    fn apply(&mut self, control: &str) {
        let (mut enabled, mut fps, mut early) = (false, 0.0_f64, false);
        for line in control.lines() {
            match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("enabled", v)) => enabled = v == "1",
                Some(("fps", v)) => fps = v.parse().unwrap_or(0.0),
                Some(("method", v)) => early = v == "early",
                _ => {}
            }
        }
        self.fps = (enabled && fps.is_finite() && fps >= 1.0 && fps <= u32::MAX as f64).then(|| fps.round() as u32);
        self.interval = self.fps.map(|_| Duration::from_secs_f64(1.0 / fps));
        self.early = early;
    }

    /// Next deadline: one interval after the previous one. A frame that came
    /// in late starts a new schedule instead of rushing the next frames.
    fn next_deadline(&mut self, now: Instant) -> Option<Instant> {
        let Some(interval) = self.interval else {
            self.deadline = None;
            return None;
        };
        let deadline = match self.deadline {
            Some(prev) if prev + interval >= now => prev + interval,
            _ => now,
        };
        self.deadline = Some(deadline);
        Some(deadline)
    }

    fn driver_limits(&self) -> bool {
        self.driver_at.is_some_and(|t| t.elapsed() < DRIVER_HOLD)
    }
}

/// Sleeps, then spins, until the deadline. Runs without any lock held, so
/// other threads of the game (Anti-Lag calls, a second swap chain) never wait
/// for it.
fn wait_until(deadline: Option<Instant>) {
    let Some(deadline) = deadline else { return };
    if let Some(sleep) = deadline.saturating_duration_since(Instant::now()).checked_sub(SPIN) {
        thread::sleep(sleep);
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}

/// Runs one present of the game: waits before or after it as configured, and
/// logs the frame for the app's live graph.
///
/// Lock discipline: `LIMITER` is only held briefly to refresh config and compute
/// the next deadline; sleeping/spinning in `wait_until` and invoking the game's
/// `present()` callback both run unlocked so other threads (e.g. Anti-Lag or a
/// second swapchain) never stall on us.
pub fn present<R>(present: impl FnOnce() -> R) -> R {
    let (early, own_limit, early_deadline) = {
        let mut limiter = lock(&LIMITER);
        limiter.refresh();
        let own_limit = !limiter.driver_limits();
        let early = limiter.early;
        // Early mode waits before presenting so frames enter the compositor at steady intervals.
        let deadline = if early && own_limit { limiter.next_deadline(Instant::now()) } else { None };
        (early, own_limit, deadline)
    };
    wait_until(early_deadline);
    if let Some(recorder) = lock(&RECORDER).as_mut() {
        if PAUSED.swap(false, Ordering::Relaxed) {
            recorder.last = None;
        }
        recorder.frame();
    }
    let result = present();
    // Late mode waits after presenting so the current frame reaches the display as early as possible.
    if !early && own_limit {
        let deadline = lock(&LIMITER).next_deadline(Instant::now());
        wait_until(deadline);
    }
    result
}

/// Logs the interval between two consecutive frames on screen, as reported
/// by the driver some frames after their present.
pub fn shown(interval_ns: u32) {
    if let Some(recorder) = lock(&RECORDER).as_mut() {
        recorder.shown(interval_ns);
    }
}

/// Called for presents that are let through without limiting (Windows: while
/// the game is in the background), so the pause does not show up as one huge
/// frame in the graph once the game is limited again.
pub fn pause() {
    // Only a flag: the log itself is not created for programs that never get limited.
    PAUSED.store(true, Ordering::Relaxed);
}

/// Whether the control file lets the layer take part in every Steam game, not
/// only in games started with FRAMEWARDEN=1. Off unless it says `steam=1`.
pub fn automatic() -> bool {
    read_control().lines().any(|l| l.split_once('=').is_some_and(|(k, v)| k.trim() == "steam" && v.trim() == "1"))
}

/// Whether another copy of this crate in the same process, the Vulkan layer,
/// logs this process's frames right now. Meant for the hook DLL before it
/// logs anything itself.
pub fn logged_by_other() -> bool {
    use std::io::Read;
    let mut header = [0u8; HEADER_LEN as usize];
    if File::open(log_path()).and_then(|mut f| f.read_exact(&mut header)).is_err() || &header[..4] != MAGIC {
        return false;
    }
    let last = u64::from_le_bytes(header[16..24].try_into().unwrap_or_default());
    unix_millis().saturating_sub(last) <= FRESH_MS
}

/// Called when the game hands its frame rate to a driver-side limiter (AMD
/// Anti-Lag). Returns the limit the driver should hold, given the game's own
/// (0 = none), and pauses the own waiting while the driver limits.
pub fn hand_to_driver(game_fps: u32) -> Option<u32> {
    let mut limiter = lock(&LIMITER);
    limiter.refresh();
    let fps = limiter.fps?;
    limiter.driver_at = Some(Instant::now());
    limiter.deadline = None;
    Some(if game_fps == 0 { fps } else { fps.min(game_fps) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_control_file() {
        let mut l = Limiter::new();
        l.apply("enabled=1\nfps=90\nmethod=early\n");
        assert_eq!(l.fps, Some(90));
        assert!(l.early);
        assert_eq!(l.interval, Some(Duration::from_secs_f64(1.0 / 90.0)));
        l.apply("enabled=0\nfps=90\nmethod=late\n");
        assert_eq!((l.fps, l.interval, l.early), (None, None, false));
        l.apply("enabled=1\nfps=inf\n");
        assert_eq!((l.fps, l.interval), (None, None));
        l.apply("enabled=1\nfps=NaN\n");
        assert_eq!((l.fps, l.interval), (None, None));
        l.apply("garbage");
        assert_eq!(l.fps, None);
    }

    #[test]
    fn deadlines_follow_the_interval_and_restart_after_a_late_frame() {
        let mut l = Limiter::new();
        l.apply("enabled=1\nfps=100\n");
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(l.next_deadline(t0), Some(t0));
        assert_eq!(l.next_deadline(t0 + ms(3)), Some(t0 + ms(10)));
        assert_eq!(l.next_deadline(t0 + ms(12)), Some(t0 + ms(20)));
        assert_eq!(l.next_deadline(t0 + ms(35)), Some(t0 + ms(35)));
        l.apply("enabled=0\n");
        assert_eq!(l.next_deadline(t0 + ms(40)), None);
        assert_eq!(l.deadline, None);
    }

    #[test]
    fn driver_gets_the_lower_limit() {
        let mut l = Limiter::new();
        l.apply("enabled=1\nfps=90\n");
        l.checked = Some(Instant::now());
        let prev = std::mem::replace(&mut *lock(&LIMITER), l);
        let result = (hand_to_driver(0), hand_to_driver(60), lock(&LIMITER).driver_limits());
        *lock(&LIMITER) = prev;
        assert_eq!(result, (Some(90), Some(60), true));
    }
}
