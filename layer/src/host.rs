//! Windows: the layer is registered for every Vulkan program of the user, so
//! it only acts while its own process is in front, and it keeps away from
//! games with anti-cheat. Games started with FRAMEWARDEN=1 are not needed here.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Parts of module names that point to anti-cheat.
const ANTI_CHEAT: &[&str] = &[
    "easyanticheat", "battleye", "beclient", "eaanticheat", "vgk", "vanguard", "xigncode", "gameguard", "npgg",
    "anticheatexpert", "mhyprot", "faceit", "denuvo anti-cheat",
];
/// Programs that use Vulkan for their own windows but are not games.
const NOT_GAMES: &[&str] = &[
    "framewarden.exe", "steam.exe", "steamwebhelper.exe", "discord.exe", "vesktop.exe", "spotify.exe", "chrome.exe", "msedge.exe",
    "firefox.exe", "zen.exe", "brave.exe", "opera.exe", "vivaldi.exe", "obs64.exe", "epicgameslauncher.exe",
    "eadesktop.exe", "galaxyclient.exe", "battle.net.exe", "ubisoftconnect.exe", "code.exe", "wezterm-gui.exe",
    "windowsterminal.exe",
];

/// The foreground check runs a few times per frame, so its result is kept this long.
const POLL: Duration = Duration::from_millis(250);

static IN_FRONT: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
static EXE: LazyLock<String> = LazyLock::new(|| {
    let mut buf = [0u16; MAX_PATH as usize];
    let len = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    path.rsplit('\\').next().unwrap_or_default().to_lowercase()
});

fn module_names() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, GetCurrentProcessId());
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut more = Module32FirstW(snapshot, &mut entry);
        while more != 0 {
            let len = entry.szModule.iter().position(|c| *c == 0).unwrap_or(entry.szModule.len());
            names.push(String::from_utf16_lossy(&entry.szModule[..len]).to_lowercase());
            more = Module32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    names
}

/// The anti-cheat the process shows, while it starts up.
pub fn anti_cheat() -> Option<String> {
    module_names().into_iter().find(|m| ANTI_CHEAT.iter().any(|ac| m.contains(ac)))
}

/// Whether the limit belongs to this process right now: it is the program in
/// front and not one of the launchers and overlays that only happen to use
/// Vulkan.
pub fn wanted() -> bool {
    let mut cached = IN_FRONT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, wanted)) = *cached
        && at.elapsed() < POLL
    {
        return wanted;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    let wanted = pid != 0
        && pid == unsafe { GetCurrentProcessId() }
        && !NOT_GAMES.iter().any(|name| *name == EXE.as_str());
    *cached = Some((Instant::now(), wanted));
    wanted
}
