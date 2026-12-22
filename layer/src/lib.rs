//! Framewarden's Vulkan layer. It limits the frame rate in vkQueuePresentKHR
//! and logs every frame interval for the app's live graph; both live in the
//! framewarden_pacing crate, which also documents the files involved.
//!
//! Games that use AMD Anti-Lag (VK_AMD_anti_lag) get the limit passed to the
//! driver instead, which then waits right before the game reads input. The
//! own wait in vkQueuePresentKHR is skipped while that happens.
//!
//! On Linux it also logs when the frames really reached the screen, see
//! timing.rs.
//!
//! On Linux it is registered for every Vulkan program too, but only takes part
//! in Steam games and games started with FRAMEWARDEN=1, see auto.rs.
//!
//! On Windows the layer is registered for every Vulkan program of the user
//! (see host.rs), so it only works while its own process is in front.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex, MutexGuard};

#[cfg(unix)]
mod auto;
#[cfg(windows)]
mod host;
mod timing;

type Handle = *mut c_void;
type VkResult = i32;
type RawFn = unsafe extern "system" fn();
type VoidFn = Option<RawFn>;
type GetInstanceProcAddr = unsafe extern "system" fn(Handle, *const c_char) -> VoidFn;
type GetDeviceProcAddr = unsafe extern "system" fn(Handle, *const c_char) -> VoidFn;
type CreateInstance = unsafe extern "system" fn(*const c_void, *const c_void, *mut Handle) -> VkResult;
type DestroyInstance = unsafe extern "system" fn(Handle, *const c_void);
type CreateDevice = unsafe extern "system" fn(Handle, *const c_void, *const c_void, *mut Handle) -> VkResult;
type DestroyDevice = unsafe extern "system" fn(Handle, *const c_void);
type QueuePresent = unsafe extern "system" fn(Handle, *const c_void) -> VkResult;
type AntiLagUpdate = unsafe extern "system" fn(Handle, *const AntiLagData);

// Vulkan loader and extension constants (vulkan_core.h / vk_layer.h).
const SUCCESS: VkResult = 0; // VK_SUCCESS
const ERROR_INITIALIZATION_FAILED: VkResult = -3; // VK_ERROR_INITIALIZATION_FAILED
const STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO: i32 = 47; // VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO
const STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO: i32 = 48; // VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO
const LAYER_LINK_INFO: i32 = 0; // VK_LAYER_LINK_INFO
const LAYER_NEGOTIATE_INTERFACE_STRUCT: i32 = 1; // LAYER_NEGOTIATE_INTERFACE_STRUCT
const ANTI_LAG_MODE_ON: i32 = 1; // VK_ANTI_LAG_MODE_ON_AMD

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

/// A panic must never cross into the game, so poisoned locks are used as they are.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads the loader's dispatch-table pointer stored in the first machine word
/// of every Vulkan dispatchable handle (VkInstance, VkPhysicalDevice, VkDevice, VkQueue).
///
/// # Safety
/// `handle` must be a non-null, live Vulkan dispatchable handle.
unsafe fn dispatch_key(handle: Handle) -> usize {
    unsafe { *(handle as *const usize) }
}

/// Finds the loader's link info in a create info's pNext chain.
/// Only links that lead somewhere count.
///
/// # Safety
/// `create_info`, if non-null, must point to a valid Vulkan struct whose `pNext`
/// chain consists of properly aligned, readable `VkBaseOutStructure`-compatible nodes.
unsafe fn link_info(create_info: *const c_void, s_type: i32) -> Option<&'static mut LayerCreateInfo> {
    if create_info.is_null() {
        return None;
    }
    let mut p = unsafe { (*(create_info as *const ChainHeader)).p_next };
    while !p.is_null() {
        let info = p as *mut LayerCreateInfo;
        unsafe {
            if (*info).s_type == s_type && (*info).function == LAYER_LINK_INFO {
                return (!(*info).layer_info.is_null()).then(|| &mut *info);
            }
            p = (*p).p_next;
        }
    }
    None
}

unsafe extern "system" fn create_instance(info: *const c_void, alloc: *const c_void, out: *mut Handle) -> VkResult {
    if out.is_null() {
        return ERROR_INITIALIZATION_FAILED;
    }
    let Some(link) = (unsafe { link_info(info, STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    // Per the Vulkan loader-layer protocol, consume our link node by advancing
    // `layer_info` to `next` before delegating down the chain.
    let layer = link.layer_info as *mut InstanceLink;
    let next_gipa = unsafe { (*layer).next_get_instance_proc_addr };
    link.layer_info = unsafe { (*layer).next } as *mut c_void;

    let Some(next_create) = (unsafe { next_gipa(null_mut(), c"vkCreateInstance".as_ptr()) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    // SAFETY: `next_gipa` returned the `vkCreateInstance` entry point as a generic
    // PFN_vkVoidFunction (`RawFn`), which shares the `extern "system"` ABI with `CreateInstance`.
    let result = unsafe { transmute::<RawFn, CreateInstance>(next_create)(info, alloc, out) };
    if result == SUCCESS {
        let instance = unsafe { *out };
        let destroy = unsafe { next_gipa(instance, c"vkDestroyInstance".as_ptr()) }
            .map(|f| unsafe { transmute::<RawFn, DestroyInstance>(f) });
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
    if physical.is_null() || out.is_null() {
        return ERROR_INITIALIZATION_FAILED;
    }
    let Some(link) = (unsafe { link_info(info, STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let layer = link.layer_info as *mut DeviceLink;
    let (next_gipa, next_gdpa) = unsafe { ((*layer).next_get_instance_proc_addr, (*layer).next_get_device_proc_addr) };
    // Save our downstream link pointer: `timing::patch_device` shares this
    // `VkLayerDeviceCreateInfo` node, so if a patched create attempt fails after
    // downstream layers advance `layer_info`, we must restore it for the fallback.
    let next_layer_info = unsafe { (*layer).next } as *mut c_void;
    link.layer_info = next_layer_info;

    let instance = lock(&INSTANCES).get(&unsafe { dispatch_key(physical) }).map_or(0, |i| i.handle) as Handle;
    let Some(next_create) = (unsafe { next_gipa(instance, c"vkCreateDevice".as_ptr()) }) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let next_create = unsafe { transmute::<RawFn, CreateDevice>(next_create) };
    let enumerate = unsafe { next_gipa(instance, c"vkEnumerateDeviceExtensionProperties".as_ptr()) }
        .map(|f| unsafe { transmute::<RawFn, timing::EnumerateDeviceExtensions>(f) });
    let observe = unsafe { timing::game_times(info) };
    let timing = if observe { None } else { unsafe { timing::patch_device(physical, info, enumerate) } };
    let mut result = match &timing {
        Some(t) => unsafe { next_create(physical, (&t.info as *const timing::DeviceCreateInfo).cast(), alloc, out) },
        None => ERROR_INITIALIZATION_FAILED,
    };
    let timed = result == SUCCESS;
    if !timed {
        // Restore the loader link pointer if downstream layers advanced it during the failed patched attempt.
        link.layer_info = next_layer_info;
        result = unsafe { next_create(physical, info, alloc, out) };
    }
    if result == SUCCESS {
        let device = unsafe { *out };
        if timed || observe {
            unsafe { timing::device_created(dispatch_key(device), device, next_gdpa, observe) };
        }
        let present = unsafe { next_gdpa(device, c"vkQueuePresentKHR".as_ptr()) }.map(|f| unsafe { transmute::<RawFn, QueuePresent>(f) });
        let destroy = unsafe { next_gdpa(device, c"vkDestroyDevice".as_ptr()) }.map(|f| unsafe { transmute::<RawFn, DestroyDevice>(f) });
        let anti_lag = unsafe { next_gdpa(device, c"vkAntiLagUpdateAMD".as_ptr()) }.map(|f| unsafe { transmute::<RawFn, AntiLagUpdate>(f) });
        lock(&DEVICES).insert(unsafe { dispatch_key(device) }, DeviceData { next_gdpa, present, destroy, anti_lag });
    }
    result
}

unsafe extern "system" fn destroy_device(device: Handle, alloc: *const c_void) {
    if device.is_null() {
        return;
    }
    let data = lock(&DEVICES).remove(&unsafe { dispatch_key(device) });
    timing::device_destroyed(unsafe { dispatch_key(device) });
    if let Some(destroy) = data.and_then(|d| d.destroy) {
        unsafe { destroy(device, alloc) };
    }
}

unsafe extern "system" fn queue_present(queue: Handle, info: *const c_void) -> VkResult {
    if queue.is_null() {
        return ERROR_INITIALIZATION_FAILED;
    }
    let Some(present) = lock(&DEVICES).get(&unsafe { dispatch_key(queue) }).and_then(|d| d.present) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    #[cfg(windows)]
    if !host::wanted() {
        framewarden_pacing::pause();
        return unsafe { present(queue, info) };
    }
    framewarden_pacing::present(|| unsafe { timing::present(queue, info, present) })
}

unsafe extern "system" fn anti_lag_update(device: Handle, data: *const AntiLagData) {
    if device.is_null() {
        return;
    }
    let Some(next) = lock(&DEVICES).get(&unsafe { dispatch_key(device) }).and_then(|d| d.anti_lag) else {
        return;
    };
    let Some(mut patched) = (unsafe { data.as_ref() }).copied() else {
        return unsafe { next(device, data) };
    };
    #[cfg(windows)]
    if !host::wanted() {
        return unsafe { next(device, data) };
    }
    if patched.mode == ANTI_LAG_MODE_ON
        && let Some(fps) = framewarden_pacing::hand_to_driver(patched.max_fps)
    {
        patched.max_fps = fps;
    }
    unsafe { next(device, &patched) }
}

/// Our own entry point for a Vulkan function, if this layer intercepts it.
///
/// # Safety
/// The caller must cast the returned `PFN_vkVoidFunction` back to the exact
/// Vulkan signature matching `name`.
unsafe fn intercept(name: &[u8]) -> VoidFn {
    // SAFETY: Vulkan specifies PFN_vkVoidFunction as the type-erased carrier for
    // all `extern "system"` Vulkan entry points returned by Get{Instance,Device}ProcAddr.
    let f: RawFn = unsafe {
        match name {
            b"vkGetInstanceProcAddr" => transmute::<GetInstanceProcAddr, RawFn>(get_instance_proc_addr),
            b"vkGetDeviceProcAddr" => transmute::<GetDeviceProcAddr, RawFn>(get_device_proc_addr),
            b"vkCreateInstance" => transmute::<CreateInstance, RawFn>(create_instance),
            b"vkDestroyInstance" => transmute::<DestroyInstance, RawFn>(destroy_instance),
            b"vkCreateDevice" => transmute::<CreateDevice, RawFn>(create_device),
            b"vkDestroyDevice" => transmute::<DestroyDevice, RawFn>(destroy_device),
            b"vkQueuePresentKHR" => transmute::<QueuePresent, RawFn>(queue_present),
            _ => return None,
        }
    };
    Some(f)
}

unsafe extern "system" fn get_instance_proc_addr(instance: Handle, name: *const c_char) -> VoidFn {
    if name.is_null() {
        return None;
    }
    let name_bytes = unsafe { CStr::from_ptr(name).to_bytes() };
    // Without an instance only the global functions exist.
    if instance.is_null() {
        return match name_bytes {
            b"vkGetInstanceProcAddr" | b"vkCreateInstance" => unsafe { intercept(name_bytes) },
            _ => None,
        };
    }
    if let Some(f) = unsafe { intercept(name_bytes) } {
        return Some(f);
    }
    let next_gipa = lock(&INSTANCES).get(&unsafe { dispatch_key(instance) }).map(|i| i.next_gipa)?;
    unsafe { next_gipa(instance, name) }
}

unsafe extern "system" fn get_device_proc_addr(device: Handle, name: *const c_char) -> VoidFn {
    if name.is_null() {
        return None;
    }
    let name_bytes = unsafe { CStr::from_ptr(name).to_bytes() };
    if matches!(name_bytes, b"vkGetDeviceProcAddr" | b"vkDestroyDevice") {
        return unsafe { intercept(name_bytes) };
    }
    if device.is_null() {
        return None;
    }
    let key = unsafe { dispatch_key(device) };
    let (next_gdpa, has_present) = lock(&DEVICES).get(&key).map(|d| (d.next_gdpa, d.present.is_some()))?;
    // Devices without VK_KHR_swapchain have no vkQueuePresentKHR.
    if name_bytes == b"vkQueuePresentKHR" {
        return if has_present { unsafe { intercept(name_bytes) } } else { None };
    }
    if name_bytes == b"vkCreateSwapchainKHR" && timing::patches_swapchains(key) {
        type CreateSwapchain = unsafe extern "system" fn(Handle, *const timing::SwapchainCreateInfo, *const c_void, *mut u64) -> VkResult;
        return Some(unsafe { transmute::<CreateSwapchain, RawFn>(timing::create_swapchain) });
    }
    let next = unsafe { next_gdpa(device, name) };
    if name_bytes == b"vkDestroySwapchainKHR" && next.is_some() && timing::tracks(key) {
        type DestroySwapchain = unsafe extern "system" fn(Handle, u64, *const c_void);
        return Some(unsafe { transmute::<DestroySwapchain, RawFn>(timing::destroy_swapchain) });
    }
    if name_bytes == b"vkGetPastPresentationTimingEXT" && next.is_some() && timing::observes(key) {
        type PastTiming = unsafe extern "system" fn(Handle, *const timing::PastInfo, *mut timing::PastProperties) -> VkResult;
        return Some(unsafe { transmute::<PastTiming, RawFn>(timing::past_timing) });
    }
    if name_bytes == b"vkAntiLagUpdateAMD" && next.is_some() {
        return Some(unsafe { transmute::<AntiLagUpdate, RawFn>(anti_lag_update) });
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
    // Registered for every Vulkan program on Windows, so a game with anti-cheat
    // gets the plain driver instead.
    #[cfg(windows)]
    if host::anti_cheat().is_some() {
        return ERROR_INITIALIZATION_FAILED;
    }
    #[cfg(unix)]
    if !auto::wanted() {
        return ERROR_INITIALIZATION_FAILED;
    }
    v.loader_layer_interface_version = v.loader_layer_interface_version.min(2);
    v.get_instance_proc_addr = Some(get_instance_proc_addr);
    v.get_device_proc_addr = Some(get_device_proc_addr);
    v.get_physical_device_proc_addr = null();
    SUCCESS
}

