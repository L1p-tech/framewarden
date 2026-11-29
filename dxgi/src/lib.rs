//! Framewarden's dxgi.dll for Windows games (Direct3D 10, 11 and 12). Placed
//! next to a game's executable, it is loaded instead of the system dxgi.dll,
//! passes every call on to the real one and limits the frame rate in
//! IDXGISwapChain::Present, on the game's own thread. Pacing and the frame
//! log are shared with the Vulkan layer (framewarden_pacing).
#![cfg(all(windows, target_arch = "x86_64"))]

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::transmute;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{HMODULE, TRUE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::core::{BOOL, GUID, HRESULT};

type Unknown = *mut c_void;
type QueryInterface = unsafe extern "system" fn(Unknown, *const GUID, *mut Unknown) -> HRESULT;
type Release = unsafe extern "system" fn(Unknown) -> u32;
type CreateFactory = unsafe extern "system" fn(*const GUID, *mut Unknown) -> HRESULT;
type CreateFactory2 = unsafe extern "system" fn(u32, *const GUID, *mut Unknown) -> HRESULT;
type CreateSwapChain = unsafe extern "system" fn(Unknown, Unknown, *const c_void, *mut Unknown) -> HRESULT;
type CreateSwapChainForHwnd =
    unsafe extern "system" fn(Unknown, Unknown, *mut c_void, *const c_void, *const c_void, Unknown, *mut Unknown) -> HRESULT;
type CreateSwapChainForCoreWindow =
    unsafe extern "system" fn(Unknown, Unknown, Unknown, *const c_void, Unknown, *mut Unknown) -> HRESULT;
type CreateSwapChainForComposition = unsafe extern "system" fn(Unknown, Unknown, *const c_void, Unknown, *mut Unknown) -> HRESULT;
type Present = unsafe extern "system" fn(Unknown, u32, u32) -> HRESULT;
type Present1 = unsafe extern "system" fn(Unknown, u32, u32, *const c_void) -> HRESULT;

const IID_IDXGI_FACTORY: GUID = GUID::from_u128(0x7b7166ec_21c7_44ae_b21a_c9ae321ae369);
const IID_IDXGI_FACTORY2: GUID = GUID::from_u128(0x50c83a1c_e072_4c48_87b0_3630fa36a6d0);
const IID_IDXGI_SWAP_CHAIN: GUID = GUID::from_u128(0x310d36a0_d2e7_4c0a_aa04_6a9d23b8886a);
const IID_IDXGI_SWAP_CHAIN1: GUID = GUID::from_u128(0x790a45f7_0d42_4876_983a_0a55cfe6f4aa);

/// Vtable slots, counted from IUnknown.
const FACTORY_CREATE_SWAP_CHAIN: usize = 10;
const FACTORY2_CREATE_SWAP_CHAIN_FOR_HWND: usize = 15;
const FACTORY2_CREATE_SWAP_CHAIN_FOR_CORE_WINDOW: usize = 16;
const FACTORY2_CREATE_SWAP_CHAIN_FOR_COMPOSITION: usize = 24;
const SWAP_CHAIN_PRESENT: usize = 8;
const SWAP_CHAIN1_PRESENT1: usize = 22;

/// Present only checks whether presenting would work; no frame is shown.
const DXGI_PRESENT_TEST: u32 = 1;

/// Exports of the system dxgi.dll, in the order of REAL.
const EXPORTS: [&str; 20] = [
    "ApplyCompatResolutionQuirking",
    "CompatString",
    "CompatValue",
    "CreateDXGIFactory",
    "CreateDXGIFactory1",
    "CreateDXGIFactory2",
    "DXGID3D10CreateDevice",
    "DXGID3D10CreateLayeredDevice",
    "DXGID3D10GetLayeredDeviceSize",
    "DXGID3D10RegisterLayers",
    "DXGIDeclareAdapterRemovalSupport",
    "DXGIDisableVBlankVirtualization",
    "DXGIDumpJournal",
    "DXGIGetDebugInterface1",
    "DXGIReportAdapterConfiguration",
    "PIXBeginCapture",
    "PIXEndCapture",
    "PIXGetCaptureState",
    "SetAppCompatStringPointer",
    "UpdateHMDEmulationStatus",
];
const CREATE_DXGI_FACTORY: usize = 3;
const CREATE_DXGI_FACTORY1: usize = 4;
const CREATE_DXGI_FACTORY2: usize = 5;

/// Addresses of the real functions, resolved when the DLL is loaded. The
/// pass-through exports jump straight to them.
static REAL: [AtomicUsize; 20] = [const { AtomicUsize::new(0) }; 20];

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

fn load_system_dxgi() -> HMODULE {
    let mut dir = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if len == 0 || len >= dir.len() {
        return std::ptr::null_mut();
    }
    let mut path: Vec<u16> = dir[..len].to_vec();
    path.extend("\\dxgi.dll".encode_utf16());
    path.push(0);
    unsafe { LoadLibraryW(path.as_ptr()) }
}

/// Lets the app tell this dxgi.dll apart from other mods' (see src/proxy.rs).
static MARKER: [u8; 16] = *b"FRAMEWARDEN_DXGI";

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
extern "system" fn DllMain(_module: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        std::hint::black_box(&MARKER);
        let system = load_system_dxgi();
        if system.is_null() {
            return 0;
        }
        for (slot, name) in REAL.iter().zip(EXPORTS) {
            let name = format!("{name}\0");
            let f = unsafe { GetProcAddress(system, name.as_ptr()) };
            slot.store(f.map_or(0, |f| f as usize), Ordering::Release);
        }
    }
    TRUE
}

fn real(index: usize) -> Option<usize> {
    Some(REAL[index].load(Ordering::Acquire)).filter(|f| *f != 0)
}

const E_FAIL: HRESULT = 0x80004005_u32 as HRESULT;

unsafe fn vtable_entry(object: Unknown, slot: usize) -> usize {
    unsafe { *(*(object as *const *const usize)).add(slot) }
}

/// Points a vtable slot at our hook and remembers the original. Vtables are
/// shared by every object of a class, so this covers all later objects too.
unsafe fn patch(object: Unknown, slot: usize, hook: usize) {
    let vtable = unsafe { *(object as *const *mut usize) };
    let entry = unsafe { vtable.add(slot) };
    let mut originals = lock(&ORIGINALS);
    let current = unsafe { *entry };
    if current == hook || originals.contains_key(&(vtable as usize, slot)) {
        return;
    }
    originals.insert((vtable as usize, slot), current);
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    unsafe {
        if VirtualProtect(entry as *const c_void, size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
            originals.remove(&(vtable as usize, slot));
            return;
        }
        *entry = hook;
        VirtualProtect(entry as *const c_void, size_of::<usize>(), old, &mut old);
    }
}

/// The original function behind a hooked slot of this object.
unsafe fn original(object: Unknown, slot: usize) -> Option<usize> {
    let vtable = unsafe { *(object as *const usize) };
    lock(&ORIGINALS).get(&(vtable, slot)).copied()
}

/// Runs `f` with the object queried for another interface, if it has it.
unsafe fn with_interface(object: Unknown, iid: &GUID, f: impl FnOnce(Unknown)) {
    let query: QueryInterface = unsafe { transmute(vtable_entry(object, 0)) };
    let mut other: Unknown = std::ptr::null_mut();
    if unsafe { query(object, iid, &mut other) } < 0 || other.is_null() {
        return;
    }
    f(other);
    let release: Release = unsafe { transmute(vtable_entry(other, 2)) };
    unsafe { release(other) };
}

unsafe fn hook_factory(factory: Unknown) {
    unsafe {
        with_interface(factory, &IID_IDXGI_FACTORY, |f| {
            patch(f, FACTORY_CREATE_SWAP_CHAIN, create_swap_chain as CreateSwapChain as usize)
        });
        with_interface(factory, &IID_IDXGI_FACTORY2, |f| {
            patch(f, FACTORY2_CREATE_SWAP_CHAIN_FOR_HWND, create_swap_chain_for_hwnd as CreateSwapChainForHwnd as usize);
            patch(f, FACTORY2_CREATE_SWAP_CHAIN_FOR_CORE_WINDOW, create_swap_chain_for_core_window as CreateSwapChainForCoreWindow as usize);
            patch(f, FACTORY2_CREATE_SWAP_CHAIN_FOR_COMPOSITION, create_swap_chain_for_composition as CreateSwapChainForComposition as usize);
        });
    }
}

unsafe fn hook_swap_chain(result: HRESULT, swap_chain: *mut Unknown) -> HRESULT {
    if result >= 0 && !swap_chain.is_null() && !unsafe { *swap_chain }.is_null() {
        let sc = unsafe { *swap_chain };
        unsafe {
            with_interface(sc, &IID_IDXGI_SWAP_CHAIN, |s| patch(s, SWAP_CHAIN_PRESENT, present as Present as usize));
            with_interface(sc, &IID_IDXGI_SWAP_CHAIN1, |s| patch(s, SWAP_CHAIN1_PRESENT1, present1 as Present1 as usize));
        }
    }
    result
}

unsafe fn hooked_factory(result: HRESULT, factory: *mut Unknown) -> HRESULT {
    if result >= 0 && !factory.is_null() && !unsafe { *factory }.is_null() {
        unsafe { hook_factory(*factory) };
    }
    result
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
unsafe extern "system" fn CreateDXGIFactory(riid: *const GUID, factory: *mut Unknown) -> HRESULT {
    let Some(f) = real(CREATE_DXGI_FACTORY) else { return E_FAIL };
    unsafe { hooked_factory(transmute::<usize, CreateFactory>(f)(riid, factory), factory) }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
unsafe extern "system" fn CreateDXGIFactory1(riid: *const GUID, factory: *mut Unknown) -> HRESULT {
    let Some(f) = real(CREATE_DXGI_FACTORY1) else { return E_FAIL };
    unsafe { hooked_factory(transmute::<usize, CreateFactory>(f)(riid, factory), factory) }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
unsafe extern "system" fn CreateDXGIFactory2(flags: u32, riid: *const GUID, factory: *mut Unknown) -> HRESULT {
    let Some(f) = real(CREATE_DXGI_FACTORY2) else { return E_FAIL };
    unsafe { hooked_factory(transmute::<usize, CreateFactory2>(f)(flags, riid, factory), factory) }
}

unsafe extern "system" fn create_swap_chain(this: Unknown, device: Unknown, desc: *const c_void, out: *mut Unknown) -> HRESULT {
    let Some(f) = (unsafe { original(this, FACTORY_CREATE_SWAP_CHAIN) }) else { return E_FAIL };
    unsafe { hook_swap_chain(transmute::<usize, CreateSwapChain>(f)(this, device, desc, out), out) }
}

unsafe extern "system" fn create_swap_chain_for_hwnd(
    this: Unknown,
    device: Unknown,
    hwnd: *mut c_void,
    desc: *const c_void,
    fullscreen: *const c_void,
    output: Unknown,
    out: *mut Unknown,
) -> HRESULT {
    let Some(f) = (unsafe { original(this, FACTORY2_CREATE_SWAP_CHAIN_FOR_HWND) }) else { return E_FAIL };
    unsafe { hook_swap_chain(transmute::<usize, CreateSwapChainForHwnd>(f)(this, device, hwnd, desc, fullscreen, output, out), out) }
}

unsafe extern "system" fn create_swap_chain_for_core_window(
    this: Unknown,
    device: Unknown,
    window: Unknown,
    desc: *const c_void,
    output: Unknown,
    out: *mut Unknown,
) -> HRESULT {
    let Some(f) = (unsafe { original(this, FACTORY2_CREATE_SWAP_CHAIN_FOR_CORE_WINDOW) }) else { return E_FAIL };
    unsafe { hook_swap_chain(transmute::<usize, CreateSwapChainForCoreWindow>(f)(this, device, window, desc, output, out), out) }
}

unsafe extern "system" fn create_swap_chain_for_composition(
    this: Unknown,
    device: Unknown,
    desc: *const c_void,
    output: Unknown,
    out: *mut Unknown,
) -> HRESULT {
    let Some(f) = (unsafe { original(this, FACTORY2_CREATE_SWAP_CHAIN_FOR_COMPOSITION) }) else { return E_FAIL };
    unsafe { hook_swap_chain(transmute::<usize, CreateSwapChainForComposition>(f)(this, device, desc, output, out), out) }
}

/// Limits one real present; test presents and nested calls pass straight through.
fn paced(flags: u32, present: impl FnOnce() -> HRESULT) -> HRESULT {
    if flags & DXGI_PRESENT_TEST != 0 || PRESENTING.get() {
        return present();
    }
    PRESENTING.set(true);
    let result = framewarden_pacing::present(present);
    PRESENTING.set(false);
    result
}

unsafe extern "system" fn present(this: Unknown, sync_interval: u32, flags: u32) -> HRESULT {
    let Some(f) = (unsafe { original(this, SWAP_CHAIN_PRESENT) }) else { return E_FAIL };
    paced(flags, || unsafe { transmute::<usize, Present>(f)(this, sync_interval, flags) })
}

unsafe extern "system" fn present1(this: Unknown, sync_interval: u32, flags: u32, params: *const c_void) -> HRESULT {
    let Some(f) = (unsafe { original(this, SWAP_CHAIN1_PRESENT1) }) else { return E_FAIL };
    paced(flags, || unsafe { transmute::<usize, Present1>(f)(this, sync_interval, flags, params) })
}

/// Exports passed through unchanged: a jump to the real function keeps every
/// argument and the return value as they are, whatever the signature.
macro_rules! pass_through {
    ($($name:ident = $index:literal),* $(,)?) => {$(
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        #[allow(non_snake_case)]
        unsafe extern "system" fn $name() {
            core::arch::naked_asm!(concat!("jmp qword ptr [rip + {real} + ", $index, " * 8]"), real = sym REAL);
        }
    )*};
}

pass_through! {
    ApplyCompatResolutionQuirking = 0,
    CompatString = 1,
    CompatValue = 2,
    DXGID3D10CreateDevice = 6,
    DXGID3D10CreateLayeredDevice = 7,
    DXGID3D10GetLayeredDeviceSize = 8,
    DXGID3D10RegisterLayers = 9,
    DXGIDeclareAdapterRemovalSupport = 10,
    DXGIDisableVBlankVirtualization = 11,
    DXGIDumpJournal = 12,
    DXGIGetDebugInterface1 = 13,
    DXGIReportAdapterConfiguration = 14,
    PIXBeginCapture = 15,
    PIXEndCapture = 16,
    PIXGetCaptureState = 17,
    SetAppCompatStringPointer = 18,
    UpdateHMDEmulationStatus = 19,
}
