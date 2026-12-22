//! When frames really reach the screen (Linux, VK_EXT_present_timing).
//!
//! The limiter paces the game's present calls, but the compositor and the
//! display decide when a frame is shown: without VRR at a limit that does not
//! divide the refresh rate, frames that leave the game evenly reach the screen
//! one or two refreshes apart. The layer asks the driver for that time and
//! logs the interval between frames on screen next to the present intervals.
//!
//! Games that use present timing themselves (DXVK and VKD3D-Proton do) keep
//! it to themselves: the layer only reads along when they fetch the reports.
//! Otherwise the layer turns it on for the device and the swapchains.
//! FRAMEWARDEN_PRESENT_TIMING=0 turns it off.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{LazyLock, Mutex};

use crate::{ERROR_INITIALIZATION_FAILED, GetDeviceProcAddr, Handle, QueuePresent, SUCCESS, VkResult, dispatch_key, lock};

pub type EnumerateDeviceExtensions = unsafe extern "system" fn(Handle, *const c_char, *mut u32, *mut ExtensionProperties) -> VkResult;
type CreateSwapchain = unsafe extern "system" fn(Handle, *const SwapchainCreateInfo, *const c_void, *mut u64) -> VkResult;
type DestroySwapchain = unsafe extern "system" fn(Handle, u64, *const c_void);
type SetQueueSize = unsafe extern "system" fn(Handle, u64, u32) -> VkResult;
type GetTimeDomains = unsafe extern "system" fn(Handle, u64, *mut TimeDomainProperties, *mut u64) -> VkResult;
type GetPastTiming = unsafe extern "system" fn(Handle, *const PastInfo, *mut PastProperties) -> VkResult;

const TIMING_EXT: &CStr = c"VK_EXT_present_timing";
const ID2_EXT: &CStr = c"VK_KHR_present_id2";

// VkStructureType values from vulkan_core.h:
// VK_EXT_present_timing (extension #209: 1000208000..1000208007)
const ST_TIMING_FEATURES: i32 = 1000208000; // VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_TIMING_FEATURES_EXT
const ST_TIME_DOMAIN_PROPERTIES: i32 = 1000208002; // VK_STRUCTURE_TYPE_SWAPCHAIN_TIME_DOMAIN_PROPERTIES_EXT
const ST_PRESENT_TIMINGS_INFO: i32 = 1000208003; // VK_STRUCTURE_TYPE_PRESENT_TIMINGS_INFO_EXT
const ST_PRESENT_TIMING_INFO: i32 = 1000208004; // VK_STRUCTURE_TYPE_PRESENT_TIMING_INFO_EXT
const ST_PAST_INFO: i32 = 1000208005; // VK_STRUCTURE_TYPE_PAST_PRESENTATION_TIMING_INFO_EXT
const ST_PAST_PROPERTIES: i32 = 1000208006; // VK_STRUCTURE_TYPE_PAST_PRESENTATION_TIMING_PROPERTIES_EXT
const ST_PAST: i32 = 1000208007; // VK_STRUCTURE_TYPE_PAST_PRESENTATION_TIMING_EXT
// VK_KHR_present_id (#295) & VK_KHR_present_id2 (#480)
const ST_PRESENT_ID: i32 = 1000294000; // VK_STRUCTURE_TYPE_PRESENT_ID_KHR
const ST_PRESENT_ID2: i32 = 1000479001; // VK_STRUCTURE_TYPE_PRESENT_ID_2_KHR
const ST_ID2_FEATURES: i32 = 1000479002; // VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_2_FEATURES_KHR

// VkSwapchainCreateFlagBitsKHR bits needed to enable present timing reports.
const SWAPCHAIN_PRESENT_ID_2: u32 = 0x40; // VK_SWAPCHAIN_CREATE_PRESENT_ID_2_BIT_KHR
const SWAPCHAIN_PRESENT_TIMING: u32 = 0x200; // VK_SWAPCHAIN_CREATE_PRESENT_TIMING_BIT_KHR

// VkPresentStageFlagBitsEXT bits reported in VkPastPresentationTimingEXT.
const STAGE_QUEUE_OPERATIONS_END: u32 = 1; // VK_PRESENT_STAGE_QUEUE_OPERATIONS_END_BIT_EXT
const STAGE_REQUEST_DEQUEUED: u32 = 2; // VK_PRESENT_STAGE_REQUEST_DEQUEUED_BIT_EXT
const STAGE_FIRST_PIXEL_OUT: u32 = 4; // VK_PRESENT_STAGE_IMAGE_FIRST_PIXEL_OUT_BIT_EXT
const STAGE_FIRST_PIXEL_VISIBLE: u32 = 8; // VK_PRESENT_STAGE_IMAGE_FIRST_PIXEL_VISIBLE_BIT_EXT
/// Stages that tell when the frame left for the screen, best first. Under
/// Xwayland only the moment the compositor takes the frame is reported.
const SHOWN_STAGES: [u32; 3] = [STAGE_FIRST_PIXEL_OUT, STAGE_FIRST_PIXEL_VISIBLE, STAGE_REQUEST_DEQUEUED];
const TIME_DOMAIN_CLOCK_MONOTONIC: i32 = 1; // VK_TIME_DOMAIN_CLOCK_MONOTONIC_KHR
/// Reports the driver keeps per swapchain before presents fail.
const QUEUE_SIZE: u32 = 64;
/// Presents without timing requests while this many reports are still out,
/// e.g. while the window is hidden and the compositor shows nothing.
const MAX_OUTSTANDING: u32 = 48;
/// Batch size when draining completed reports via vkGetPastPresentationTimingEXT.
const REPORTS: usize = 16;

#[repr(C)]
pub struct ExtensionProperties {
    name: [c_char; 256],
    spec_version: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DeviceCreateInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    queue_info_count: u32,
    queue_infos: *const c_void,
    layer_count: u32,
    layers: *const *const c_char,
    extension_count: u32,
    extensions: *const *const c_char,
    features: *const c_void,
}

#[repr(C)]
pub struct TimingFeatures {
    s_type: i32,
    p_next: *mut c_void,
    present_timing: u32,
    present_at_absolute_time: u32,
    present_at_relative_time: u32,
}

#[repr(C)]
pub struct Id2Features {
    s_type: i32,
    p_next: *mut c_void,
    present_id2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SwapchainCreateInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    surface: u64,
    min_image_count: u32,
    image_format: i32,
    image_color_space: i32,
    image_extent: [u32; 2],
    image_array_layers: u32,
    image_usage: u32,
    image_sharing_mode: i32,
    queue_family_index_count: u32,
    queue_family_indices: *const u32,
    pre_transform: i32,
    composite_alpha: i32,
    present_mode: i32,
    clipped: u32,
    old_swapchain: u64,
}

#[repr(C)]
struct TimeDomainProperties {
    s_type: i32,
    p_next: *mut c_void,
    count: u32,
    domains: *mut i32,
    ids: *mut u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PresentInfo {
    s_type: i32,
    p_next: *const c_void,
    wait_count: u32,
    waits: *const u64,
    swapchain_count: u32,
    swapchains: *const u64,
    image_indices: *const u32,
    results: *mut i32,
}

/// VkPresentIdKHR and VkPresentId2KHR share this layout.
#[repr(C)]
struct PresentIds {
    s_type: i32,
    p_next: *const c_void,
    count: u32,
    ids: *const u64,
}

#[repr(C)]
struct PresentTimingInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    target_time: u64,
    time_domain_id: u64,
    stage_queries: u32,
    target_stage: u32,
}

#[repr(C)]
struct PresentTimingsInfo {
    s_type: i32,
    p_next: *const c_void,
    count: u32,
    infos: *const PresentTimingInfo,
}

#[repr(C)]
pub struct PastInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    swapchain: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StageTime {
    stage: u32,
    time: u64,
}

#[repr(C)]
pub struct PastTiming {
    s_type: i32,
    p_next: *mut c_void,
    present_id: u64,
    target_time: u64,
    stage_count: u32,
    stages: *mut StageTime,
    time_domain: i32,
    time_domain_id: u64,
    complete: u32,
}

#[repr(C)]
pub struct PastProperties {
    s_type: i32,
    p_next: *mut c_void,
    timing_counter: u64,
    domains_counter: u64,
    count: u32,
    timings: *mut PastTiming,
}

struct Device {
    handle: usize,
    /// The game uses present timing itself and the layer only reads along.
    observed: bool,
    create_swapchain: Option<CreateSwapchain>,
    destroy_swapchain: Option<DestroySwapchain>,
    set_queue_size: Option<SetQueueSize>,
    time_domains: Option<GetTimeDomains>,
    past_timing: Option<GetPastTiming>,
}

#[derive(Default)]
struct Swapchain {
    device_key: usize,
    /// Set for swapchains the layer created with present timing.
    time_domain_id: Option<u64>,
    next_id: u64,
    outstanding: u32,
    /// Present id, stage and time of the newest frame seen on screen.
    last: Option<(u64, u32, u64)>,
}

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| cfg!(target_os = "linux") && std::env::var_os("FRAMEWARDEN_PRESENT_TIMING").is_none_or(|v| v != "0"));
static DEVICES: LazyLock<Mutex<HashMap<usize, Device>>> = LazyLock::new(Default::default);
static SWAPCHAINS: LazyLock<Mutex<HashMap<u64, Swapchain>>> = LazyLock::new(Default::default);

/// Converts a nullable Vulkan `(ptr, count)` pair into a Rust slice.
///
/// # Safety
/// If `ptr` is non-null and `len > 0`, `ptr` must point to `len` properly aligned,
/// initialized `T` values that remain valid for `'a`.
unsafe fn slice<'a, T>(ptr: *const T, len: u32) -> &'a [T] {
    if ptr.is_null() || len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(ptr, len as usize) } }
}

/// The struct of this type in a pNext chain, or null.
///
/// # Safety
/// Every node reachable from `p` must begin with a valid `(VkStructureType, *const c_void)` header.
unsafe fn find(mut p: *const c_void, s_type: i32) -> *const c_void {
    while !p.is_null() {
        let header = p as *const PresentIds;
        if unsafe { (*header).s_type } == s_type {
            return p;
        }
        p = unsafe { (*header).p_next };
    }
    std::ptr::null()
}

/// Whether the game turns present timing on itself, so the layer only reads along.
pub unsafe fn game_times(info: *const c_void) -> bool {
    if !*ENABLED || info.is_null() {
        return false;
    }
    let features = unsafe { find((*(info as *const DeviceCreateInfo)).p_next, ST_TIMING_FEATURES) } as *const TimingFeatures;
    !features.is_null() && unsafe { (*features).present_timing } != 0
}

/// A device create info with present timing and present id 2 turned on.
///
/// Ownership invariant: `info.extensions` points into `_extensions` and
/// `info.p_next` points to `*_timing` (which may chain into `*_id2`). Because
/// heap allocations of `Vec` and `Box` have stable addresses even if
/// `PatchedDevice` is moved, the pointers stay valid as long as this struct is
/// alive and none of the backing fields are mutated.
pub struct PatchedDevice {
    pub info: DeviceCreateInfo,
    _extensions: Vec<*const c_char>,
    _timing: Box<TimingFeatures>,
    _id2: Box<Id2Features>,
}

unsafe fn supported(physical: Handle, enumerate: EnumerateDeviceExtensions) -> bool {
    let mut count = 0;
    if unsafe { enumerate(physical, std::ptr::null(), &mut count, std::ptr::null_mut()) } != SUCCESS {
        return false;
    }
    let mut props: Vec<ExtensionProperties> = (0..count).map(|_| ExtensionProperties { name: [0; 256], spec_version: 0 }).collect();
    if unsafe { enumerate(physical, std::ptr::null(), &mut count, props.as_mut_ptr()) } < 0 {
        return false;
    }
    let names: Vec<&CStr> = props[..count as usize].iter().map(|p| unsafe { CStr::from_ptr(p.name.as_ptr()) }).collect();
    names.contains(&TIMING_EXT) && names.contains(&ID2_EXT)
}

pub unsafe fn patch_device(physical: Handle, info: *const c_void, enumerate: Option<EnumerateDeviceExtensions>) -> Option<PatchedDevice> {
    if !*ENABLED || info.is_null() || !enumerate.is_some_and(|e| unsafe { supported(physical, e) }) {
        return None;
    }
    let original = unsafe { *(info as *const DeviceCreateInfo) };
    let games_id2 = unsafe { find(original.p_next, ST_ID2_FEATURES) } as *const Id2Features;
    if unsafe { !find(original.p_next, ST_TIMING_FEATURES).is_null() } || (!games_id2.is_null() && unsafe { (*games_id2).present_id2 } == 0) {
        return None;
    }
    let mut extensions = unsafe { slice(original.extensions, original.extension_count) }.to_vec();
    for name in [TIMING_EXT, ID2_EXT] {
        if !extensions.iter().any(|&e| unsafe { CStr::from_ptr(e) } == name) {
            extensions.push(name.as_ptr());
        }
    }
    // Box both feature structs so their heap addresses remain valid after returning `PatchedDevice`.
    let mut id2 = Box::new(Id2Features { s_type: ST_ID2_FEATURES, p_next: original.p_next as *mut c_void, present_id2: 1 });
    let timing = Box::new(TimingFeatures {
        s_type: ST_TIMING_FEATURES,
        p_next: if games_id2.is_null() { &mut *id2 as *mut Id2Features as *mut c_void } else { original.p_next as *mut c_void },
        present_timing: 1,
        present_at_absolute_time: 0,
        present_at_relative_time: 0,
    });
    let mut patched = original;
    patched.p_next = &*timing as *const TimingFeatures as *const c_void;
    patched.extensions = extensions.as_ptr();
    patched.extension_count = extensions.len() as u32;
    Some(PatchedDevice { info: patched, _extensions: extensions, _timing: timing, _id2: id2 })
}

pub unsafe fn device_created(key: usize, device: Handle, gdpa: GetDeviceProcAddr, observed: bool) {
    type RawFn = unsafe extern "system" fn();
    let get = |name: &CStr| unsafe { gdpa(device, name.as_ptr()) };
    let data = unsafe {
        Device {
            handle: device as usize,
            observed,
            create_swapchain: get(c"vkCreateSwapchainKHR").map(|f| std::mem::transmute::<RawFn, CreateSwapchain>(f)),
            destroy_swapchain: get(c"vkDestroySwapchainKHR").map(|f| std::mem::transmute::<RawFn, DestroySwapchain>(f)),
            set_queue_size: get(c"vkSetSwapchainPresentTimingQueueSizeEXT").map(|f| std::mem::transmute::<RawFn, SetQueueSize>(f)),
            time_domains: get(c"vkGetSwapchainTimeDomainPropertiesEXT").map(|f| std::mem::transmute::<RawFn, GetTimeDomains>(f)),
            past_timing: get(c"vkGetPastPresentationTimingEXT").map(|f| std::mem::transmute::<RawFn, GetPastTiming>(f)),
        }
    };
    lock(&DEVICES).insert(key, data);
}

pub fn device_destroyed(key: usize) {
    if *ENABLED {
        lock(&DEVICES).remove(&key);
        lock(&SWAPCHAINS).retain(|_, s| s.device_key != key);
    }
}

/// Whether the layer tracks timing state for this device's swapchains.
pub fn tracks(key: usize) -> bool {
    *ENABLED && lock(&DEVICES).contains_key(&key)
}

/// Whether the layer creates this device's swapchains with present timing.
pub fn patches_swapchains(key: usize) -> bool {
    *ENABLED && lock(&DEVICES).get(&key).is_some_and(|d| !d.observed)
}

/// Whether the layer reads along when the game fetches its timing reports.
pub fn observes(key: usize) -> bool {
    *ENABLED && lock(&DEVICES).get(&key).is_some_and(|d| d.observed)
}

/// The time domain the reports should use: the monotonic clock if offered.
unsafe fn time_domain(device: Handle, swapchain: u64, f: GetTimeDomains) -> u64 {
    let mut props = TimeDomainProperties { s_type: ST_TIME_DOMAIN_PROPERTIES, p_next: std::ptr::null_mut(), count: 0, domains: std::ptr::null_mut(), ids: std::ptr::null_mut() };
    let mut counter = 0;
    if unsafe { f(device, swapchain, &mut props, &mut counter) } < 0 || props.count == 0 {
        return 0;
    }
    let mut domains = vec![0i32; props.count as usize];
    let mut ids = vec![0u64; props.count as usize];
    props.domains = domains.as_mut_ptr();
    props.ids = ids.as_mut_ptr();
    if unsafe { f(device, swapchain, &mut props, &mut counter) } < 0 {
        return 0;
    }
    let n = (props.count as usize).min(domains.len());
    domains[..n].iter().position(|&d| d == TIME_DOMAIN_CLOCK_MONOTONIC).map_or(ids[0], |i| ids[i])
}

pub unsafe extern "system" fn create_swapchain(device: Handle, info: *const SwapchainCreateInfo, alloc: *const c_void, out: *mut u64) -> VkResult {
    if device.is_null() || info.is_null() || out.is_null() {
        return ERROR_INITIALIZATION_FAILED;
    }
    let key = unsafe { dispatch_key(device) };
    let (create, set_queue_size, time_domains) = match lock(&DEVICES).get(&key) {
        Some(d) => (d.create_swapchain, d.set_queue_size, d.time_domains),
        None => return ERROR_INITIALIZATION_FAILED,
    };
    let Some(create) = create else { return ERROR_INITIALIZATION_FAILED };
    let (Some(set_queue_size), Some(time_domains)) = (set_queue_size, time_domains) else {
        let result = unsafe { create(device, info, alloc, out) };
        if result == SUCCESS {
            lock(&SWAPCHAINS).remove(&unsafe { *out });
        }
        return result;
    };
    let mut patched = unsafe { *info };
    patched.flags |= SWAPCHAIN_PRESENT_ID_2 | SWAPCHAIN_PRESENT_TIMING;
    if unsafe { create(device, &patched, alloc, out) } != SUCCESS {
        let result = unsafe { create(device, info, alloc, out) };
        if result == SUCCESS {
            // Clear any stale entry if the driver reused a previously destroyed handle.
            lock(&SWAPCHAINS).remove(&unsafe { *out });
        }
        return result;
    }
    let swapchain = unsafe { *out };
    let mut state = Swapchain { device_key: key, next_id: 1, ..Default::default() };
    if unsafe { set_queue_size(device, swapchain, QUEUE_SIZE) } == SUCCESS {
        state.time_domain_id = Some(unsafe { time_domain(device, swapchain, time_domains) });
    }
    lock(&SWAPCHAINS).insert(swapchain, state);
    SUCCESS
}

pub unsafe extern "system" fn destroy_swapchain(device: Handle, swapchain: u64, alloc: *const c_void) {
    if device.is_null() {
        return;
    }
    lock(&SWAPCHAINS).remove(&swapchain);
    let destroy = lock(&DEVICES).get(&unsafe { dispatch_key(device) }).and_then(|d| d.destroy_swapchain);
    if let Some(destroy) = destroy {
        unsafe { destroy(device, swapchain, alloc) };
    }
}

/// Presents with timing requests added for swapchains the layer created, then
/// collects the reports that came back.
pub unsafe fn present(queue: Handle, info: *const c_void, next: QueuePresent) -> VkResult {
    if !*ENABLED || queue.is_null() || info.is_null() {
        return unsafe { next(queue, info) };
    }
    let key = unsafe { dispatch_key(queue) };
    let (device, past_timing, observed) = match lock(&DEVICES).get(&key) {
        Some(d) => (d.handle as Handle, d.past_timing, d.observed),
        None => return unsafe { next(queue, info) },
    };
    let original = unsafe { *(info as *const PresentInfo) };
    let swapchains = unsafe { slice(original.swapchains, original.swapchain_count) };
    let mut table = lock(&SWAPCHAINS);
    let ours = !observed
        && !swapchains.is_empty()
        && swapchains.iter().all(|s| table.get(s).is_some_and(|s| s.time_domain_id.is_some() && s.outstanding < MAX_OUTSTANDING))
        && unsafe { find(original.p_next, ST_PRESENT_TIMINGS_INFO).is_null() };
    let Some(past_timing) = past_timing.filter(|_| ours) else {
        drop(table);
        return unsafe { next(queue, info) };
    };
    let given = unsafe { [ST_PRESENT_ID2, ST_PRESENT_ID].into_iter().map(|t| find(original.p_next, t)).find(|p| !p.is_null()) };
    let ids: Vec<u64> = match given {
        Some(p) => {
            let given_ids = unsafe { &*(p as *const PresentIds) };
            let slice = unsafe { slice(given_ids.ids, given_ids.count) };
            if slice.len() != swapchains.len() || slice.contains(&0) {
                drop(table);
                return unsafe { next(queue, info) };
            }
            slice.to_vec()
        }
        None => swapchains.iter().map(|s| table.get(s).map_or(0, |s| s.next_id)).collect(),
    };
    let infos: Vec<PresentTimingInfo> = swapchains
        .iter()
        .zip(&ids)
        .map(|(s, &id)| {
            let state = table.get_mut(s).expect("checked above");
            state.next_id = state.next_id.max(id.saturating_add(1));
            state.outstanding += 1;
            PresentTimingInfo {
                s_type: ST_PRESENT_TIMING_INFO,
                p_next: std::ptr::null(),
                flags: 0,
                target_time: 0,
                time_domain_id: state.time_domain_id.unwrap_or(0),
                stage_queries: STAGE_QUEUE_OPERATIONS_END | STAGE_REQUEST_DEQUEUED | STAGE_FIRST_PIXEL_OUT | STAGE_FIRST_PIXEL_VISIBLE,
                target_stage: 0,
            }
        })
        .collect();
    drop(table);
    // SAFETY: `ids`, `infos`, `id2`, and `timings` all live on the stack for the
    // entire synchronous `next(queue, ...)` call; Vulkan drivers do not retain
    // pointers into `VkPresentInfoKHR` after `vkQueuePresentKHR` returns.
    let id2 = PresentIds { s_type: ST_PRESENT_ID2, p_next: original.p_next, count: original.swapchain_count, ids: ids.as_ptr() };
    let timings = PresentTimingsInfo {
        s_type: ST_PRESENT_TIMINGS_INFO,
        p_next: if given.is_some() { original.p_next } else { &id2 as *const PresentIds as *const c_void },
        count: original.swapchain_count,
        infos: infos.as_ptr(),
    };
    let mut patched = original;
    patched.p_next = &timings as *const PresentTimingsInfo as *const c_void;
    let result = unsafe { next(queue, (&patched as *const PresentInfo).cast()) };
    if result < 0 {
        let mut table = lock(&SWAPCHAINS);
        for s in swapchains {
            if let Some(state) = table.get_mut(s) {
                state.outstanding = state.outstanding.saturating_sub(1);
            }
        }
    }
    for &s in swapchains {
        unsafe { collect(key, device, s, past_timing) };
    }
    result
}

unsafe fn collect(device_key: usize, device: Handle, swapchain: u64, past_timing: GetPastTiming) {
    let mut stages = [[StageTime { stage: 0, time: 0 }; 4]; REPORTS];
    let mut timings: Vec<PastTiming> = stages
        .iter_mut()
        .map(|s| PastTiming {
            s_type: ST_PAST,
            p_next: std::ptr::null_mut(),
            present_id: 0,
            target_time: 0,
            stage_count: 4,
            stages: s.as_mut_ptr(),
            time_domain: 0,
            time_domain_id: 0,
            complete: 0,
        })
        .collect();
    let info = PastInfo { s_type: ST_PAST_INFO, p_next: std::ptr::null(), flags: 0, swapchain };
    let mut props = PastProperties {
        s_type: ST_PAST_PROPERTIES,
        p_next: std::ptr::null_mut(),
        timing_counter: 0,
        domains_counter: 0,
        count: REPORTS as u32,
        timings: timings.as_mut_ptr(),
    };
    if unsafe { past_timing(device, &info, &mut props) } < 0 {
        return;
    }
    let reports = &timings[..(props.count as usize).min(REPORTS)];
    if let Some(state) = lock(&SWAPCHAINS).get_mut(&swapchain) {
        state.outstanding = state.outstanding.saturating_sub(reports.len() as u32);
    }
    record(device_key, swapchain, reports);
}

/// The game's own vkGetPastPresentationTimingEXT: passes the reports through
/// unchanged and records the frames on screen.
pub unsafe extern "system" fn past_timing(device: Handle, info: *const PastInfo, props: *mut PastProperties) -> VkResult {
    if device.is_null() {
        return ERROR_INITIALIZATION_FAILED;
    }
    let key = unsafe { dispatch_key(device) };
    let Some(next) = lock(&DEVICES).get(&key).and_then(|d| d.past_timing) else {
        return ERROR_INITIALIZATION_FAILED;
    };
    let result = unsafe { next(device, info, props) };
    if result >= 0
        && let (Some(info), Some(props)) = unsafe { (info.as_ref(), props.as_ref()) }
        && !props.timings.is_null()
    {
        record(key, info.swapchain, unsafe { slice(props.timings, props.count) });
    }
    result
}

/// Logs the interval between consecutive frames on screen.
fn record(device_key: usize, swapchain: u64, reports: &[PastTiming]) {
    let mut shown: Vec<(u64, u32, u64)> = reports
        .iter()
        .filter(|t| t.complete != 0)
        .filter_map(|t| {
            let times = unsafe { slice(t.stages, t.stage_count) };
            SHOWN_STAGES
                .iter()
                .find_map(|&stage| times.iter().find(|s| s.stage == stage && s.time != 0))
                .map(|s| (t.present_id, s.stage, s.time))
        })
        .collect();
    if shown.is_empty() {
        return;
    }
    shown.sort_unstable_by_key(|s| s.0);
    let mut table = lock(&SWAPCHAINS);
    let state = table.entry(swapchain).or_insert_with(|| Swapchain { device_key, ..Default::default() });
    for frame in shown {
        if let Some((id, stage, time)) = state.last
            && id.checked_add(1) == Some(frame.0)
            && frame.1 == stage
            && let Some(interval) = frame.2.checked_sub(time).and_then(|ns| u32::try_from(ns).ok())
        {
            framewarden_pacing::shown(interval);
        }
        state.last = Some(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapchain_create_info_matches_vulkan_c_abi() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<SwapchainCreateInfo>(), 104);
        #[cfg(all(target_pointer_width = "32", target_os = "linux"))]
        assert_eq!(std::mem::size_of::<SwapchainCreateInfo>(), 84);
    }

    #[test]
    fn device_destroyed_cleans_up_swapchains() {
        let key = 0xDEAD_BEEF;
        let sc = 0x1234_5678_u64;
        lock(&SWAPCHAINS).insert(sc, Swapchain { device_key: key, ..Default::default() });
        device_destroyed(key);
        if *ENABLED {
            assert!(!lock(&SWAPCHAINS).contains_key(&sc));
        } else {
            lock(&SWAPCHAINS).remove(&sc);
        }
    }
}
