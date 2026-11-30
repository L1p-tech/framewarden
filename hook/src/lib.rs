//! Framewarden's DLL for Windows games (Direct3D 10, 11 and 12). The app loads
//! it into the running game; it then limits the frame rate in
//! IDXGISwapChain::Present and Present1, on the game's own thread. Pacing and
//! the frame log are shared with the Vulkan layer (framewarden_pacing).
//!
//! To find Present it creates a small hidden swap chain of its own and
//! redirects the matching entries of its vtable. Vtables are shared by every
//! swap chain of a class, so the game's swap chains, which already exist, are
//! covered at once.
#![cfg(all(windows, target_arch = "x86_64"))]

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex, MutexGuard};

use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11CreateDeviceAndSwapChain};
use windows::Win32::Graphics::Direct3D12::{D3D12_COMMAND_QUEUE_DESC, D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_DESC, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2, IDXGISwapChain,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW, GetModuleHandleW,
};
use windows::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE,
    WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{BOOL, HRESULT, IUnknown, Interface, PCWSTR, w};

type Unknown = *mut c_void;
type Present = unsafe extern "system" fn(Unknown, u32, u32) -> HRESULT;
type Present1 = unsafe extern "system" fn(Unknown, u32, u32, *const c_void) -> HRESULT;

/// Vtable slots, counted from IUnknown.
const SWAP_CHAIN_PRESENT: usize = 8;
const SWAP_CHAIN1_PRESENT1: usize = 22;

/// Present only checks whether presenting would work; no frame is shown.
const DXGI_PRESENT_TEST: u32 = 1;
const E_FAIL: HRESULT = HRESULT(0x80004005_u32 as i32);

/// Lets the app recognise this DLL in a game's module list.
static MARKER: [u8; 16] = *b"FRAMEWARDEN_HOOK";

/// Original vtable entries by (vtable address, slot).
static ORIGINALS: LazyLock<Mutex<HashMap<(usize, usize), usize>>> = LazyLock::new(Default::default);

thread_local! {
    /// Set while a present runs, so a Present that calls Present1 (or the
    /// other way round) is limited only once.
    static PRESENTING: Cell<bool> = const { Cell::new(false) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Appends a line to %TEMP%\framewarden-hook.log, for bug reports.
fn log(what: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("framewarden-hook.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let line = format!("{secs:.3} pid {} {what}\n", std::process::id());
        let _ = f.write_all(line.as_bytes());
    }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
extern "system" fn DllMain(_module: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        std::hint::black_box(&MARKER);
        // Loader lock is held here; the hooks are set up on a thread of our own.
        std::thread::spawn(|| unsafe { install() });
    }
    BOOL(1)
}

/// Keeps this DLL loaded for the rest of the game's life: once the vtables
/// point into it, unloading would crash the game.
unsafe fn pin() -> bool {
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            PCWSTR(pin as *const c_void as *const u16),
            &mut module,
        )
        .is_ok()
    }
}

unsafe fn install() {
    log("loaded");
    // A Vulkan game already gets its limit from the layer, which logs its
    // frames; a second writer would mix up one log.
    if unsafe { GetModuleHandleW(w!("framewarden_layer.dll")).is_ok() } {
        log("the Vulkan layer is in charge, not hooking");
        return;
    }
    unsafe {
        if !pin() {
            log("could not pin the DLL, not hooking");
            return;
        }
        let Ok(instance) = GetModuleHandleW(None) else { return };
        extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: w!("FramewardenProbe"), ..Default::default() };
        RegisterClassW(&class);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FramewardenProbe"),
            w!(""),
            WS_OVERLAPPED,
            0,
            0,
            64,
            64,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        // A Direct3D 12 probe finds the same swap chain class as a Direct3D 11
        // one; it is used when the game has Direct3D 12 loaded anyway.
        let probe = if GetModuleHandleW(w!("d3d12.dll")).is_ok() {
            log("probing Direct3D 12");
            hook_d3d12(hwnd)
        } else {
            log("probing Direct3D 11");
            hook_d3d11(hwnd)
        };
        log("hooks ready");
        // Overlays such as Steam's may remember the probe's swap chain; it
        // crashed Hollow Knight when it was released. So the probe and its
        // window stay alive, and this thread answers the window's messages.
        let _probe = probe;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Swap chains of Direct3D 10 and 11 games. Returns the probe, to be kept.
unsafe fn hook_d3d11(hwnd: HWND) -> Option<IUnknown> {
    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC { Width: 64, Height: 64, Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() },
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        OutputWindow: hwnd,
        Windowed: true.into(),
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    };
    let mut swap_chain: Option<IDXGISwapChain> = None;
    let created = unsafe {
        D3D11CreateDeviceAndSwapChain(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut swap_chain),
            None,
            None,
            None,
        )
    };
    if created.is_ok()
        && let Some(sc) = swap_chain
    {
        unsafe { hook_swap_chain(sc.as_raw()) };
        return sc.cast().ok();
    }
    log(&format!("no Direct3D 11 probe: {created:?}"));
    None
}

/// Swap chains of Direct3D 12 games. Returns the probe, to be kept.
unsafe fn hook_d3d12(hwnd: HWND) -> Option<IUnknown> {
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        if let Err(e) = D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) {
            log(&format!("no Direct3D 12 probe: {e:?}"));
            return None;
        }
        let queue = device?.CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC::default()).ok()?;
        let factory = CreateDXGIFactory2::<IDXGIFactory2>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let sc = factory.CreateSwapChainForHwnd(&queue, hwnd, &desc, None, None).ok()?;
        hook_swap_chain(sc.as_raw());
        sc.cast().ok()
    }
}

unsafe fn hook_swap_chain(swap_chain: Unknown) {
    unsafe {
        patch(swap_chain, SWAP_CHAIN_PRESENT, present as Present as usize);
        patch(swap_chain, SWAP_CHAIN1_PRESENT1, present1 as Present1 as usize);
    }
}

/// Points a vtable slot at our hook and remembers the original.
unsafe fn patch(object: Unknown, slot: usize, hook: usize) {
    let vtable = unsafe { *(object as *const *mut usize) };
    let entry = unsafe { vtable.add(slot) };
    let mut originals = lock(&ORIGINALS);
    let current = unsafe { *entry };
    if current == hook || originals.contains_key(&(vtable as usize, slot)) {
        return;
    }
    originals.insert((vtable as usize, slot), current);
    let mut old = PAGE_PROTECTION_FLAGS::default();
    unsafe {
        if VirtualProtect(entry as *const c_void, size_of::<usize>(), PAGE_READWRITE, &mut old).is_err() {
            originals.remove(&(vtable as usize, slot));
            return;
        }
        *entry = hook;
        let _ = VirtualProtect(entry as *const c_void, size_of::<usize>(), old, &mut old);
    }
}

/// The original function behind a hooked slot of this object.
unsafe fn original(object: Unknown, slot: usize) -> Option<usize> {
    let vtable = unsafe { *(object as *const usize) };
    lock(&ORIGINALS).get(&(vtable, slot)).copied()
}

/// Limits one real present; test presents and nested calls pass straight through.
fn paced(flags: u32, present: impl FnOnce() -> HRESULT) -> HRESULT {
    if flags & DXGI_PRESENT_TEST != 0 || PRESENTING.get() {
        return present();
    }
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| log("first present"));
    PRESENTING.set(true);
    let result = framewarden_pacing::present(present);
    PRESENTING.set(false);
    result
}

unsafe extern "system" fn present(this: Unknown, sync_interval: u32, flags: u32) -> HRESULT {
    let Some(f) = (unsafe { original(this, SWAP_CHAIN_PRESENT) }) else { return E_FAIL };
    paced(flags, || unsafe { std::mem::transmute::<usize, Present>(f)(this, sync_interval, flags) })
}

unsafe extern "system" fn present1(this: Unknown, sync_interval: u32, flags: u32, params: *const c_void) -> HRESULT {
    let Some(f) = (unsafe { original(this, SWAP_CHAIN1_PRESENT1) }) else { return E_FAIL };
    paced(flags, || unsafe { std::mem::transmute::<usize, Present1>(f)(this, sync_interval, flags, params) })
}
