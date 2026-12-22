//! Reads MangoHud CSV logs and computes frame-pacing statistics.
//!
//! MangoHud writes a log when a measurement ends (log_duration elapsed, hotkey,
//! or game exit), so Framewarden shows the latest finished measurement.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct Session {
    pub path: PathBuf,
    pub modified: SystemTime,
    /// Frame times in milliseconds, in order.
    pub frametimes: Vec<f64>,
    pub stats: Stats,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Stats {
    pub frames: usize,
    pub avg_fps: f64,
    pub low1_fps: f64,
    pub low01_fps: f64,
    pub avg_ms: f64,
    /// Standard deviation of frame times (ms): the "jitter".
    pub jitter_ms: f64,
    /// Share of frames within ±1 ms of the target frame time (None without a target).
    pub on_target: Option<f64>,
}

/// Extracts the frametime column from a MangoHud log.
pub fn parse_frametimes(text: &str) -> Vec<f64> {
    let mut lines = text.lines();
    let mut col = None;
    for line in lines.by_ref() {
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.first() == Some(&"fps") {
            col = cols.iter().position(|c| *c == "frametime");
            break;
        }
    }
    let Some(col) = col else { return Vec::new() };
    lines
        .filter_map(|l| l.split(',').nth(col)?.trim().parse::<f64>().ok())
        .filter(|ft| *ft > 0.0 && ft.is_finite())
        .collect()
}

fn fps(ms: f64) -> f64 {
    if ms > 0.0 { 1000.0 / ms } else { 0.0 }
}

/// FPS of the average of the slowest `share` of frames (e.g. 0.01 = 1% low).
fn low(sorted_desc: &[f64], share: f64) -> f64 {
    let n = ((sorted_desc.len() as f64 * share).ceil() as usize).clamp(1, sorted_desc.len());
    fps(sorted_desc[..n].iter().sum::<f64>() / n as f64)
}

pub fn compute(frametimes: &[f64], target_fps: Option<u32>) -> Stats {
    if frametimes.is_empty() {
        return Stats::default();
    }
    let n = frametimes.len() as f64;
    let avg = frametimes.iter().sum::<f64>() / n;
    let var = frametimes.iter().map(|f| (f - avg).powi(2)).sum::<f64>() / n;
    let mut sorted = frametimes.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let on_target = target_fps.filter(|t| *t > 0).map(|t| {
        let target = 1000.0 / t as f64;
        frametimes.iter().filter(|f| (*f - target).abs() <= 1.0).count() as f64 / n
    });
    Stats {
        frames: frametimes.len(),
        avg_fps: fps(avg),
        low1_fps: low(&sorted, 0.01),
        low01_fps: low(&sorted, 0.001),
        avg_ms: avg,
        jitter_ms: var.sqrt(),
        on_target,
    }
}

/// A limit worth trying, from frame times measured without a limit.
pub struct Suggestion {
    pub fps: u32,
    /// FPS the game holds in 99 % of the frames.
    pub holds: f64,
    /// The limit is a divisor of the refresh rate, because Adaptive Sync is off.
    pub divisor: bool,
}

/// Frames needed before a measurement says anything.
const MIN_SUGGEST_FRAMES: usize = 300;

/// The highest limit the game holds in 99 % of the frames, kept below what the
/// display can show: with Adaptive Sync a bit under the refresh rate, without
/// it a divisor of the refresh rate so every frame stays on screen equally long.
pub fn suggest_limit(frametimes: &[f64], display: Option<&crate::display::Display>) -> Option<Suggestion> {
    if frametimes.len() < MIN_SUGGEST_FRAMES {
        return None;
    }
    let mut sorted = frametimes.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    // 99th-percentile slowest frame time: ignores the worst 1% hitches so a few
    // shader/loading spikes don't drag the suggested limit artificially low.
    let holds = fps(sorted[sorted.len() * 99 / 100]);
    let fixed_refresh = display.filter(|d| d.vrr == Some(false));
    if let Some(d) = fixed_refresh {
        let hz = d.hz();
        // Only exact integer divisors of the refresh rate avoid uneven 1/2-refresh judder.
        let fps = (1..=8).filter(|k| hz % k == 0).map(|k| hz / k).find(|&f| f as f64 <= holds && f >= 20)?;
        return Some(Suggestion { fps, holds, divisor: true });
    }
    let max_fps = *crate::config::FPS_RANGE.end();
    let cap = display.map_or(max_fps, |d| d.vrr_cap().min(max_fps));
    // Round down to a clean 5-FPS step so the suggested value is easy to read and adjust.
    let fps = (holds.floor() as u32).min(cap) / 5 * 5;
    (fps >= 20).then_some(Suggestion { fps, holds, divisor: false })
}

/// Share of the frames on screen that came a whole number of refreshes apart
/// although the limit asks for a frame time in between: the compositor then
/// shows each frame on the next refresh, so VRR is not active. Zero when the
/// limit itself is a whole number of refreshes.
pub fn on_refresh_grid(shown: &[f64], refresh_hz: f64, target_fps: u32) -> f64 {
    if shown.is_empty() || refresh_hz <= 0.0 || target_fps == 0 {
        return 0.0;
    }
    let refresh = 1000.0 / refresh_hz;
    let target = 1000.0 / target_fps as f64;
    // Skip when the target frame time itself sits within 1 ms of a refresh multiple:
    // frames would land on the refresh grid even with VRR active.
    if (target - (target / refresh).round() * refresh).abs() < 1.0 {
        return 0.0;
    }
    // Count frames that snapped tightly (< 0.35 ms) onto an integer refresh multiple
    // while missing the requested target interval by more than 1 ms.
    let snapped = shown.iter().filter(|&&ms| {
        let refreshes = (ms / refresh).round();
        refreshes >= 1.0 && (ms - refreshes * refresh).abs() < 0.35 && (ms - target).abs() > 1.0
    });
    snapped.count() as f64 / shown.len() as f64
}

/// Newest frame log in `dir` (summary files are skipped).
pub fn newest_log(dir: &Path) -> Option<(PathBuf, SystemTime)> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.ends_with(".csv") && !name.ends_with("_summary.csv")
        })
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .max_by_key(|(_, t)| *t)
}

pub fn load(path: &Path, modified: SystemTime, target_fps: Option<u32>) -> Option<Session> {
    let frametimes = parse_frametimes(&fs::read_to_string(path).ok()?);
    if frametimes.is_empty() {
        return None;
    }
    let stats = compute(&frametimes, target_fps);
    Some(Session { path: path.to_path_buf(), modified, frametimes, stats })
}

/// Keeps the newest `keep` logs (and their summaries) and removes older ones from our own log folder.
pub fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut logs: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".csv"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    logs.sort_by_key(|a| std::cmp::Reverse(a.1));
    // Each measurement produces two files (log + summary).
    for (path, _) in logs.into_iter().skip(keep * 2) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "os,cpu,gpu,ram,kernel,driver,cpuscheduler\n\
CachyOS,Ryzen,RX,32,7.3,,powersave\n\
fps,frametime,cpu_load,gpu_load,elapsed\n\
60,16.6,10,50,1000\n\
60,16.7,10,50,2000\n\
30,33.3,10,50,3000\n\
60,16.7,10,50,4000\n";

    #[test]
    fn parses_frametime_column() {
        assert_eq!(parse_frametimes(SAMPLE), vec![16.6, 16.7, 33.3, 16.7]);
    }

    #[test]
    fn stats() {
        let s = compute(&parse_frametimes(SAMPLE), Some(60));
        assert_eq!(s.frames, 4);
        assert!((s.low1_fps - 1000.0 / 33.3).abs() < 1e-9);
        assert!((s.on_target.unwrap() - 0.75).abs() < 1e-9);
        assert!(s.jitter_ms > 7.0);
    }

    #[test]
    fn frames_on_the_refresh_grid() {
        let without_vrr = [5.556, 11.111, 5.556, 11.111];
        let with_vrr = [8.33, 8.34, 8.32, 8.33];
        assert_eq!(on_refresh_grid(&without_vrr, 180.0, 120), 1.0);
        assert_eq!(on_refresh_grid(&with_vrr, 180.0, 120), 0.0);
        assert_eq!(on_refresh_grid(&[11.111, 11.111], 180.0, 90), 0.0);
        assert_eq!(on_refresh_grid(&[], 180.0, 120), 0.0);
    }

    #[test]
    fn suggests_what_the_game_holds() {
        use crate::display::Display;
        let display = |vrr| Display { name: "DP-2".to_owned(), refresh: 180.0, vrr };
        let steady = vec![6.0; 600];
        let vrr = suggest_limit(&steady, Some(&display(Some(true)))).unwrap();
        assert_eq!((vrr.fps, vrr.divisor), (165, false));
        let fixed = suggest_limit(&steady, Some(&display(Some(false)))).unwrap();
        assert_eq!((fixed.fps, fixed.divisor), (90, true));
        // 165 Hz is divisible by 3 (55) but not by 2 (82.5).
        let display_165 = Display { name: "DP-1".to_owned(), refresh: 165.0, vrr: Some(false) };
        let fixed_165 = suggest_limit(&vec![10.0; 600], Some(&display_165)).unwrap();
        assert_eq!((fixed_165.fps, fixed_165.divisor), (55, true));
        let fast = vec![2.0; 600];
        assert_eq!(suggest_limit(&fast, Some(&display(Some(true)))).unwrap().fps, 170);
        assert_eq!(suggest_limit(&fast, None).unwrap().fps, 500);
        assert_eq!(suggest_limit(&vec![1.0; 600], None).unwrap().fps, 500);
        let mut hitches = vec![8.0; 600];
        hitches.extend([40.0; 4]);
        assert_eq!(suggest_limit(&hitches, Some(&display(None))).unwrap().fps, 125);
        assert!(suggest_limit(&steady[..100], None).is_none());
        assert!(suggest_limit(&vec![100.0; 600], None).is_none());
    }

    #[test]
    fn garbage_is_empty() {
        assert!(parse_frametimes("hello\nworld").is_empty());
    }
}
