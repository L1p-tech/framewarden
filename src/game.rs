//! Finds the game that currently runs with Framewarden's Vulkan layer.

use std::fs;
use std::path::Path;

/// Only processes that set this get the layer (see the layer manifest).
const ENABLE_ENV: &[u8] = b"FRAMEWARDEN=1";
/// The layer is loaded only into processes that use Vulkan, which skips the
/// launcher shells, Proton and wine helpers that inherit the variable.
const LAYER_LIB: &str = "libframewarden_layer.so";

/// Launchers and Proton helpers that draw their own windows with Vulkan. They
/// get the layer too, but the limit belongs to the game they start.
const HELPERS: &[&str] = &["xalia.exe", "steam.exe", "steamwebhelper.exe", "explorer.exe"];

pub fn is_helper(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("launcher") || HELPERS.contains(&name.as_str())
}

/// Name of the running process that has Framewarden's layer loaded, i.e. the
/// game the limit currently applies to.
pub fn running() -> Option<String> {
    let mut pids: Vec<u32> = fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    // Newest first: the game is started after the launcher processes.
    pids.sort_unstable_by(|a, b| b.cmp(a));
    pids.into_iter().find_map(|pid| {
        let dir = Path::new("/proc").join(pid.to_string());
        let env = fs::read(dir.join("environ")).ok()?;
        if !env.split(|b| *b == 0).any(|v| v == ENABLE_ENV) {
            return None;
        }
        let maps = fs::read_to_string(dir.join("maps")).ok()?;
        if !maps.contains(LAYER_LIB) {
            return None;
        }
        process_name(&dir).filter(|n| !is_helper(n))
    })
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
        for name in ["BmLauncher.exe", "REDlauncher.exe", "xalia.exe", "Launcher.exe"] {
            assert!(is_helper(name), "{name}");
        }
        for name in ["witcher3.exe", "BatmanAC.exe", "vkcube"] {
            assert!(!is_helper(name), "{name}");
        }
    }
}
