//! Windows: puts Framewarden's dxgi.dll next to a game's executable, where the
//! game loads it instead of the system dxgi.dll, and takes it away again.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Name of the DLL in the game's folder, where the game loads it instead of
/// the system one.
const DLL: &str = "dxgi.dll";
/// Name next to framewarden.exe: as dxgi.dll the app itself would load it.
const BUNDLED: &str = "framewarden_dxgi.dll";
/// Built into Framewarden's dxgi.dll, so another mod's dxgi.dll is never
/// replaced or deleted.
const MARKER: &[u8] = b"FRAMEWARDEN_DXGI";

fn bundled() -> Result<PathBuf, String> {
    let dll = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(BUNDLED);
    if dll.is_file() { Ok(dll) } else { Err(format!("{BUNDLED} is missing next to framewarden.exe. Reinstall Framewarden.")) }
}

fn is_ours(dll: &Path) -> bool {
    fs::read(dll).is_ok_and(|data| data.windows(MARKER.len()).any(|w| w == MARKER))
}

/// Machine type from the PE header: 64-bit (x64) or not.
fn is_64bit(exe: &Path) -> Result<bool, String> {
    let data = fs::read(exe).map_err(|e| format!("Could not read {}: {e}", exe.display()))?;
    let pe = data.get(0x3c..0x40).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let machine = pe
        .filter(|&pe| data.get(pe..pe + 4) == Some(b"PE\0\0"))
        .and_then(|pe| data.get(pe + 4..pe + 6))
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()));
    match machine {
        Some(0x8664) => Ok(true),
        Some(_) => Ok(false),
        None => Err(format!("{} is not a Windows program.", exe.display())),
    }
}

/// Unreal Engine games start through a small stub; the real game is
/// <Game>/Binaries/Win64/<Game>-Win64-Shipping.exe below it.
fn real_game_exe(exe: &Path) -> PathBuf {
    let Some(dir) = exe.parent() else { return exe.to_owned() };
    let shipping = fs::read_dir(dir).into_iter().flatten().flatten().find_map(|entry| {
        let bin = entry.path().join("Binaries").join("Win64");
        fs::read_dir(bin).ok()?.flatten().map(|e| e.path()).find(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("-Win64-Shipping.exe"))
        })
    });
    shipping.unwrap_or_else(|| exe.to_owned())
}

/// Installs the dxgi.dll for a game picked by its executable. Returns the
/// executable it went next to, whose name is the game's name in the app.
pub fn add(picked: &Path) -> Result<PathBuf, String> {
    let exe = real_game_exe(picked);
    if !is_64bit(&exe)? {
        return Err("This is a 32-bit game. Framewarden supports 64-bit games on Windows for now.".to_owned());
    }
    let target = exe.with_file_name(DLL);
    if target.exists() && !is_ours(&target) {
        return Err(format!(
            "{} already has a dxgi.dll, probably from ReShade or another mod. Framewarden left it in place.",
            exe.parent().unwrap_or(&exe).display()
        ));
    }
    fs::copy(bundled()?, &target).map_err(|e| format!("Could not copy {DLL} to {}: {e}", target.display()))?;
    Ok(exe)
}

/// Removes Framewarden's dxgi.dll from a game's folder, never another mod's.
pub fn remove(exe: &Path) -> Result<(), String> {
    let target = exe.with_file_name(DLL);
    if !target.exists() {
        return Ok(());
    }
    if !is_ours(&target) {
        return Err(format!("{} is not Framewarden's, so it was left in place.", target.display()));
    }
    fs::remove_file(&target).map_err(|e| format!("Could not remove {}: {e}. Close the game and try again.", target.display()))
}

/// Brings Framewarden's dxgi.dll in every game up to date with this version.
pub fn refresh(installs: &BTreeMap<String, PathBuf>) -> Result<(), String> {
    let bundled = fs::read(bundled()?).map_err(|e| e.to_string())?;
    for exe in installs.values() {
        let target = exe.with_file_name(DLL);
        if is_ours(&target) && fs::read(&target).is_ok_and(|d| d != bundled) {
            fs::write(&target, &bundled).map_err(|e| format!("Could not update {}: {e}", target.display()))?;
        }
    }
    Ok(())
}

/// Games with the dxgi.dll: one `name=path of the executable` per line.
pub fn load_installs(path: &Path) -> BTreeMap<String, PathBuf> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(name, exe)| (name.to_owned(), PathBuf::from(exe))))
        .collect()
}

pub fn save_installs(installs: &BTreeMap<String, PathBuf>, path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, installs.iter().map(|(name, exe)| format!("{name}={}\n", exe.display())).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_machine_type() {
        assert_eq!(is_64bit(&std::env::current_exe().unwrap()), Ok(true));
        let dir = std::env::temp_dir().join(format!("framewarden-proxy-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let text = dir.join("notes.txt");
        fs::write(&text, "hello").unwrap();
        assert!(is_64bit(&text).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finds_the_unreal_game_behind_its_stub() {
        let dir = std::env::temp_dir().join(format!("framewarden-ue-test-{}", std::process::id()));
        let bin = dir.join("Griffin").join("Binaries").join("Win64");
        fs::create_dir_all(&bin).unwrap();
        let stub = dir.join("SWGR.exe");
        let game = bin.join("SWGR-Win64-Shipping.exe");
        fs::write(&stub, "").unwrap();
        fs::write(&game, "").unwrap();
        assert_eq!(real_game_exe(&stub), game);
        assert_eq!(real_game_exe(&game), game);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn never_touches_another_mods_dll() {
        let dir = std::env::temp_dir().join(format!("framewarden-mod-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        fs::write(dir.join(DLL), "ReShade").unwrap();
        assert!(remove(&exe).is_err());
        assert!(dir.join(DLL).exists());
        fs::write(dir.join(DLL), [b"MZ".as_slice(), MARKER].concat()).unwrap();
        assert_eq!(remove(&exe), Ok(()));
        assert!(!dir.join(DLL).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
