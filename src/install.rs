//! Files Framewarden installs into the user's session on start: the Vulkan
//! layer manifest and, on KDE Plasma, the default hotkeys. Both point at this
//! executable, so moving or updating the app keeps them working.

use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
const LAYER_MANIFEST: &str = include_str!("../layer/framewarden_layer.json.in");
#[cfg(unix)]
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
#[cfg(unix)]
const SYSTEM_MANIFEST: &str = "/usr/share/vulkan/implicit_layer.d/framewarden_layer.json";

/// 32-bit and 64-bit layers need distinct names, or the loader ignores one.
#[cfg(unix)]
fn manifest(lib: &Path, name_suffix: &str) -> String {
    let path = serde_json::Value::String(lib.to_string_lossy().into_owned()).to_string();
    LAYER_MANIFEST.replace("\"@LIBRARY_PATH@\"", &path).replace("@NAME_SUFFIX@", name_suffix)
}

/// Implicit layer manifests pointing at the libraries next to this executable,
/// for builds run from the source tree or an unpacked archive. A system-wide
/// installation brings its own manifests. The layer decides itself whether to
/// take part in a program, see layer/src/auto.rs.
#[cfg(unix)]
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

/// Windows gets the layer for every Vulkan program of this user instead of a
/// start option: the manifest goes next to the executable and the Vulkan
/// loader picks it up through the user's registry. The layer itself keeps to
/// the program in front and skips games with anti-cheat.
#[cfg(windows)]
pub fn layer() -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, RegCloseKey, RegCreateKeyExW, RegSetValueExW,
    };

    let exe = exe()?;
    let dir = exe.parent().ok_or("Could not locate Framewarden's folder")?;
    let lib = dir.join("framewarden_layer.dll");
    if !lib.exists() {
        return Err(format!("Vulkan layer missing: {}", lib.display()));
    }
    let manifest = dir.join("framewarden_layer.json");
    let layer = serde_json::json!({
        "file_format_version": "1.0.0",
        "layer": {
            "name": "VK_LAYER_FRAMEWARDEN_timing",
            "type": "GLOBAL",
            "api_version": "1.3.0",
            "library_path": lib.to_string_lossy(),
            "implementation_version": "1",
            "description": "Framewarden frame timing",
            "functions": {
                "vkNegotiateLoaderLayerInterfaceVersion": "vkNegotiateLoaderLayerInterfaceVersion"
            },
            "disable_environment": {
                "DISABLE_FRAMEWARDEN": "1"
            }
        }
    });
    write_if_changed(&manifest, &layer.to_string()).map_err(|e| format!("Could not install the Vulkan layer: {e}"))?;

    let wide = |s: &str| std::ffi::OsStr::new(s).encode_wide().chain([0]).collect::<Vec<u16>>();
    let subkey = wide("Software\\Khronos\\Vulkan\\ImplicitLayers");
    let value = wide(&manifest.to_string_lossy());
    unsafe {
        let mut key = std::ptr::null_mut();
        let mut created = 0;
        let status = RegCreateKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE, std::ptr::null(), &mut key, &mut created);
        if status != 0 {
            return Err(format!("Could not register the Vulkan layer (error {status})"));
        }
        let disabled: u32 = 0;
        let status = RegSetValueExW(
            key,
            value.as_ptr(),
            0,
            REG_DWORD,
            std::ptr::from_ref(&disabled).cast(),
            4,
        );
        RegCloseKey(key);
        if status != 0 {
            return Err(format!("Could not register the Vulkan layer (error {status})"));
        }
    }
    Ok(())
}

/// KDE's global shortcut service reads default app shortcuts (X-KDE-Shortcuts)
/// from kglobalaccel/*.desktop when the session starts, so the hotkeys work
/// from the next login on. Other desktops bind the commands by hand.
#[cfg(windows)]
pub fn kde_shortcuts() -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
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
