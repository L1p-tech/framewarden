//! Windows: finds the game in the foreground and loads Framewarden's hook DLL
//! (hook/) into it, unless the game shows signs of anti-cheat or is one of
//! the known programs that draw with Direct3D but are not games (known.rs).

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_BAD_LENGTH, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, GetProcessTimes, IsWow64Process, OpenProcess, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const HOOK_DLL: &str = "framewarden_hook.dll";
/// A game is left alone for this long after it started.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// Modules that show a game is drawn with Direct3D 10, 11 or 12.
const D3D_MODULES: &[&str] = &["d3d11.dll", "d3d12.dll", "d3d10.dll", "d3d10_1.dll"];
pub enum Found {
    /// A game the hook can go into.
    Game { pid: u32, name: String },
    /// A game Framewarden stays out of, with the reason shown to the user.
    Skipped { pid: u32, name: String, reason: String },
}

struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, access: u32) -> Option<Process> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    (!handle.is_null()).then_some(Process(handle))
}

/// A module snapshot of a process. Includes the 32-bit modules of 32-bit
/// games. Windows may refuse one while the process loads modules, so that is
/// tried a few times.
pub fn module_snapshot(pid: u32) -> Option<HANDLE> {
    for _ in 0..5 {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if !snapshot.is_null() && snapshot != INVALID_HANDLE_VALUE {
            return Some(snapshot);
        }
        if unsafe { GetLastError() } != ERROR_BAD_LENGTH {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

/// Lower-case module names and the executable's path, or None when the
/// process cannot be inspected (elevated games, for example).
fn modules(pid: u32) -> Option<(Vec<String>, PathBuf)> {
    let snapshot = module_snapshot(pid)?;
    let _guard = Process(snapshot);
    let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..unsafe { std::mem::zeroed() } };
    let mut names = Vec::new();
    let mut exe = PathBuf::new();
    let wide = |s: &[u16]| String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())]);
    let mut ok = unsafe { Module32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        if exe.as_os_str().is_empty() {
            exe = PathBuf::from(wide(&entry.szExePath));
        }
        names.push(wide(&entry.szModule).to_lowercase());
        ok = unsafe { Module32NextW(snapshot, &mut entry) };
    }
    Some((names, exe))
}

fn ticks(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// When a process started, in 100 ns steps. Together with the pid it names a
/// process for good, since Windows reuses pids of ended processes.
pub fn started(pid: u32) -> Option<u64> {
    let p = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut created, mut exited, mut kernel, mut user) = unsafe { std::mem::zeroed::<(FILETIME, FILETIME, FILETIME, FILETIME)>() };
    if unsafe { GetProcessTimes(p.0, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return None;
    }
    // A process that ended but still has open handles reports an exit time.
    (ticks(exited) == 0).then(|| ticks(created))
}

/// How long a process has been running.
fn uptime(pid: u32) -> Option<std::time::Duration> {
    let created = started(pid)?;
    let mut now = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    Some(std::time::Duration::from_nanos(ticks(now).saturating_sub(created).saturating_mul(100)))
}

fn is_32bit(pid: u32) -> bool {
    let Some(p) = open(pid, PROCESS_QUERY_INFORMATION) else { return false };
    let mut wow64 = 0;
    let ok = unsafe { IsWow64Process(p.0, &mut wow64) };
    ok != 0 && wow64 != 0
}

/// The process of the window in front, if it looks like a Direct3D game.
pub fn foreground_game() -> Option<Found> {
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let (modules, exe) = modules(pid)?;
    let name = exe.file_name()?.to_string_lossy().into_owned();
    if !modules.iter().any(|m| D3D_MODULES.contains(&m.as_str()))
        || crate::known::not_a_game(&name.to_lowercase(), &modules)
        || crate::game::is_helper(&name)
    {
        return None;
    }
    if modules.iter().any(|m| m == HOOK_DLL) {
        return None;
    }
    // Games still starting up set up their graphics and overlays; going in
    // then has crashed games, so wait until they settled.
    if uptime(pid).is_none_or(|t| t < SETTLE) {
        return None;
    }
    if is_32bit(pid) {
        return Some(Found::Skipped { pid, name, reason: "32-bit games are not supported yet.".to_owned() });
    }
    // A Vulkan game already gets the limit from the layer, which logs its frames.
    if crate::live::presenting().iter().any(|(_, log)| crate::live::pid(log) == Some(pid)) {
        return None;
    }
    if let Some(ac) = crate::known::anti_cheat(&modules, &exe) {
        return Some(Found::Skipped { pid, name, reason: format!("Anti-cheat found ({ac}), so Framewarden stays out of this game.") });
    }
    Some(Found::Game { pid, name })
}

/// Loads the hook DLL into a running game: the game runs LoadLibraryW on a
/// thread we start in it.
pub fn inject(pid: u32) -> Result<(), String> {
    let dll = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(HOOK_DLL);
    if !dll.is_file() {
        return Err(format!("{HOOK_DLL} is missing next to framewarden.exe. Reinstall Framewarden."));
    }
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    let bytes = path.len() * 2;
    let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ;
    let process = open(pid, access).ok_or("Could not open the game. Is it running as administrator?")?;
    // SAFETY: Classic 64-bit remote-thread injection. `foreground_game()` already
    // filtered out 32-bit (WoW64) targets, and Windows maps `kernel32.dll` at the
    // same virtual address across all 64-bit processes in a session, so our local
    // `LoadLibraryW` address is directly callable as a thread start routine there
    // (matching LPTHREAD_START_ROUTINE's single pointer parameter on x64).
    unsafe {
        let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
        let load_library = GetProcAddress(GetModuleHandleW(kernel32.as_ptr()), c"LoadLibraryW".as_ptr().cast())
            .ok_or("LoadLibraryW not found")?;
        let remote = VirtualAllocEx(process.0, std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            return Err("Could not reserve memory in the game.".to_owned());
        }
        // After a timeout the remote thread may still be reading `remote`, so we
        // intentionally keep that allocation to avoid a use-after-free in the game.
        let mut timed_out = false;
        let result = (|| {
            if WriteProcessMemory(process.0, remote, path.as_ptr() as *const c_void, bytes, std::ptr::null_mut()) == 0 {
                return Err("Could not write to the game's memory.".to_owned());
            }
            type FarProc = unsafe extern "system" fn() -> isize;
            type ThreadStart = unsafe extern "system" fn(*mut c_void) -> u32;
            let start = std::mem::transmute::<FarProc, ThreadStart>(load_library);
            let thread = CreateRemoteThread(process.0, std::ptr::null(), 0, Some(start), remote, 0, std::ptr::null_mut());
            if thread.is_null() {
                return Err("Could not start Framewarden in the game.".to_owned());
            }
            let thread = Process(thread);
            if WaitForSingleObject(thread.0, 10_000) != WAIT_OBJECT_0 {
                timed_out = true;
                return Err("The game took too long to load Framewarden.".to_owned());
            }
            // GetExitCodeThread only returns a 32-bit DWORD (the low half of the
            // 64-bit HMODULE returned by LoadLibraryW), which can legitimately be 0
            // for a 4 GiB-aligned load address; fall back to the module snapshot.
            let mut code = 0;
            GetExitCodeThread(thread.0, &mut code);
            let loaded = code != 0 || modules(pid).is_some_and(|(m, _)| m.iter().any(|m| m == HOOK_DLL));
            if loaded { Ok(()) } else { Err("The game did not load Framewarden.".to_owned()) }
        })();
        if !timed_out {
            VirtualFreeEx(process.0, remote, 0, MEM_RELEASE);
        }
        result
    }
}
