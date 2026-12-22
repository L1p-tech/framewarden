//! Reads the live frame intervals that Framewarden's Vulkan layer and its
//! Windows hook DLL log. The file format is documented in pacing/src/lib.rs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PREFIX: &str = "framewarden-";
/// Format of the logs: FWL2 has present intervals only, FWL3 also frames on screen.
const HEADER_LEN: usize = 24;
const HEADER_LEN_3: usize = 32;
/// A game that presented within this time counts as running.
const FRESH: Duration = Duration::from_millis(1500);
/// Files of games that stopped this long ago and have exited are removed.
const STALE: Duration = Duration::from_secs(600);
/// Length of the live graph.
pub const WINDOW_MS: f64 = 5000.0;

/// Where the layer and the hook DLL put their logs, next to the control file.
pub fn dir() -> PathBuf {
    if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/dev/shm") }
}

/// When the game behind a log presented its last frame. Logs in an unknown
/// format fall back to the file's modification time.
pub fn last_frame(path: &Path) -> Option<SystemTime> {
    let mut header = [0u8; HEADER_LEN];
    let read = fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header));
    if read.is_ok() && matches!(&header[..4], b"FWL2" | b"FWL3") {
        let millis = u64::from_le_bytes(header[16..24].try_into().ok()?);
        return Some(UNIX_EPOCH + Duration::from_millis(millis));
    }
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn age(t: SystemTime) -> Duration {
    SystemTime::now().duration_since(t).unwrap_or_default()
}

/// The process id a log belongs to.
pub fn pid(path: &Path) -> Option<u32> {
    path.file_name()?.to_str()?.strip_prefix(PREFIX)?.parse().ok()
}

/// Whether a process still runs. A game that is minimized or hidden may not
/// present for a long time, and its layer keeps writing to the same file.
#[cfg(not(windows))]
fn alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0;
        let ok = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        ok == 0 || code == STILL_ACTIVE as u32
    }
}

/// Logs of processes presenting right now, with the time of their last frame.
/// Also removes logs of games that stopped long ago and have exited.
pub fn presenting() -> Vec<(SystemTime, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir()) else { return Vec::new() };
    let mut logs = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        let Some(p) = pid(&path) else {
            continue;
        };
        let Some(last) = last_frame(&path) else { continue };
        let elapsed = age(last);
        if elapsed > STALE && !alive(p) {
            let _ = fs::remove_file(&path);
        } else if elapsed <= FRESH {
            logs.push((last, path));
        }
    }
    logs
}

/// The log of the process that presented most recently.
pub fn find() -> Option<PathBuf> {
    presenting().into_iter().max_by_key(|(t, _)| *t).map(|(_, path)| path)
}

/// Frame times in ms covering the last few seconds, oldest first, while the
/// game still presents. Cheap enough to call on every repaint.
#[cfg(windows)]
pub fn read(path: &Path) -> Option<Vec<f64>> {
    read_with_shown(path).map(|(frames, _)| frames)
}

/// Like `read`, plus the intervals between frames on screen over the same
/// time, as far as the driver reports them (empty otherwise).
pub fn read_with_shown(path: &Path) -> Option<(Vec<f64>, Vec<f64>)> {
    let data = fs::read(path).ok()?;
    let (last, frames, shown) = parse(&data)?;
    if age(last) > FRESH {
        return None;
    }
    let frames = last_ms(&frames, WINDOW_MS).to_vec();
    let shown = last_ms(&shown, WINDOW_MS).to_vec();
    (!frames.is_empty()).then_some((frames, shown))
}

/// The newest frames that cover `ms`, oldest first. Includes the frame that
/// crosses the limit, so a single long hitch is kept instead of leaving
/// nothing.
pub fn last_ms(frames: &[f64], ms: f64) -> &[f64] {
    let mut total = 0.0;
    let mut start = frames.len();
    while start > 0 && total < ms {
        start -= 1;
        total += frames[start];
    }
    &frames[start..]
}

/// Time of the last frame, the logged present intervals and the intervals
/// between frames on screen, in ms, oldest first.
fn parse(data: &[u8]) -> Option<(SystemTime, Vec<f64>, Vec<f64>)> {
    let header_len = match data.get(..4)? {
        b"FWL2" => HEADER_LEN,
        b"FWL3" => HEADER_LEN_3,
        _ => return None,
    };
    let slots = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as u64;
    if slots == 0 {
        return None;
    }
    let count = u64::from_le_bytes(data.get(8..16)?.try_into().ok()?);
    let last = UNIX_EPOCH + Duration::from_millis(u64::from_le_bytes(data.get(16..24)?.try_into().ok()?));
    let ring_len = usize::try_from(slots).ok()?.checked_mul(4)?;
    let frames_end = header_len.checked_add(ring_len)?;
    let frames = ring(data.get(header_len..frames_end)?, slots, count)?;
    let shown = if header_len == HEADER_LEN_3 {
        let shown_count = u64::from_le_bytes(data.get(24..32)?.try_into().ok()?);
        let shown_end = frames_end.checked_add(ring_len)?;
        ring(data.get(frames_end..shown_end)?, slots, shown_count)?
    } else {
        Vec::new()
    };
    Some((last, frames, shown))
}

/// The newest `count.min(slots)` intervals of a ring in ms, oldest first.
fn ring(ring: &[u8], slots: u64, count: u64) -> Option<Vec<f64>> {
    let n = count.min(slots);
    (count - n..count)
        .map(|i| {
            let at = (i % slots) as usize * 4;
            Some(u32::from_le_bytes(ring.get(at..at + 4)?.try_into().ok()?) as f64 / 1e6)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(slots: u32, intervals_ns: &[u32]) -> Vec<u8> {
        let mut data = b"FWL2".to_vec();
        data.extend(slots.to_le_bytes());
        data.extend((intervals_ns.len() as u64).to_le_bytes());
        data.extend(1_700_000_000_000u64.to_le_bytes());
        let mut ring = vec![0u32; slots as usize];
        for (i, ns) in intervals_ns.iter().enumerate() {
            ring[i % slots as usize] = *ns;
        }
        data.extend(ring.iter().flat_map(|ns| ns.to_le_bytes()));
        data
    }

    #[test]
    fn knows_running_processes() {
        assert!(alive(std::process::id()));
        assert!(!alive(u32::MAX - 1));
    }

    #[test]
    fn parses_in_order_after_wraparound() {
        let data = file(4, &[1_000_000, 2_000_000, 3_000_000, 4_000_000, 5_000_000, 6_000_000]);
        let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
        assert_eq!(parse(&data), Some((at, vec![3.0, 4.0, 5.0, 6.0], vec![])));
    }

    #[test]
    fn parses_frames_on_screen() {
        let mut data = b"FWL3".to_vec();
        data.extend(2u32.to_le_bytes());
        data.extend(3u64.to_le_bytes());
        data.extend(1_700_000_000_000u64.to_le_bytes());
        data.extend(1u64.to_le_bytes());
        for ns in [3_000_000u32, 2_000_000, 5_555_000, 0] {
            data.extend(ns.to_le_bytes());
        }
        let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
        assert_eq!(parse(&data), Some((at, vec![2.0, 3.0], vec![5.555])));
    }

    #[test]
    fn window_keeps_a_long_hitch() {
        assert_eq!(last_ms(&[10.0, 10.0, 10.0], 15.0), &[10.0, 10.0]);
        assert_eq!(last_ms(&[10.0, 800.0], 500.0), &[800.0]);
        assert_eq!(last_ms(&[], 500.0), &[] as &[f64]);
    }

    #[test]
    fn rejects_foreign_files() {
        assert_eq!(parse(b"nope"), None);
        assert_eq!(parse(&file(4, &[1_000_000])[..28]), None);
        assert_eq!(parse(&file(0, &[])), None);
    }

    #[test]
    fn pid_from_file_name() {
        assert_eq!(pid(Path::new("/dev/shm/framewarden-4711")), Some(4711));
        assert_eq!(pid(Path::new("/dev/shm/framewarden.control")), None);
    }
}
