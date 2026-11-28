//! Finds the game that currently runs with Framewarden's Vulkan layer.

use std::fs;
use std::path::Path;

/// Only processes that set this get the layer (see the layer manifest).
const ENABLE_ENV: &[u8] = b"FRAMEWARDEN=1";
/// The layer is loaded only into processes that use Vulkan, which skips the
/// launcher shells, Proton and wine helpers that inherit the variable.
const LAYER_LIB: &str = "libframewarden_layer.so";

/// Launchers, overlays and Proton helpers that use Vulkan for their own
/// windows. They get the layer too, but the limit belongs to the game.
const HELPERS: &[&str] = &["xalia.exe", "steam.exe", "steamwebhelper.exe", "explorer.exe"];
const HELPER_PARTS: &[&str] = &["launcher", "overlay", "crashreport"];

pub fn is_helper(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    HELPER_PARTS.iter().any(|p| name.contains(p)) || HELPERS.contains(&name.as_str())
}

/// Name of the running process that has Framewarden's layer loaded, i.e. the
/// game the limit currently applies to. A process that presents frames has a
/// live file from the layer; the one that presented last wins over helpers
/// that only load Vulkan, such as store overlays.
pub fn running() -> Option<String> {
    let mut pids: Vec<u32> = fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    // Newest first: the game is started after the launcher processes.
    pids.sort_unstable_by(|a, b| b.cmp(a));
    let candidates: Vec<(u32, String)> = pids.into_iter().filter_map(|pid| {
        let dir = Path::new("/proc").join(pid.to_string());
        let env = fs::read(dir.join("environ")).ok()?;
        if !env.split(|b| *b == 0).any(|v| v == ENABLE_ENV) {
            return None;
        }
        let maps = fs::read_to_string(dir.join("maps")).ok()?;
        if !maps.contains(LAYER_LIB) {
            return None;
        }
        process_name(&dir).filter(|n| !is_helper(n)).map(|n| (pid, n))
    }).collect();
    let presented = |pid: u32| fs::metadata(format!("/dev/shm/framewarden-{pid}")).and_then(|m| m.modified()).ok();
    let presenting = candidates.iter().filter_map(|(pid, n)| Some((presented(*pid)?, n))).max_by_key(|(t, _)| *t);
    presenting.map(|(_, n)| n).or(candidates.first().map(|(_, n)| n)).cloned()
}

/// Basename of argv[0], which for Proton games is the Windows path of the .exe.
fn process_name(dir: &Path) -> Option<String> {
    let cmdline = fs::read(dir.join("cmdline")).ok()?;
    let arg0 = String::from_utf8_lossy(cmdline.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
    let name = arg0.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if !name.is_empty() {
        return Some(name.to_owned());
    }
    fs::read_to_string(dir.join("comm")).ok().map(|c| c.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::is_helper;

    #[test]
    fn skips_launchers_and_helpers() {
        for name in ["BmLauncher.exe", "REDlauncher.exe", "xalia.exe", "Launcher.exe", "EOSOverlayRenderer-Win64-Shipping.exe"] {
            assert!(is_helper(name), "{name}");
        }
        for name in ["witcher3.exe", "BatmanAC.exe", "vkcube", "SWGR-Win64-Shipping.exe"] {
            assert!(!is_helper(name), "{name}");
        }
    }
}
