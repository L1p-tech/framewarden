//! Reads the live frame intervals that Framewarden's Vulkan layer and its
//! Windows hook DLL log. The file format is documented in pacing/src/lib.rs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PREFIX: &str = "framewarden-";
const HEADER_LEN: usize = 24;
/// A game that presented within this time counts as running.
const FRESH: Duration = Duration::from_millis(1500);
/// Files of games that stopped this long ago are removed.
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
    if read.is_ok() && &header[..4] == b"FWL2" {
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

/// Logs of processes presenting right now, with the time of their last frame.
/// Also removes logs of games that stopped long ago.
pub fn presenting() -> Vec<(SystemTime, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir()) else { return Vec::new() };
    let mut logs = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if pid(&path).is_none() {
            continue;
        }
        let Some(last) = last_frame(&path) else { continue };
        if age(last) > STALE {
            let _ = fs::remove_file(&path);
        } else if age(last) <= FRESH {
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
pub fn read(path: &Path) -> Option<Vec<f64>> {
    let data = fs::read(path).ok()?;
    let (last, frames) = parse(&data)?;
    if age(last) > FRESH {
        return None;
    }
    let frames = last_ms(&frames, WINDOW_MS).to_vec();
    (!frames.is_empty()).then_some(frames)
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

/// Time of the last frame and the logged frame times in ms, oldest first.
fn parse(data: &[u8]) -> Option<(SystemTime, Vec<f64>)> {
    if data.get(..4)? != b"FWL2" {
        return None;
    }
    let slots = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as u64;
    let count = u64::from_le_bytes(data.get(8..16)?.try_into().ok()?);
    let last = UNIX_EPOCH + Duration::from_millis(u64::from_le_bytes(data.get(16..24)?.try_into().ok()?));
    let ring = data.get(HEADER_LEN..HEADER_LEN + slots as usize * 4)?;
    let n = count.min(slots);
    let frames = (count - n..count)
        .map(|i| {
            let at = (i % slots) as usize * 4;
            Some(u32::from_le_bytes(ring.get(at..at + 4)?.try_into().ok()?) as f64 / 1e6)
        })
        .collect::<Option<Vec<f64>>>()?;
    Some((last, frames))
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
    fn parses_in_order_after_wraparound() {
        let data = file(4, &[1_000_000, 2_000_000, 3_000_000, 4_000_000, 5_000_000, 6_000_000]);
        let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
        assert_eq!(parse(&data), Some((at, vec![3.0, 4.0, 5.0, 6.0])));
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
    }

    #[test]
    fn pid_from_file_name() {
        assert_eq!(pid(Path::new("/dev/shm/framewarden-4711")), Some(4711));
        assert_eq!(pid(Path::new("/dev/shm/framewarden.control")), None);
    }
}
