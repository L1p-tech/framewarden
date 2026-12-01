//! Windows: the layer is registered for every Vulkan program of the user, so
//! it only acts while its own process is in front, and it keeps away from
//! games with anti-cheat. Games started with FRAMEWARDEN=1 are not needed here.

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_BAD_LENGTH, GetLastError, INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

#[path = "../../src/known.rs"]
mod known;

/// The foreground check runs a few times per frame, so its result is kept this long.
const POLL: Duration = Duration::from_millis(250);

static IN_FRONT: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
/// Full path of the program's executable.
static EXE: LazyLock<PathBuf> = LazyLock::new(|| {
    let mut buf = vec![0u16; MAX_PATH as usize * 4];
    let len = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
});
/// Lower-case file name of the program's executable.
static EXE_NAME: LazyLock<String> =
    LazyLock::new(|| EXE.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default());

/// Lower-case names of the modules loaded so far, or None when Windows gave
/// no list. It may refuse one while modules load, so that is tried a few times.
fn module_names() -> Option<Vec<String>> {
    let mut names = Vec::new();
    unsafe {
        let mut snapshot = INVALID_HANDLE_VALUE;
        for _ in 0..5 {
            snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, GetCurrentProcessId());
            if snapshot != INVALID_HANDLE_VALUE || GetLastError() != ERROR_BAD_LENGTH {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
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
    Some(names)
}

/// The anti-cheat the process shows while it starts up, in its modules or in
/// the game's folder. When the process cannot be inspected the layer stays
/// out as well.
pub fn anti_cheat() -> Option<String> {
    let Some(modules) = module_names() else { return Some("unknown, no module list".to_owned()) };
    known::anti_cheat(&modules, &EXE)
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
        && !known::not_a_game(&EXE_NAME, &[]);
    *cached = Some((Instant::now(), wanted));
    wanted
}
