//! Windows: a background thread that keeps working while the window is
//! minimized. It follows the saved settings, loads the hook into the game in
//! front (see inject.rs), handles the global hotkeys and draws the in-game FPS
//! overlay: a small always-on-top window over the game that ignores the mouse
//! and shows only while the game is in front.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, EndPaint, FW_BOLD, FillRect, InvalidateRect, LineTo, MoveToEx, PAINTSTRUCT, PS_SOLID, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, VK_DOWN, VK_UP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, WM_HOTKEY, WM_PAINT, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::config::{self, Overlay, Paths};
use crate::{inject, live};

const TICK: Duration = Duration::from_millis(100);
const HOOK_INTERVAL: Duration = Duration::from_secs(1);
const OVERLAY_INTERVAL: Duration = Duration::from_millis(250);
/// Frames the overlay's numbers average over.
const AVERAGE_MS: f64 = 500.0;
/// Length of the overlay's graph.
const GRAPH_MS: f64 = 2000.0;

/// Global hotkeys: id, virtual key with Alt+Shift, the command they run and
/// their name for messages.
const HOTKEYS: [(i32, u32, &str, &str); 3] = [
    (1, b'L' as u32, "--toggle", "Alt+Shift+L"),
    (2, VK_UP as u32, "--fps-up", "Alt+Shift+Up"),
    (3, VK_DOWN as u32, "--fps-down", "Alt+Shift+Down"),
];

/// What the window and the thread share.
#[derive(Default)]
pub struct Shared {
    /// Why the game in front is not limited (anti-cheat, 32-bit).
    pub notice: Mutex<Option<String>>,
    pub error: Mutex<Option<String>>,
}

pub fn start() -> Arc<Shared> {
    let shared = Arc::new(Shared::default());
    let thread_shared = shared.clone();
    std::thread::spawn(move || run(&thread_shared));
    shared
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(shared: &Shared) {
    let paths = Paths::new();
    let overlay = unsafe { create_overlay() };
    let taken: Vec<&str> = HOTKEYS
        .iter()
        .filter(|(id, key, _, _)| unsafe { RegisterHotKey(std::ptr::null_mut(), *id, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, *key) } == 0)
        .map(|(_, _, _, keys)| *keys)
        .collect();
    if !taken.is_empty() {
        *lock(&shared.error) = Some(format!("Another program already uses {}.", taken.join(", ")));
    }
    let mut settings = config::load(&paths.config_file);
    let mut handled = Handled::default();
    let mut hooked_at: Option<Instant> = None;
    let mut drawn_at: Option<Instant> = None;
    loop {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_HOTKEY {
                if let Some((_, _, cmd, _)) = HOTKEYS.iter().find(|(id, _, _, _)| *id as usize == msg.wParam) {
                    crate::run_command(cmd);
                    settings = config::load(&paths.config_file);
                }
                continue;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if hooked_at.is_none_or(|t| t.elapsed() >= HOOK_INTERVAL) {
            hooked_at = Some(Instant::now());
            settings = config::load(&paths.config_file);
            handled.forget_ended(shared);
            if settings.enabled {
                hook_foreground_game(shared, &mut handled);
            }
        }
        if drawn_at.is_none_or(|t| t.elapsed() >= OVERLAY_INTERVAL) && !overlay.is_null() {
            drawn_at = Some(Instant::now());
            let mode = match settings.overlay {
                Overlay::Off => 0,
                Overlay::Compact => 1,
                Overlay::Graph => 2,
            };
            unsafe { update_overlay(overlay, mode, settings.enabled.then(|| 1000.0 / settings.fps as f64)) };
        }
        std::thread::sleep(TICK);
    }
}

/// Game processes already dealt with, by pid and start time: Windows reuses
/// the pids of ended processes.
#[derive(Default)]
struct Handled {
    processes: HashMap<u32, u64>,
    /// The skipped game the notice is about.
    noticed: Option<u32>,
}

impl Handled {
    /// Returns true the first time it sees a process.
    fn insert(&mut self, pid: u32) -> bool {
        let Some(started) = inject::started(pid) else { return false };
        self.processes.insert(pid, started) != Some(started)
    }

    /// Forgets processes that ended, and the notice about one.
    fn forget_ended(&mut self, shared: &Shared) {
        self.processes.retain(|pid, started| inject::started(*pid) == Some(*started));
        if let Some(pid) = self.noticed
            && !self.processes.contains_key(&pid)
        {
            self.noticed = None;
            *lock(&shared.notice) = None;
        }
    }
}

/// Loads the hook into the game in front, once per game process.
fn hook_foreground_game(shared: &Shared, handled: &mut Handled) {
    match inject::foreground_game() {
        Some(inject::Found::Game { pid, name }) if handled.insert(pid) => {
            handled.noticed = None;
            *lock(&shared.notice) = None;
            if let Err(e) = inject::inject(pid) {
                *lock(&shared.error) = Some(format!("{name}: {e}"));
            }
        }
        Some(inject::Found::Skipped { pid, name, reason }) if handled.insert(pid) => {
            handled.noticed = Some(pid);
            *lock(&shared.notice) = Some(format!("{name}: {reason}"));
        }
        _ => {}
    }
}

/// What the overlay shows, read by its window procedure.
struct Reading {
    fps: f64,
    frame_ms: f64,
    graph: Vec<f64>,
    target_ms: Option<f64>,
}

static READING: Mutex<Option<Reading>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe fn create_overlay() -> HWND {
    let class = wide("FramewardenOverlay");
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("Framewarden overlay").as_ptr(),
            WS_POPUP,
            0,
            0,
            160,
            30,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if !hwnd.is_null() {
            SetLayeredWindowAttributes(hwnd, 0, 210, LWA_ALPHA);
        }
        hwnd
    }
}

/// The live log of the game whose window is in front, if any.
fn foreground_log() -> Option<(std::path::PathBuf, RECT)> {
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    let path = live::presenting().into_iter().map(|(_, p)| p).find(|p| live::pid(p) == Some(pid))?;
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    (unsafe { GetWindowRect(window, &mut rect) } != 0).then_some((path, rect))
}

unsafe fn update_overlay(hwnd: HWND, mode: u8, target_ms: Option<f64>) {
    let shown = (mode != 0).then(foreground_log).flatten().and_then(|(path, rect)| Some((live::read(&path)?, rect)));
    let Some((frames, rect)) = shown else {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        return;
    };
    let recent = live::last_ms(&frames, AVERAGE_MS);
    let frame_ms = recent.iter().sum::<f64>() / recent.len().max(1) as f64;
    let fps = if frame_ms > 0.0 { 1000.0 / frame_ms } else { 0.0 };
    let graph = live::last_ms(&frames, GRAPH_MS).to_vec();
    *lock(&READING) = Some(Reading { fps, frame_ms, graph, target_ms });
    let (width, height) = if mode == 2 { (200, 74) } else { (160, 30) };
    unsafe {
        SetWindowPos(hwnd, HWND_TOPMOST, rect.left + 8, rect.top + 8, width, height, SWP_NOACTIVATE);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg != WM_PAINT {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rect: RECT = std::mem::zeroed();
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
        let background = CreateSolidBrush(rgb(20, 20, 20));
        FillRect(dc, &rect, background);
        DeleteObject(background);
        if let Some(r) = lock(&READING).as_ref() {
            let font = CreateFontW(18, 0, 0, 0, FW_BOLD as i32, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide("Consolas").as_ptr());
            let old_font = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, rgb(46, 196, 134));
            let mut text = wide(&format!("{:.0} FPS  {:.1} ms", r.fps, r.frame_ms));
            let mut line = RECT { left: 8, top: 0, right: rect.right, bottom: 30 };
            DrawTextW(dc, text.as_mut_ptr(), -1, &mut line, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
            SelectObject(dc, old_font);
            DeleteObject(font);
            if rect.bottom > 40 && r.graph.len() > 1 {
                let (top, bottom) = (32.0, rect.bottom as f64 - 6.0);
                let max = r.graph.iter().cloned().fold(r.target_ms.unwrap_or(0.0) * 2.0, f64::max).max(1.0);
                let y = |ms: f64| (bottom - (ms / max) * (bottom - top)) as i32;
                let width = rect.right as f64 - 16.0;
                let x = |i: usize| (8.0 + i as f64 * width / (r.graph.len() - 1) as f64) as i32;
                if let Some(t) = r.target_ms {
                    let guide = CreatePen(PS_SOLID, 1, rgb(105, 105, 105));
                    let old = SelectObject(dc, guide);
                    MoveToEx(dc, 8, y(t), std::ptr::null_mut());
                    LineTo(dc, rect.right - 8, y(t));
                    SelectObject(dc, old);
                    DeleteObject(guide);
                }
                let pen = CreatePen(PS_SOLID, 1, rgb(46, 196, 134));
                let old = SelectObject(dc, pen);
                MoveToEx(dc, x(0), y(r.graph[0]), std::ptr::null_mut());
                for (i, ms) in r.graph.iter().enumerate().skip(1) {
                    LineTo(dc, x(i), y(*ms));
                }
                SelectObject(dc, old);
                DeleteObject(pen);
            }
        }
        EndPaint(hwnd, &ps);
    }
    0
}
