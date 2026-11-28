//! Files Framewarden installs into the user's session on start: the Vulkan
//! layer manifest and, on KDE Plasma, the default hotkeys. Both point at this
//! executable, so moving or updating the app keeps them working.

use std::fs;
use std::path::{Path, PathBuf};

const LAYER_MANIFEST: &str = include_str!("../layer/framewarden_layer.json.in");
const DESKTOP_FILE: &str = include_str!("../assets/framewarden.desktop");

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("Could not locate Framewarden: {e}"))
}

fn write_if_changed(file: &Path, content: &str) -> std::io::Result<()> {
    if fs::read_to_string(file).is_ok_and(|old| old == content) {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, content)
}

/// Where distribution packages put the layer manifest.
const SYSTEM_MANIFEST: &str = "/usr/share/vulkan/implicit_layer.d/framewarden_layer.json";

/// Implicit layer manifest pointing at the library next to this executable,
/// for builds run from the source tree or an unpacked archive. A system-wide
/// installation brings its own manifest. The layer only activates in games
/// started with FRAMEWARDEN=1.
pub fn layer() -> Result<(), String> {
    let lib = exe()?.with_file_name("libframewarden_layer.so");
    if !lib.exists() {
        if Path::new(SYSTEM_MANIFEST).exists() {
            return Ok(());
        }
        return Err(format!("Vulkan layer missing: {}", lib.display()));
    }
    let path = serde_json::Value::String(lib.to_string_lossy().into_owned()).to_string();
    let file = dirs::data_dir().ok_or("No data directory found")?.join("vulkan/implicit_layer.d/framewarden_layer.json");
    write_if_changed(&file, &LAYER_MANIFEST.replace("\"@LIBRARY_PATH@\"", &path))
        .map_err(|e| format!("Could not install the Vulkan layer: {e}"))
}

/// KDE's global shortcut service reads default app shortcuts (X-KDE-Shortcuts)
/// from kglobalaccel/*.desktop when the session starts, so the hotkeys work
/// from the next login on. Other desktops bind the commands by hand.
pub fn kde_shortcuts() -> Result<(), String> {
    if !std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|part| part == "KDE")) {
        return Ok(());
    }
    let exe = exe()?.display().to_string();
    let exe = if exe.contains(' ') { format!("\"{exe}\"") } else { exe };
    let file = dirs::data_dir().ok_or("No data directory found")?.join("kglobalaccel/framewarden.desktop");
    write_if_changed(&file, &DESKTOP_FILE.replace("Exec=framewarden", &format!("Exec={exe}")))
        .map_err(|e| format!("Could not install the hotkeys: {e}"))
}
