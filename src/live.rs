//! Reads the live frame intervals that Framewarden's Vulkan layer (layer/)
//! publishes in /dev/shm. The file format is documented in layer/src/lib.rs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DIR: &str = "/dev/shm";
const PREFIX: &str = "framewarden-";
/// A game that presented within this time counts as running.
const FRESH: Duration = Duration::from_millis(1500);
/// Files of games that stopped this long ago are removed.
const STALE: Duration = Duration::from_secs(600);
/// Length of the live graph.
pub const WINDOW_MS: f64 = 5000.0;

/// The file of the game that presented most recently. Also removes files of
/// games that stopped long ago.
pub fn find() -> Option<PathBuf> {
    let now = SystemTime::now();
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(DIR).ok()?.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else { continue };
        let age = now.duration_since(modified).unwrap_or_default();
        if age > STALE {
            let _ = fs::remove_file(entry.path());
        } else if age <= FRESH && newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, entry.path()));
        }
    }
    newest.map(|(_, path)| path)
}

/// Frame times in ms covering the last few seconds, oldest first, while the
/// game still presents. Cheap enough to call on every repaint.
pub fn read(path: &Path) -> Option<Vec<f64>> {
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    if SystemTime::now().duration_since(modified).unwrap_or_default() > FRESH {
        return None;
    }
    let mut frames = parse(&fs::read(path).ok()?)?;
    let mut total = 0.0;
    let keep = frames.iter().rev().take_while(|ft| {
        total += **ft;
        total <= WINDOW_MS
    }).count();
    frames.drain(..frames.len() - keep);
    (!frames.is_empty()).then_some(frames)
}

fn parse(data: &[u8]) -> Option<Vec<f64>> {
    if data.get(..4)? != b"FWL1" {
        return None;
    }
    let slots = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as u64;
    let count = u64::from_le_bytes(data.get(8..16)?.try_into().ok()?);
    let ring = data.get(16..16 + slots as usize * 4)?;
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
        let mut data = b"FWL1".to_vec();
        data.extend(slots.to_le_bytes());
        data.extend((intervals_ns.len() as u64).to_le_bytes());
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
        assert_eq!(parse(&data), Some(vec![3.0, 4.0, 5.0, 6.0]));
    }

    #[test]
    fn rejects_foreign_files() {
        assert_eq!(parse(b"nope"), None);
        assert_eq!(parse(&file(4, &[1_000_000])[..20]), None);
    }
}
