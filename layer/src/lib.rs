//! Framewarden's Vulkan layer. It limits the frame rate in vkQueuePresentKHR
//! and publishes the frame intervals in /dev/shm, where the app reads them for
//! its live graph.
//!
//! Control file /dev/shm/framewarden.control, written by the app and re-read
//! a few times per second, so changes apply in the running game. After a
//! reboot empties /dev/shm, the app's persistent copy
//! $XDG_CONFIG_HOME/framewarden/limit.conf is used instead:
//!   enabled=1
//!   fps=90
//!   method=late    (late: wait after present, lowest latency;
//!                   early: wait before present, most even frame times)
//!
//! Games that use AMD Anti-Lag (VK_AMD_anti_lag) get the limit passed to the
//! driver instead, which then waits right before the game reads input. The
//! own wait in vkQueuePresentKHR is skipped while that happens.
//!
//! Shared file /dev/shm/framewarden-<pid>, little endian:
//!   0..4   magic "FWL1"
//!   4..8   u32 number of ring slots
//!   8..16  u64 frames written so far
//!   16..   ring of u32 frame intervals in nanoseconds, slot = frame % slots

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::fs::File;
use std::mem::transmute;
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{fs, thread};

type Handle = *mut c_void;
type VkResult = i32;
type VoidFn = Option<unsafe extern "system" fn()>;
type GetInstanceProcAddr = unsafe extern "system" fn(Handle, *const c_char) -> VoidFn;
type GetDeviceProcAddr = unsafe extern "system" fn(Handle, *const c_char) -> VoidFn;
type CreateInstance = unsafe extern "system" fn(*const c_void, *const c_void, *mut Handle) -> VkResult;
type DestroyInstance = unsafe extern "system" fn(Handle, *const c_void);
type CreateDevice = unsafe extern "system" fn(Handle, *const c_void, *const c_void, *mut Handle) -> VkResult;
type DestroyDevice = unsafe extern "system" fn(Handle, *const c_void);
type QueuePresent = unsafe extern "system" fn(Handle, *const c_void) -> VkResult;
type AntiLagUpdate = unsafe extern "system" fn(Handle, *const AntiLagData);

const SUCCESS: VkResult = 0;
const ERROR_INITIALIZATION_FAILED: VkResult = -3;
const STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO: i32 = 47;
const STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO: i32 = 48;
const LAYER_LINK_INFO: i32 = 0;
const LAYER_NEGOTIATE_INTERFACE_STRUCT: i32 = 1;
const ANTI_LAG_MODE_ON: i32 = 1;
/// The driver's Anti-Lag counts as in charge of the limit while the game
/// called it this recently.
const ANTI_LAG_HOLD: Duration = Duration::from_secs(1);

const CONTROL_FILE: &str = "/dev/shm/framewarden.control";
static CONTROL_BACKUP: LazyLock<Option<std::path::PathBuf>> = LazyLock::new(|| {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".config")))?;
    Some(config.join("framewarden/limit.conf"))
});
const CONTROL_POLL: Duration = Duration::from_millis(250);
/// The last part of every wait is spun instead of slept, because the kernel
/// can wake a sleeping thread late by tens of microseconds.
const SPIN: Duration = Duration::from_micros(600);

const SLOTS: u32 = 2048;
const HEADER_LEN: u64 = 16;

#[repr(C)]
struct ChainHeader {
    s_type: i32,
    p_next: *mut ChainHeader,
}

/// Shared prefix of VkLayerInstanceCreateInfo and VkLayerDeviceCreateInfo.
#[repr(C)]
struct LayerCreateInfo {
    s_type: i32,
    p_next: *mut ChainHeader,
    function: i32,
    layer_info: *mut c_void,
}

/// VkAntiLagDataAMD.
#[repr(C)]
#[derive(Clone, Copy)]
struct AntiLagData {
    s_type: i32,
    p_next: *const c_void,
    mode: i32,
    max_fps: u32,
    presentation_info: *const c_void,
}

#[repr(C)]
struct InstanceLink {
    next: *mut InstanceLink,
    next_get_instance_proc_addr: GetInstanceProcAddr,
    next_get_physical_device_proc_addr: *const c_void,
}

#[repr(C)]
struct DeviceLink {
    next: *mut DeviceLink,
    next_get_instance_proc_addr: GetInstanceProcAddr,
    next_get_device_proc_addr: GetDeviceProcAddr,
}

#[repr(C)]
pub struct NegotiateLayerInterface {
    s_type: i32,
    p_next: *mut c_void,
    loader_layer_interface_version: u32,
    get_instance_proc_addr: Option<GetInstanceProcAddr>,
    get_device_proc_addr: Option<GetDeviceProcAddr>,
    get_physical_device_proc_addr: *const c_void,
}

struct InstanceData {
    handle: usize,
    next_gipa: GetInstanceProcAddr,
    destroy: Option<DestroyInstance>,
}

struct DeviceData {
    next_gdpa: GetDeviceProcAddr,
    present: Option<QueuePresent>,
    destroy: Option<DestroyDevice>,
    anti_lag: Option<AntiLagUpdate>,
}

/// Keyed by dispatch key: the loader's dispatch table pointer at the start of
/// every dispatchable handle. Physical devices share it with their instance,
/// queues with their device.
static INSTANCES: LazyLock<Mutex<HashMap<usize, InstanceData>>> = LazyLock::new(Default::default);
static DEVICES: LazyLock<Mutex<HashMap<usize, DeviceData>>> = LazyLock::new(Default::default);
static RECORDER: LazyLock<Mutex<Option<Recorder>>> = LazyLock::new(|| Mutex::new(Recorder::open()));
static LIMITER: Mutex<Limiter> =
    Mutex::new(Limiter { fps: None, interval: None, early: false, checked: None, deadline: None, anti_lag_at: None });

/// A panic must never cross into the game, so poisoned locks are used as they are.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn dispatch_key(handle: Handle) -> usize {
    unsafe { *(handle as *const usize) }
}

/// Finds the loader's link info in a create info's pNext chain.
unsafe fn link_info(create_info: *const c_void, s_type: i32) -> Option<&'static mut LayerCreateInfo> {
    let mut p = unsafe { (*(create_info as *const ChainHeader)).p_next };
    while !p.is_null() {
        let info = p as *mut LayerCreateInfo;
        unsafe {
            if (*info).s_type == s_type && (*info).function == LAYER_LINK_INFO {
                return Some(&mut *info);
            }
            p = (*p).p_next;
        }
    }
    None
}

struct Recorder {
    file: File,
    last: Option<Instant>,
    frames: u64,
}

impl Recorder {
    fn open() -> Option<Recorder> {
        let file = File::create(format!("/dev/shm/framewarden-{}", std::process::id())).ok()?;
        file.set_len(HEADER_LEN + SLOTS as u64 * 4).ok()?;
        let mut header = [0u8; HEADER_LEN as usize];
        header[..4].copy_from_slice(b"FWL1");
        header[4..8].copy_from_slice(&SLOTS.to_le_bytes());
        file.write_at(&header, 0).ok()?;
        Some(Recorder { file, last: None, frames: 0 })
    }

    fn frame(&mut self) {
        let now = Instant::now();
        let Some(last) = self.last.replace(now) else { return };
        let nanos = u32::try_from((now - last).as_nanos()).unwrap_or(u32::MAX);
        let slot = self.frames % SLOTS as u64;
        let _ = self.file.write_at(&nanos.to_le_bytes(), HEADER_LEN + slot * 4);
        self.frames += 1;
        let _ = self.file.write_at(&self.frames.to_le_bytes(), 8);
    }
}

struct Limiter {
    fps: Option<u32>,
    interval: Option<Duration>,
    early: bool,
    checked: Option<Instant>,
    deadline: Option<Instant>,
    /// Last time the game's Anti-Lag call took over the limit.
    anti_lag_at: Option<Instant>,
}

impl Limiter {
    fn refresh(&mut self) {
        if self.checked.is_some_and(|t| t.elapsed() < CONTROL_POLL) {
            return;
        }
        self.checked = Some(Instant::now());
        let (mut enabled, mut fps, mut early) = (false, 0.0_f64, false);
        let control = fs::read_to_string(CONTROL_FILE)
            .or_else(|e| CONTROL_BACKUP.as_ref().map_or(Err(e), fs::read_to_string))
            .unwrap_or_default();
        for line in control.lines() {
            match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("enabled", v)) => enabled = v == "1",
                Some(("fps", v)) => fps = v.parse().unwrap_or(0.0),
                Some(("method", v)) => early = v == "early",
                _ => {}
            }
        }
        self.fps = (enabled && fps >= 1.0).then(|| fps.round() as u32);
        self.interval = self.fps.map(|_| Duration::from_secs_f64(1.0 / fps));
        self.early = early;
    }

    fn driver_limits(&self) -> bool {
        self.anti_lag_at.is_some_and(|t| t.elapsed() < ANTI_LAG_HOLD)
    }

    /// Waits until one interval after the previous deadline. A frame that came
    /// in late starts a new schedule instead of rushing the next frames.
    fn wait(&mut self) {
        let Some(interval) = self.interval else {
            self.deadline = None;
            return;
        };
        let now = Instant::now();
        let deadline = match self.deadline {
            Some(prev) if prev + interval >= now => prev + interval,
            _ => now,
        };
        if let Some(sleep) = (deadline - now).checked_sub(SPIN) {
            thread::sleep(sleep);
        }
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
        self.deadline = Some(deadline);
    }
}

unsafe extern "system" fn create_instance(info: *const c_void, alloc: *const c_void, out: *mut Handle) -> VkResult {
    let Some(link) = (unsafe { link_info(info, STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let layer = link.layer_info as *mut InstanceLink;
    let next_gipa = unsafe { (*layer).next_get_instance_proc_addr };
    link.layer_info = unsafe { (*layer).next } as *mut c_void;

    let Some(next_create) = (unsafe { next_gipa(null_mut(), c"vkCreateInstance".as_ptr()) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let result = unsafe { transmute::<_, CreateInstance>(next_create)(info, alloc, out) };
    if result == SUCCESS {
        let instance = unsafe { *out };
        let destroy = unsafe { next_gipa(instance, c"vkDestroyInstance".as_ptr()) }
            .map(|f| unsafe { transmute::<_, DestroyInstance>(f) });
        lock(&INSTANCES).insert(
            unsafe { dispatch_key(instance) },
            InstanceData { handle: instance as usize, next_gipa, destroy },
        );
    }
    result
}

unsafe extern "system" fn destroy_instance(instance: Handle, alloc: *const c_void) {
    if instance.is_null() {
        return;
    }
    let data = lock(&INSTANCES).remove(&unsafe { dispatch_key(instance) });
    if let Some(destroy) = data.and_then(|d| d.destroy) {
        unsafe { destroy(instance, alloc) };
    }
}

unsafe extern "system" fn create_device(physical: Handle, info: *const c_void, alloc: *const c_void, out: *mut Handle) -> VkResult {
    let Some(link) = (unsafe { link_info(info, STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let layer = link.layer_info as *mut DeviceLink;
    let (next_gipa, next_gdpa) = unsafe { ((*layer).next_get_instance_proc_addr, (*layer).next_get_device_proc_addr) };
    link.layer_info = unsafe { (*layer).next } as *mut c_void;

    let instance = lock(&INSTANCES).get(&unsafe { dispatch_key(physical) }).map_or(0, |i| i.handle) as Handle;
    let Some(next_create) = (unsafe { next_gipa(instance, c"vkCreateDevice".as_ptr()) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let result = unsafe { transmute::<_, CreateDevice>(next_create)(physical, info, alloc, out) };
    if result == SUCCESS {
        let device = unsafe { *out };
        let present = unsafe { next_gdpa(device, c"vkQueuePresentKHR".as_ptr()) }.map(|f| unsafe { transmute::<_, QueuePresent>(f) });
        let destroy = unsafe { next_gdpa(device, c"vkDestroyDevice".as_ptr()) }.map(|f| unsafe { transmute::<_, DestroyDevice>(f) });
        let anti_lag = unsafe { next_gdpa(device, c"vkAntiLagUpdateAMD".as_ptr()) }.map(|f| unsafe { transmute::<_, AntiLagUpdate>(f) });
        lock(&DEVICES).insert(unsafe { dispatch_key(device) }, DeviceData { next_gdpa, present, destroy, anti_lag });
    }
    result
}

unsafe extern "system" fn destroy_device(device: Handle, alloc: *const c_void) {
    if device.is_null() {
        return;
    }
    let data = lock(&DEVICES).remove(&unsafe { dispatch_key(device) });
    if let Some(destroy) = data.and_then(|d| d.destroy) {
        unsafe { destroy(device, alloc) };
    }
}

unsafe extern "system" fn queue_present(queue: Handle, info: *const c_void) -> VkResult {
    let Some(present) = lock(&DEVICES).get(&unsafe { dispatch_key(queue) }).and_then(|d| d.present) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let (early, driver_limits) = {
        let mut limiter = lock(&LIMITER);
        limiter.refresh();
        let driver_limits = limiter.driver_limits();
        if limiter.early && !driver_limits {
            limiter.wait();
        }
        (limiter.early, driver_limits)
    };
    if let Some(recorder) = lock(&RECORDER).as_mut() {
        recorder.frame();
    }
    let result = unsafe { present(queue, info) };
    if !early && !driver_limits {
        lock(&LIMITER).wait();
    }
    result
}

/// The frame rate the driver's Anti-Lag should hold: ours while the limiter is
/// on and the game turned Anti-Lag on, otherwise what the game asked for.
fn anti_lag_fps(mode: i32, game_fps: u32, limit: Option<u32>) -> Option<u32> {
    if mode != ANTI_LAG_MODE_ON {
        return None;
    }
    limit.map(|fps| if game_fps == 0 { fps } else { fps.min(game_fps) })
}

unsafe extern "system" fn anti_lag_update(device: Handle, data: *const AntiLagData) {
    let Some(next) = lock(&DEVICES).get(&unsafe { dispatch_key(device) }).and_then(|d| d.anti_lag) else {
        return;
    };
    let Some(mut patched) = (unsafe { data.as_ref() }).copied() else {
        return unsafe { next(device, data) };
    };
    let mut limiter = lock(&LIMITER);
    limiter.refresh();
    if let Some(fps) = anti_lag_fps(patched.mode, patched.max_fps, limiter.fps) {
        patched.max_fps = fps;
        limiter.anti_lag_at = Some(Instant::now());
        limiter.deadline = None;
    }
    drop(limiter);
    unsafe { next(device, &patched) }
}

/// Our own entry point for a Vulkan function, if this layer intercepts it.
unsafe fn intercept(name: *const c_char) -> VoidFn {
    let f: unsafe extern "system" fn() = unsafe {
        match CStr::from_ptr(name).to_bytes() {
            b"vkGetInstanceProcAddr" => transmute(get_instance_proc_addr as GetInstanceProcAddr),
            b"vkGetDeviceProcAddr" => transmute(get_device_proc_addr as GetDeviceProcAddr),
            b"vkCreateInstance" => transmute(create_instance as CreateInstance),
            b"vkDestroyInstance" => transmute(destroy_instance as DestroyInstance),
            b"vkCreateDevice" => transmute(create_device as CreateDevice),
            b"vkDestroyDevice" => transmute(destroy_device as DestroyDevice),
            b"vkQueuePresentKHR" => transmute(queue_present as QueuePresent),
            _ => return None,
        }
    };
    Some(f)
}

unsafe extern "system" fn get_instance_proc_addr(instance: Handle, name: *const c_char) -> VoidFn {
    if let Some(f) = unsafe { intercept(name) } {
        return Some(f);
    }
    if instance.is_null() {
        return None;
    }
    let next_gipa = lock(&INSTANCES).get(&unsafe { dispatch_key(instance) }).map(|i| i.next_gipa)?;
    unsafe { next_gipa(instance, name) }
}

unsafe extern "system" fn get_device_proc_addr(device: Handle, name: *const c_char) -> VoidFn {
    let name_bytes = unsafe { CStr::from_ptr(name).to_bytes() };
    if matches!(name_bytes, b"vkGetDeviceProcAddr" | b"vkDestroyDevice" | b"vkQueuePresentKHR") {
        return unsafe { intercept(name) };
    }
    if device.is_null() {
        return None;
    }
    let next_gdpa = lock(&DEVICES).get(&unsafe { dispatch_key(device) }).map(|d| d.next_gdpa)?;
    let next = unsafe { next_gdpa(device, name) };
    if name_bytes == b"vkAntiLagUpdateAMD" && next.is_some() {
        return Some(unsafe { transmute::<AntiLagUpdate, unsafe extern "system" fn()>(anti_lag_update) });
    }
    next
}

/// Entry point the Vulkan loader calls first (loader-layer interface v2).
///
/// # Safety
/// Called by the Vulkan loader with a valid negotiation struct.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "system" fn vkNegotiateLoaderLayerInterfaceVersion(v: *mut NegotiateLayerInterface) -> VkResult {
    let Some(v) = (unsafe { v.as_mut() }) else { return ERROR_INITIALIZATION_FAILED };
    if v.s_type != LAYER_NEGOTIATE_INTERFACE_STRUCT {
        return ERROR_INITIALIZATION_FAILED;
    }
    v.loader_layer_interface_version = v.loader_layer_interface_version.min(2);
    v.get_instance_proc_addr = Some(get_instance_proc_addr);
    v.get_device_proc_addr = Some(get_device_proc_addr);
    v.get_physical_device_proc_addr = null();
    SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{ANTI_LAG_MODE_ON, anti_lag_fps};

    #[test]
    fn anti_lag_takes_the_limit_only_when_on() {
        assert_eq!(anti_lag_fps(ANTI_LAG_MODE_ON, 0, Some(90)), Some(90));
        assert_eq!(anti_lag_fps(ANTI_LAG_MODE_ON, 60, Some(90)), Some(60));
        assert_eq!(anti_lag_fps(ANTI_LAG_MODE_ON, 0, None), None);
        assert_eq!(anti_lag_fps(0, 0, Some(90)), None);
        assert_eq!(anti_lag_fps(2, 0, Some(90)), None);
    }
}
