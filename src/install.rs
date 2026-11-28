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

/// 32-bit and 64-bit layers need distinct names, or the loader ignores one.
fn manifest(lib: &Path, name_suffix: &str) -> String {
    let path = serde_json::Value::String(lib.to_string_lossy().into_owned()).to_string();
    LAYER_MANIFEST.replace("\"@LIBRARY_PATH@\"", &path).replace("@NAME_SUFFIX@", name_suffix)
}

/// Implicit layer manifests pointing at the libraries next to this executable,
/// for builds run from the source tree or an unpacked archive. A system-wide
/// installation brings its own manifests. The layer only activates in games
/// started with FRAMEWARDEN=1.
pub fn layer() -> Result<(), String> {
    let exe = exe()?;
    let dir = exe.parent().ok_or("Could not locate Framewarden's folder")?;
    let manifests = dirs::data_dir().ok_or("No data directory found")?.join("vulkan/implicit_layer.d");
    let install_error = |e: std::io::Error| format!("Could not install the Vulkan layer: {e}");

    let lib = dir.join("libframewarden_layer.so");
    if lib.exists() {
        write_if_changed(&manifests.join("framewarden_layer.json"), &manifest(&lib, "")).map_err(install_error)?;
    } else if !Path::new(SYSTEM_MANIFEST).exists() {
        return Err(format!("Vulkan layer missing: {}", lib.display()));
    }

    // Optional layer for 32-bit games: lib32/ in an archive, or next to a cargo build for i686.
    let lib32 = [dir.join("lib32/libframewarden_layer.so"), dir.join("../i686-unknown-linux-gnu/release/libframewarden_layer.so")]
        .into_iter()
        .find_map(|p| p.canonicalize().ok());
    if let Some(lib32) = lib32 {
        write_if_changed(&manifests.join("framewarden_layer_x86.json"), &manifest(&lib32, "_x86")).map_err(install_error)?;
    }
    Ok(())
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
