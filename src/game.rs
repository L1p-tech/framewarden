//! Finds the game that currently runs with Framewarden's Vulkan layer or
//! Windows hook DLL.

use crate::live;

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
/// live log; the one that presented last wins over helpers that only load
/// Vulkan, such as store overlays.
#[cfg(unix)]
pub fn running(auto_steam: bool) -> Option<String> {
    use std::fs;
    use std::path::Path;
    // Fast path: a process actively writing a live frame log definitely has
    // Framewarden's layer active, avoiding /proc/*/environ and /proc/*/maps scans.
    let active = live::presenting()
        .into_iter()
        .filter_map(|(t, path)| {
            let pid = live::pid(&path)?;
            let name = process_name(&Path::new("/proc").join(pid.to_string()))?;
            (!is_helper(&name)).then_some((t, name))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, name)| name);
    if active.is_some() {
        return active;
    }

    // Fallback when a game has loaded the layer but hasn't presented recently.
    // Only match SteamGameId when auto_steam is on, so opted-out Steam games
    // aren't misreported if glibc kept the cdylib mapped after negotiation failed.
    let wants_layer = |v: &[u8]| {
        v == b"FRAMEWARDEN=1"
            || (auto_steam && v.strip_prefix(b"SteamGameId=").is_some_and(|id| !id.is_empty() && id != b"0"))
    };
    /// The layer is loaded only into processes that use Vulkan, which skips
    /// the launcher shells, Proton and wine helpers that inherit the variable.
    const LAYER_LIB: &str = "libframewarden_layer.so";

    let mut pids: Vec<u32> = fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    // Newest first: the game is started after the launcher processes.
    pids.sort_unstable_by(|a, b| b.cmp(a));
    let candidates: Vec<(u32, String)> = pids
        .into_iter()
        .filter_map(|pid| {
            let dir = Path::new("/proc").join(pid.to_string());
            let env = fs::read(dir.join("environ")).ok()?;
            if !env.split(|b| *b == 0).any(wants_layer) {
                return None;
            }
            let maps = fs::read_to_string(dir.join("maps")).ok()?;
            if !maps.contains(LAYER_LIB) {
                return None;
            }
            process_name(&dir).filter(|n| !is_helper(n)).map(|n| (pid, n))
        })
        .collect();
    let presented = |pid: u32| live::last_frame(&live::dir().join(format!("framewarden-{pid}")));
    let presenting = candidates.iter().filter_map(|(pid, n)| Some((presented(*pid)?, n))).max_by_key(|(t, _)| *t);
    presenting.map(|(_, n)| n).or(candidates.first().map(|(_, n)| n)).cloned()
}

/// Basename of argv[0], which for Proton games is the Windows path of the .exe.
#[cfg(unix)]
fn process_name(dir: &std::path::Path) -> Option<String> {
    let cmdline = std::fs::read(dir.join("cmdline")).ok()?;
    let arg0 = String::from_utf8_lossy(cmdline.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
    let name = arg0.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if !name.is_empty() {
        return Some(name.to_owned());
    }
    std::fs::read_to_string(dir.join("comm")).ok().map(|c| c.trim().to_owned())
}

/// On Windows only games with Framewarden's hook log frames. The game in
/// front wins, so a game left running in the background does not take the
/// limit over; otherwise the one that presented last.
#[cfg(windows)]
pub fn running(_auto_steam: bool) -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut front = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut front) };
    live::presenting()
        .into_iter()
        .filter_map(|(t, path)| {
            let pid = live::pid(&path)?;
            Some((pid == front, t, process_name(pid)?))
        })
        .filter(|(_, _, name)| !is_helper(name))
        .max_by_key(|(in_front, t, _)| (*in_front, *t))
        .map(|(_, _, name)| name)
}

/// File name of a process's executable.
#[cfg(windows)]
fn process_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        ok
    };
    if ok == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit('\\').next().map(str::to_owned)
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
