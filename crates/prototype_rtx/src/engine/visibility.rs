use crate::bridge::sun_bridge::current_sun_pose;
use crate::engine::identity::VisibilityLayout;
use crate::ffi::minhook::{MH_DisableHook, MH_RemoveHook, MH_OK};
use crate::ffi::seh::{
    proto_hook_create_combined_visibility, proto_hook_create_visibility,
    proto_hook_lighting_sphere, seh_try,
};
use crate::log_msg;
use crate::policy::visibility_policy::{
    camera_matches_visibility_planes, copy_visibility_candidates, evaluate_smart360_candidates,
    expand_visibility_planes, extract_smart360_camera, is_renderer_perspective_view,
    make_local_visibility_planes, merge_nearby_visibility, merge_visibility_margin,
    next_f6_visibility_mode, validate_visibility_task, Smart360Config, Smart360History,
    Smart360Sun, VisibilityFrameBudget, VisibilityReject,
};
use crate::sync::SrwLock;
use std::ffi::c_void;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

type TestVisibilityFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
type TestOcclusionFn = unsafe extern "thiscall" fn(*mut c_void, *mut c_void, *mut u32, *mut u32);
type TestSphereFn = unsafe extern "thiscall" fn(*mut c_void, *const f32, f32) -> u8;
type CreateVisibilityFn = unsafe extern "thiscall" fn(
    *mut c_void,
    *mut c_void,
    *const f32,
    u32,
    *const f32,
    f32,
    u32,
) -> u32;
type CreateCombinedVisibilityFn = unsafe extern "thiscall" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *const f32,
    u32,
    *const f32,
    *mut c_void,
    f32,
    u32,
    u32,
    u32,
) -> u32;

static ORIG_VISIBILITY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_OCCLUSION: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SPHERE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMBINED_CREATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static LIGHT_PREP_RETURN_0: AtomicUsize = AtomicUsize::new(0);
static LIGHT_PREP_RETURN_1: AtomicUsize = AtomicUsize::new(0);
static RENDERER_CREATE_RETURN_0: AtomicUsize = AtomicUsize::new(0);
static RENDERER_CREATE_RETURN_1: AtomicUsize = AtomicUsize::new(0);
static MAIN_RENDERER_CREATE_RETURN: AtomicUsize = AtomicUsize::new(0);

static MODE: AtomicI32 = AtomicI32::new(0);
static MARGIN_UNITS: AtomicU32 = AtomicU32::new(8);
static MAX_ADDED_PER_TASK: AtomicU32 = AtomicU32::new(16);
static NEARBY_RADIUS: AtomicU32 = AtomicU32::new(32);
static INSTALLED: AtomicBool = AtomicBool::new(false);

static REJECT_REASONS: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];
static FRUSTUM_CALLS: AtomicU32 = AtomicU32::new(0);
static ADDED_OBJECTS: AtomicU32 = AtomicU32::new(0);
static REJECTED: AtomicU32 = AtomicU32::new(0);
static BUDGET_SKIPPED: AtomicU32 = AtomicU32::new(0);
static FAULTS: AtomicU32 = AtomicU32::new(0);
static EXTRA_MICROSECONDS: AtomicU32 = AtomicU32::new(0);
static CLOCK_FREQUENCY: AtomicI64 = AtomicI64::new(0);

static EXPANSION_BUSY: AtomicBool = AtomicBool::new(false);

struct ExpansionState {
    frame_budget: VisibilityFrameBudget,
    camera_eye: [f32; 3],
    camera_tick: u32,
    camera_known: bool,
}

// Guarded exclusively by `EXPANSION_BUSY` test-and-set lock.
static mut EXPANSION_STATE: ExpansionState = ExpansionState {
    frame_budget: VisibilityFrameBudget {
        tasks: 0,
        milliseconds: 0.0,
    },
    camera_eye: [0.0; 3],
    camera_tick: 0,
    camera_known: false,
};

#[derive(Clone, Copy)]
struct FullTask {
    task: usize,
    output: usize,
    bounds: usize,
    count: u32,
    tick: u32,
    smart_slot: u16,
}

impl FullTask {
    const EMPTY: Self = Self {
        task: 0,
        output: 0,
        bounds: 0,
        count: 0,
        tick: 0,
        smart_slot: u16::MAX,
    };
}

#[derive(Clone, Copy)]
struct QueuedView {
    output: usize,
    bounds: usize,
    count: u32,
    planes: [f32; 24],
    size: f32,
    serial: u64,
}

impl QueuedView {
    const EMPTY: Self = Self {
        output: 0,
        bounds: 0,
        count: 0,
        planes: [0.0; 24],
        size: 0.0,
        serial: 0,
    };
}

#[derive(Clone, Copy)]
struct FullSample {
    count: u32,
    planes: u32,
    age: u32,
    size: f32,
    distances: [f32; 6],
    accepted: i32,
}

impl FullSample {
    const EMPTY: Self = Self {
        count: 0,
        planes: 0,
        age: 0,
        size: 0.0,
        distances: [0.0; 6],
        accepted: 0,
    };
}

struct FullState {
    full_eye: [f32; 3],
    full_eye_tick: u32,
    full_eye_known: bool,
    full_tasks: [FullTask; 256],
    queued_views: [QueuedView; 256],
    queued_serial: u64,
    full_samples: [FullSample; 8],
    full_sample_count: usize,
}

static FULL_STATE: SrwLock<FullState> = SrwLock::new(FullState {
    full_eye: [0.0; 3],
    full_eye_tick: 0,
    full_eye_known: false,
    full_tasks: [FullTask::EMPTY; 256],
    queued_views: [QueuedView::EMPTY; 256],
    queued_serial: 0,
    full_samples: [FullSample::EMPTY; 8],
    full_sample_count: 0,
});

static RENDERER_QUEUED: AtomicU32 = AtomicU32::new(0);
static RENDERER_REJECTED: AtomicU32 = AtomicU32::new(0);
static QUEUE_MISS: AtomicU32 = AtomicU32::new(0);
static QUEUE_FULL: AtomicU32 = AtomicU32::new(0);
static MAIN_RENDERER_QUEUED: AtomicU32 = AtomicU32::new(0);
static MAIN_RENDERER_REJECTED: AtomicU32 = AtomicU32::new(0);
static FULL_CALLS: AtomicU32 = AtomicU32::new(0);
static FULL_CANDIDATES: AtomicU32 = AtomicU32::new(0);
static FULL_OCCLUSION: AtomicU32 = AtomicU32::new(0);
static FULL_REGISTRY_MISS: AtomicU32 = AtomicU32::new(0);
static FULL_INVALID: AtomicU32 = AtomicU32::new(0);
static FULL_MASK_COPIES: AtomicU32 = AtomicU32::new(0);
static LIGHT_PREP_TESTS: AtomicU32 = AtomicU32::new(0);
static LIGHT_PREP_ADDED: AtomicU32 = AtomicU32::new(0);

// V57 Smart 360° runtime config & lock-free telemetry
static SMART360_ENABLED: AtomicBool = AtomicBool::new(true);
static NATIVE_SHADOW_OPT: AtomicBool = AtomicBool::new(true);
static DEPTH_PASS_OPT: AtomicBool = AtomicBool::new(true);
static SMART360_OFFSCREEN_DEPTH_SKIP: AtomicBool = AtomicBool::new(true);
static SMART360_DEPTH_MIN_PRIMS: AtomicU32 = AtomicU32::new(96);
static SMART360_CULL_REAR_PARTICLES: AtomicBool = AtomicBool::new(true);
static SMART360_PRESERVE_LIGHTS: AtomicBool = AtomicBool::new(true);
static SMART360_EMISSIVE_LOD: AtomicBool = AtomicBool::new(true);
static SMART360_DIAGNOSTICS: AtomicBool = AtomicBool::new(true);

static SMART360_CONFIG: SrwLock<Smart360Config> = SrwLock::new(Smart360Config {
    enabled: true,
    native_shadow_optimization: true,
    depth_pass_optimization: true,
    offscreen_depth_skip: true,
    depth_min_primitives: 96,
    cull_rear_particles: true,
    near_distance: 40.0,
    medium_distance: 150.0,
    far_distance: 350.0,
    close_min_radius: 0.45,
    near_min_radius: 2.0,
    medium_min_radius: 7.5,
    far_min_radius: 20.0,
    hysteresis: 0.15,
    sun_aware: true,
    preserve_reflections: true,
    preserve_lights: true,
    preserve_emissives: true,
    architecture_lod: true,
    emissive_lod: true,
    diagnostics: true,
});

struct SmartOcclusionSlot {
    in_use: bool,
    words: usize,
    native_visible: Vec<u32>,
    smart_extra: Vec<u32>,
}

impl SmartOcclusionSlot {
    const fn empty() -> Self {
        Self {
            in_use: false,
            words: 0,
            native_visible: Vec::new(),
            smart_extra: Vec::new(),
        }
    }
}

struct Smart360Runtime {
    history: Smart360History,
    slots: [SmartOcclusionSlot; 16],
    min_size_scratch: Vec<u32>,
}

static SMART360_RUNTIME: SrwLock<Smart360Runtime> = SrwLock::new(Smart360Runtime {
    history: Smart360History {
        valid: false,
        last_eye: [0.0; 3],
        last_forward: [0.0; 3],
        last_bounds_id: 0,
        last_count: 0,
        last_tick: 0,
        kept_bits: Vec::new(),
    },
    slots: [const { SmartOcclusionSlot::empty() }; 16],
    min_size_scratch: Vec::new(),
});

static S360_TOTAL_CANDIDATES: AtomicU64 = AtomicU64::new(0);
static S360_VISIBLE_CANDIDATES: AtomicU64 = AtomicU64::new(0);
static S360_REFLECTION_CANDIDATES: AtomicU64 = AtomicU64::new(0);
static S360_SHADOW_CASTERS: AtomicU64 = AtomicU64::new(0);
static S360_EMISSIVE_CANDIDATES: AtomicU64 = AtomicU64::new(0);
static S360_PRESERVED_LIGHTS: AtomicU64 = AtomicU64::new(0);
static S360_REJECTED_DISTANCE: AtomicU64 = AtomicU64::new(0);
static S360_REJECTED_SIZE: AtomicU64 = AtomicU64::new(0);
static S360_REJECTED_CONTRIBUTION: AtomicU64 = AtomicU64::new(0);
static S360_INVALID_BOUNDS: AtomicU64 = AtomicU64::new(0);
static S360_NATIVE_PASSES_SKIPPED: AtomicU64 = AtomicU64::new(0);
static S360_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static S360_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static S360_CULLING_CPU_US: AtomicU64 = AtomicU64::new(0);
static S360_SUBMITTED_DRAWS: AtomicU64 = AtomicU64::new(0);
static S360_SUBMITTED_PRIMITIVES: AtomicU64 = AtomicU64::new(0);
static S360_DEPTH_OFFSCREEN_SKIPPED: AtomicU64 = AtomicU64::new(0);
static S360_DEPTH_SMALL_SKIPPED: AtomicU64 = AtomicU64::new(0);
static S360_DEPTH_PRIMS_SKIPPED: AtomicU64 = AtomicU64::new(0);
static S360_REAR_PARTICLES_CULLED: AtomicU64 = AtomicU64::new(0);
static WORLD_CAMERA_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_world_camera_active(active: bool) {
    WORLD_CAMERA_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn invalidate_smart360_history() {
    SMART360_RUNTIME.write().history.invalidate();
}

#[inline]
pub fn add_preserved_lights(count: u32) {
    if count > 0 {
        S360_PRESERVED_LIGHTS.fetch_add(count as u64, Ordering::Relaxed);
    }
}

#[inline]
pub fn current_visibility_mode() -> i32 {
    MODE.load(Ordering::Relaxed)
}

pub fn set_visibility_mode(mode: i32) {
    let clamped = if (0..=4).contains(&mode) { mode } else { 0 };
    let effective = if clamped == 4 && !SMART360_ENABLED.load(Ordering::Relaxed) {
        3
    } else {
        clamped
    };
    MODE.store(effective, Ordering::Relaxed);
    invalidate_smart360_history();
    log_msg!("[V59-UI] Visibility mode set to {}\n", effective);
}

#[inline]
pub fn is_smart360_active() -> bool {
    MODE.load(Ordering::Relaxed) == 4 && SMART360_ENABLED.load(Ordering::Relaxed)
}

#[inline]
pub fn native_shadow_optimization_active() -> bool {
    is_smart360_active() && NATIVE_SHADOW_OPT.load(Ordering::Relaxed)
}

#[inline]
pub fn depth_pass_optimization_active() -> bool {
    is_smart360_active() && DEPTH_PASS_OPT.load(Ordering::Relaxed)
}

#[inline]
pub fn smart360_offscreen_depth_skip_active() -> bool {
    depth_pass_optimization_active() && SMART360_OFFSCREEN_DEPTH_SKIP.load(Ordering::Relaxed)
}

#[inline]
pub fn smart360_depth_min_primitives() -> u32 {
    SMART360_DEPTH_MIN_PRIMS.load(Ordering::Relaxed)
}

#[inline]
pub fn smart360_cull_rear_particles_active() -> bool {
    is_smart360_active() && SMART360_CULL_REAR_PARTICLES.load(Ordering::Relaxed)
}

#[inline]
pub fn smart360_emissive_lod_active() -> bool {
    is_smart360_active() && SMART360_EMISSIVE_LOD.load(Ordering::Relaxed)
}

#[inline]
pub fn smart360_config_snapshot() -> Smart360Config {
    *SMART360_CONFIG.read()
}

#[inline]
pub fn record_native_pass_skipped() {
    S360_NATIVE_PASSES_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn record_depth_offscreen_skipped(primitives: u32) {
    S360_DEPTH_OFFSCREEN_SKIPPED.fetch_add(1, Ordering::Relaxed);
    S360_DEPTH_PRIMS_SKIPPED.fetch_add(primitives as u64, Ordering::Relaxed);
    S360_NATIVE_PASSES_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn record_depth_small_skipped(primitives: u32) {
    S360_DEPTH_SMALL_SKIPPED.fetch_add(1, Ordering::Relaxed);
    S360_DEPTH_PRIMS_SKIPPED.fetch_add(primitives as u64, Ordering::Relaxed);
    S360_NATIVE_PASSES_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn record_rear_particle_culled() {
    S360_REAR_PARTICLES_CULLED.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn record_submitted_draw(primitives: u32) {
    S360_SUBMITTED_DRAWS.fetch_add(1, Ordering::Relaxed);
    S360_SUBMITTED_PRIMITIVES.fetch_add(primitives as u64, Ordering::Relaxed);
}

#[inline]
pub fn record_preserved_light() {
    S360_PRESERVED_LIGHTS.fetch_add(1, Ordering::Relaxed);
}

fn release_smart_slot(slot: u16) {
    if slot == u16::MAX {
        return;
    }
    let idx = slot as usize;
    let mut rt = SMART360_RUNTIME.write();
    if idx < rt.slots.len() {
        rt.slots[idx].in_use = false;
        rt.slots[idx].words = 0;
    }
}

pub fn configure_smart360(cfg: Smart360Config) {
    let clean = cfg.sanitized();
    SMART360_ENABLED.store(clean.enabled, Ordering::Relaxed);
    NATIVE_SHADOW_OPT.store(clean.native_shadow_optimization, Ordering::Relaxed);
    DEPTH_PASS_OPT.store(clean.depth_pass_optimization, Ordering::Relaxed);
    SMART360_OFFSCREEN_DEPTH_SKIP.store(clean.offscreen_depth_skip, Ordering::Relaxed);
    SMART360_DEPTH_MIN_PRIMS.store(clean.depth_min_primitives, Ordering::Relaxed);
    SMART360_CULL_REAR_PARTICLES.store(clean.cull_rear_particles, Ordering::Relaxed);
    SMART360_PRESERVE_LIGHTS.store(clean.preserve_lights, Ordering::Relaxed);
    SMART360_EMISSIVE_LOD.store(clean.emissive_lod, Ordering::Relaxed);
    SMART360_DIAGNOSTICS.store(clean.diagnostics, Ordering::Relaxed);
    *SMART360_CONFIG.write() = clean;
    {
        let mut rt = SMART360_RUNTIME.write();
        rt.history.invalidate();
    }
    if !clean.enabled && MODE.load(Ordering::Relaxed) == 4 {
        MODE.store(0, Ordering::Relaxed);
    }
    log_msg!(
        "[V57-SMART360] Config: enabled={} nativeShadowOpt={} depthPassOpt={} offscreenDepthSkip={} depthMinPrims={} cullRearParticles={} dist={:.0}/{:.0}/{:.0} minR={:.2}/{:.1}/{:.1}/{:.1} hyst={:.2} sunAware={} refl={} lights={} emissives={} archLOD={} emissiveLOD={} diag={}\n",
        clean.enabled as i32,
        clean.native_shadow_optimization as i32,
        clean.depth_pass_optimization as i32,
        clean.offscreen_depth_skip as i32,
        clean.depth_min_primitives,
        clean.cull_rear_particles as i32,
        clean.near_distance,
        clean.medium_distance,
        clean.far_distance,
        clean.close_min_radius,
        clean.near_min_radius,
        clean.medium_min_radius,
        clean.far_min_radius,
        clean.hysteresis,
        clean.sun_aware as i32,
        clean.preserve_reflections as i32,
        clean.preserve_lights as i32,
        clean.preserve_emissives as i32,
        clean.architecture_lod as i32,
        clean.emissive_lod as i32,
        clean.diagnostics as i32
    );
}

#[repr(C, align(16))]
struct TaskCopy([u8; 0xb0]);

#[no_mangle]
pub unsafe extern "C" fn proto_rust_lighting_sphere(
    view: *mut c_void,
    center: *const f32,
    radius: f32,
    caller: usize,
) -> u8 {
    let active_mode = MODE.load(Ordering::Relaxed);
    let mode_allows = (active_mode != 0 && active_mode != 4)
        || (active_mode == 4 && SMART360_PRESERVE_LIGHTS.load(Ordering::Relaxed));
    let prepare = mode_allows
        && (caller == LIGHT_PREP_RETURN_0.load(Ordering::Relaxed)
            || caller == LIGHT_PREP_RETURN_1.load(Ordering::Relaxed));
    let orig: TestSphereFn = std::mem::transmute(ORIG_SPHERE.load(Ordering::Acquire));
    let visible = orig(view, center, radius) != 0;
    if !prepare {
        return visible as u8;
    }
    LIGHT_PREP_TESTS.fetch_add(1, Ordering::Relaxed);
    if visible {
        return 1;
    }
    if !radius.is_finite() || radius < 0.0 || center.is_null() {
        return 0;
    }
    for i in 0..3 {
        if !(*center.add(i)).is_finite() {
            return 0;
        }
    }
    LIGHT_PREP_ADDED.fetch_add(1, Ordering::Relaxed);
    S360_PRESERVED_LIGHTS.fetch_add(1, Ordering::Relaxed);
    1
}

unsafe fn renderer_plane_slice<'a>(planes: *const f32, plane_count: u32) -> Option<&'a [f32]> {
    if plane_count != 6 || planes.is_null() || (planes as usize) % std::mem::align_of::<f32>() != 0 {
        return None;
    }
    Some(std::slice::from_raw_parts(planes, 24))
}

#[cfg(test)]
mod renderer_plane_input_tests {
    use super::*;

    #[test]
    fn rejects_short_null_and_unaligned_plane_input() {
        let one = [1.0f32; 4];
        assert!(unsafe { renderer_plane_slice(one.as_ptr(), 1) }.is_none());
        assert!(unsafe { renderer_plane_slice(std::ptr::null(), 6) }.is_none());
        let unaligned = unsafe { one.as_ptr().cast::<u8>().add(1).cast::<f32>() };
        assert!(unsafe { renderer_plane_slice(unaligned, 6) }.is_none());
        let six = [0.0f32; 24];
        assert_eq!(unsafe { renderer_plane_slice(six.as_ptr(), 6) }.unwrap().len(), 24);
    }
}

unsafe fn queue_renderer_view(
    owner: *mut c_void,
    output: *mut c_void,
    planes: *const f32,
    plane_count: u32,
    size: f32,
    renderer: bool,
) -> u64 {
    let candidate = seh_try(|| -> Option<QueuedView> {
        if owner.is_null() || output.is_null() {
            return None;
        }
        let b = owner as *const u8;
        let mut c = QueuedView::EMPTY;
        c.output = *((output as *const u8).add(8) as *const usize);
        c.bounds = *(b.add(0x18) as *const usize);
        let first = *(b.add(0x30) as *const usize);
        let last = *(b.add(0x34) as *const usize);
        if last >= first && (last - first) % 4 == 0 && (last - first) <= 4 * 1_048_576 {
            c.count = ((last - first) / 4) as u32;
        }
        let active_mode = MODE.load(Ordering::Relaxed);
        let full_or_smart = active_mode == 3
            || (active_mode == 4 && SMART360_ENABLED.load(Ordering::Relaxed));
        if renderer && full_or_smart && c.count != 0 && c.bounds != 0 {
            if let Some(plane_slice) = renderer_plane_slice(planes, plane_count) {
                if is_renderer_perspective_view(plane_slice, plane_count, size) {
                    c.planes.copy_from_slice(plane_slice);
                    c.size = size;
                    c.serial = 1;
                }
            }
        }
        Some(c)
    })
    .ok()
    .flatten();

    let Some(mut candidate) = candidate else {
        return 0;
    };
    if candidate.output == 0 {
        return 0;
    }
    let mut serial = 0u64;
    let mut freed_slots = [u16::MAX; 8];
    let mut freed_count = 0usize;
    {
        let mut state = FULL_STATE.write();
        for e in state.queued_views.iter_mut() {
            if e.output == candidate.output {
                *e = QueuedView::EMPTY;
            }
        }
        for e in state.full_tasks.iter_mut() {
            if e.output == candidate.output {
                if e.smart_slot != u16::MAX && freed_count < freed_slots.len() {
                    freed_slots[freed_count] = e.smart_slot;
                    freed_count += 1;
                }
                *e = FullTask::EMPTY;
            }
        }
        if candidate.serial != 0 {
            let mut next_serial = state.queued_serial.wrapping_add(1);
            if next_serial == 0 {
                next_serial = next_serial.wrapping_add(1);
            }
            for e in state.queued_views.iter_mut() {
                if e.output == 0 {
                    serial = next_serial;
                    candidate.serial = serial;
                    *e = candidate;
                    break;
                }
            }
            if serial != 0 {
                state.queued_serial = serial;
            }
        }
    }
    for &slot in &freed_slots[..freed_count] {
        release_smart_slot(slot);
    }
    if serial != 0 {
        RENDERER_QUEUED.fetch_add(1, Ordering::Relaxed);
    } else if candidate.serial != 0 {
        QUEUE_FULL.fetch_add(1, Ordering::Relaxed);
    } else {
        RENDERER_REJECTED.fetch_add(1, Ordering::Relaxed);
    }
    serial
}

#[no_mangle]
pub unsafe extern "C" fn proto_rust_create_visibility(
    owner: *mut c_void,
    output: *mut c_void,
    planes: *const f32,
    plane_count: u32,
    eye: *const f32,
    size: f32,
    flags: u32,
    caller: usize,
) -> u32 {
    let renderer = caller == RENDERER_CREATE_RETURN_0.load(Ordering::Relaxed)
        || caller == RENDERER_CREATE_RETURN_1.load(Ordering::Relaxed);
    let serial = queue_renderer_view(owner, output, planes, plane_count, size, renderer);
    let orig: CreateVisibilityFn = std::mem::transmute(ORIG_CREATE.load(Ordering::Acquire));
    let result = orig(owner, output, planes, plane_count, eye, size, flags);
    if result == u32::MAX && serial != 0 {
        let mut state = FULL_STATE.write();
        for e in state.queued_views.iter_mut() {
            if e.serial == serial {
                *e = QueuedView::EMPTY;
            }
        }
    }
    result
}

#[no_mangle]
pub unsafe extern "C" fn proto_rust_create_combined_visibility(
    owner: *mut c_void,
    output: *mut c_void,
    persistent: *mut c_void,
    planes: *const f32,
    plane_count: u32,
    eye: *const f32,
    occlusion_owner: *mut c_void,
    size: f32,
    flags: u32,
    arg9: u32,
    arg10: u32,
    caller: usize,
) -> u32 {
    let renderer = caller == MAIN_RENDERER_CREATE_RETURN.load(Ordering::Relaxed);
    let serial = queue_renderer_view(owner, output, planes, plane_count, size, renderer);
    let active_mode = MODE.load(Ordering::Relaxed);
    if renderer && (active_mode == 3 || (active_mode == 4 && SMART360_ENABLED.load(Ordering::Relaxed))) {
        if serial != 0 {
            MAIN_RENDERER_QUEUED.fetch_add(1, Ordering::Relaxed);
        } else {
            MAIN_RENDERER_REJECTED.fetch_add(1, Ordering::Relaxed);
        }
    }
    let orig: CreateCombinedVisibilityFn =
        std::mem::transmute(ORIG_COMBINED_CREATE.load(Ordering::Acquire));
    let result = orig(
        owner,
        output,
        persistent,
        planes,
        plane_count,
        eye,
        occlusion_owner,
        size,
        flags,
        arg9,
        arg10,
    );
    if result == u32::MAX && serial != 0 {
        let mut state = FULL_STATE.write();
        for e in state.queued_views.iter_mut() {
            if e.serial == serial {
                *e = QueuedView::EMPTY;
            }
        }
    }
    result
}

unsafe fn take_renderer_view(info: &FullTask, copy: &[u8; 0xb0]) -> bool {
    let copy_size = *(copy.as_ptr().add(0xac) as *const f32);
    let copy_planes = copy.as_ptr().add(0x18);
    let mut matched = false;
    {
        let mut state = FULL_STATE.write();
        for e in state.queued_views.iter_mut() {
            if e.output == info.output {
                let planes_bytes = std::slice::from_raw_parts(copy_planes, 24 * 4);
                let e_planes_bytes = std::slice::from_raw_parts(e.planes.as_ptr() as *const u8, 24 * 4);
                matched = e.bounds == info.bounds
                    && e.count == info.count
                    && e.size == copy_size
                    && e_planes_bytes == planes_bytes;
                *e = QueuedView::EMPTY;
                break;
            }
        }
    }
    if !matched {
        QUEUE_MISS.fetch_add(1, Ordering::Relaxed);
    }
    matched
}

unsafe fn prepare_full_task(
    task: *mut c_void,
    copy: &mut [u8; 0xb0],
    info: &mut FullTask,
    clear_planes: bool,
) -> bool {
    let copied = seh_try(|| -> bool {
        if task.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(task as *const u8, copy.as_mut_ptr(), 0xb0);
        true
    });
    match copied {
        Ok(true) => {}
        Ok(false) => return false,
        Err(()) => {
            FULL_INVALID.fetch_add(1, Ordering::Relaxed);
            FAULTS.fetch_add(1, Ordering::Relaxed);
            MODE.store(0, Ordering::Relaxed);
            return false;
        }
    }

    info.task = task as usize;
    info.count = *(copy.as_ptr().add(0x14) as *const u32);
    info.output = *(copy.as_ptr().add(0x0c) as *const usize);
    info.bounds = *(copy.as_ptr().add(0x10) as *const usize);
    info.smart_slot = u16::MAX;
    let input_ptr = *(copy.as_ptr().add(0x08) as *const usize);
    let plane_count = *(copy.as_ptr().add(0xa8) as *const u32);
    if info.count == 0
        || info.count > 1_048_576
        || info.output == 0
        || info.bounds == 0
        || input_ptr == 0
        || plane_count != 6
    {
        FULL_INVALID.fetch_add(1, Ordering::Relaxed);
        return false;
    }

    let (eye, tick, known) = {
        let state = FULL_STATE.read();
        (state.full_eye, state.full_eye_tick, state.full_eye_known)
    };
    let now = GetTickCount();
    let matches = take_renderer_view(info, copy);

    {
        let mut state = FULL_STATE.write();
        let size = *(copy.as_ptr().add(0xac) as *const f32);
        let mut duplicate = false;
        for i in 0..state.full_sample_count {
            let s = &state.full_samples[i];
            if s.count == info.count && s.size == size && s.accepted == matches as i32 {
                duplicate = true;
            }
        }
        if !duplicate && state.full_sample_count < 8 {
            let idx = state.full_sample_count;
            state.full_sample_count += 1;
            let s = &mut state.full_samples[idx];
            s.count = info.count;
            s.planes = 6;
            s.size = size;
            s.age = if known { now.wrapping_sub(tick) } else { u32::MAX };
            s.accepted = matches as i32;
            for i in 0..6 {
                let p = (copy.as_ptr().add(0x18) as *const f32).add(4 * i);
                let (p0, p1, p2, p3) = (*p, *p.add(1), *p.add(2), *p.add(3));
                let n = (p0 * p0 + p1 * p1 + p2 * p2).sqrt();
                s.distances[i] = if n > 0.0 {
                    (p0 * eye[0] + p1 * eye[1] + p2 * eye[2] + p3) / n
                } else {
                    0.0
                };
            }
        }
    }

    if !matches {
        return false;
    }
    if clear_planes {
        *(copy.as_mut_ptr().add(0xa8) as *mut u32) = 0;
    }
    info.tick = now;
    true
}

unsafe fn forget_full_task(task: *mut c_void) {
    let output = seh_try(|| {
        if task.is_null() {
            0usize
        } else {
            *((task as *const u8).add(0x0c) as *const usize)
        }
    })
    .unwrap_or(0);
    let task_id = task as usize;
    let mut freed = [u16::MAX; 8];
    let mut freed_n = 0usize;
    {
        let mut state = FULL_STATE.write();
        for e in state.full_tasks.iter_mut() {
            if e.task == task_id || (output != 0 && e.output == output) {
                if e.smart_slot != u16::MAX && freed_n < freed.len() {
                    freed[freed_n] = e.smart_slot;
                    freed_n += 1;
                }
                *e = FullTask::EMPTY;
            }
        }
    }
    for &slot in &freed[..freed_n] {
        release_smart_slot(slot);
    }
}

fn remember_full_task(info: FullTask) {
    let mut stored = false;
    {
        let mut state = FULL_STATE.write();
        for e in state.full_tasks.iter_mut() {
            if e.task == 0 {
                *e = info;
                stored = true;
                break;
            }
        }
    }
    if !stored {
        release_smart_slot(info.smart_slot);
        FULL_REGISTRY_MISS.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe fn consume_full_occlusion(owner: *mut c_void, mask: *mut u32) -> Option<(u32, u16)> {
    let parsed = seh_try(|| -> Option<(usize, u32)> {
        if owner.is_null() {
            return None;
        }
        let b = owner as *const u8;
        let bounds = *(b.add(0x18) as *const usize);
        let first = *(b.add(0x30) as *const usize);
        let last = *(b.add(0x34) as *const usize);
        if last < first || (last - first) % 4 != 0 || (last - first) > 4 * 1_048_576 {
            return None;
        }
        Some((bounds, ((last - first) / 4) as u32))
    })
    .ok()
    .flatten();

    let (bounds, count) = parsed?;
    let mask_id = mask as usize;
    let mut matched = None;
    let mut state = FULL_STATE.write();
    for e in state.full_tasks.iter_mut() {
        if e.task != 0 && e.output == mask_id && e.bounds == bounds && e.count == count {
            matched = Some((e.count, e.smart_slot));
            *e = FullTask::EMPTY;
            break;
        }
    }
    matched
}

unsafe extern "thiscall" fn occlusion_hook(
    owner: *mut c_void,
    volumes: *mut c_void,
    mask: *mut u32,
    persistent: *mut u32,
) {
    let active_mode = MODE.load(Ordering::Relaxed);
    if active_mode == 3 {
        if let Some((_, slot)) = consume_full_occlusion(owner, mask) {
            release_smart_slot(slot);
            FULL_OCCLUSION.fetch_add(1, Ordering::Relaxed);
            return;
        }
    } else if active_mode == 4 && SMART360_ENABLED.load(Ordering::Relaxed) {
        if let Some((count, slot)) = consume_full_occlusion(owner, mask) {
            FULL_OCCLUSION.fetch_add(1, Ordering::Relaxed);
            if slot == u16::MAX || mask.is_null() || count == 0 {
                release_smart_slot(slot);
                return;
            }
            let words = ((count + 31) / 32) as usize;
            let copied_native = {
                let rt = SMART360_RUNTIME.read();
                let s = &rt.slots[slot as usize];
                if s.in_use && s.words == words && s.native_visible.len() >= words {
                    seh_try(|| {
                        std::ptr::copy_nonoverlapping(s.native_visible.as_ptr(), mask, words);
                    })
                    .is_ok()
                } else {
                    false
                }
            };
            if !copied_native {
                release_smart_slot(slot);
                return;
            }
            // Run native occlusion on the exact native primary-frustum mask (safe & removes
            // occluded small forward clutter), then OR back the Smart 360° preservation mask.
            let orig: TestOcclusionFn = std::mem::transmute(ORIG_OCCLUSION.load(Ordering::Acquire));
            orig(owner, volumes, mask, persistent);
            {
                let mut rt = SMART360_RUNTIME.write();
                let s = &mut rt.slots[slot as usize];
                if s.in_use && s.words == words && s.smart_extra.len() >= words {
                    let _ = seh_try(|| {
                        let dst = std::slice::from_raw_parts_mut(mask, words);
                        for w in 0..words {
                            dst[w] |= s.smart_extra[w];
                        }
                    });
                }
                s.in_use = false;
                s.words = 0;
            }
            return;
        }
    }
    let orig: TestOcclusionFn = std::mem::transmute(ORIG_OCCLUSION.load(Ordering::Acquire));
    orig(owner, volumes, mask, persistent);
}

unsafe fn prepare_expanded_task(
    task: *mut c_void,
    copy: &mut [u8; 0xb0],
    scratch: *mut u32,
    count: &mut u32,
    active_mode: i32,
) -> VisibilityReject {
    let res = seh_try(|| -> VisibilityReject {
        if task.is_null() {
            return VisibilityReject::MissingTask;
        }
        std::ptr::copy_nonoverlapping(task as *const u8, copy.as_mut_ptr(), 0xb0);
        *count = *(copy.as_ptr().add(0x14) as *const u32);
        let planes = *(copy.as_ptr().add(0xa8) as *const u32);
        let has_output = *(copy.as_ptr().add(0x0c) as *const usize) != 0;
        let reason = validate_visibility_task(*count, planes, has_output);
        if reason != VisibilityReject::None {
            return reason;
        }
        if *(copy.as_ptr().add(0x08) as *const usize) == 0
            || *(copy.as_ptr().add(0x10) as *const usize) == 0
        {
            return VisibilityReject::Bounds;
        }
        let task_planes = std::slice::from_raw_parts_mut(copy.as_mut_ptr().add(0x18) as *mut f32, 24);
        if active_mode == 2 {
            let es = &raw const EXPANSION_STATE;
            let camera_tick = (*es).camera_tick;
            let camera_known = (*es).camera_known;
            let camera_eye = (*es).camera_eye;
            let age = GetTickCount().wrapping_sub(camera_tick);
            if !camera_known || !camera_matches_visibility_planes(task_planes, &camera_eye, age, 1.0)
            {
                return VisibilityReject::Camera;
            }
            if !make_local_visibility_planes(task_planes, &camera_eye, NEARBY_RADIUS.load(Ordering::Relaxed) as f32) {
                return VisibilityReject::InvalidPlanes;
            }
        } else if !expand_visibility_planes(
            task_planes,
            planes,
            MARGIN_UNITS.load(Ordering::Relaxed) as f32,
        ) {
            return VisibilityReject::InvalidPlanes;
        }
        *(copy.as_mut_ptr().add(0x0c) as *mut *mut u32) = scratch;
        VisibilityReject::None
    });
    res.unwrap_or(VisibilityReject::MemoryFault)
}

unsafe fn expand_task(
    task: *mut c_void,
    context: *mut c_void,
    copy: &mut [u8; 0xb0],
    scratch: &[u32; 128],
    count: u32,
    fault: &mut bool,
    active_mode: i32,
) -> u32 {
    let res = seh_try(|| -> u32 {
        let orig: TestVisibilityFn = std::mem::transmute(ORIG_VISIBILITY.load(Ordering::Acquire));
        orig(copy.as_mut_ptr().cast(), context);
        let output_ptr = *((task as *const u8).add(0x0c) as *const *mut u32);
        FRUSTUM_CALLS.fetch_add(1, Ordering::Relaxed);
        let words = ((count + 31) / 32) as usize;
        let output = std::slice::from_raw_parts_mut(output_ptr, words);
        if active_mode == 2 {
            let bounds_ptr = *(copy.as_ptr().add(0x10) as *const *const f32);
            let bounds = std::slice::from_raw_parts(bounds_ptr, (count as usize) * 6);
            let camera_eye = (*(&raw const EXPANSION_STATE)).camera_eye;
            merge_nearby_visibility(
                output,
                scratch,
                bounds,
                count,
                &camera_eye,
                NEARBY_RADIUS.load(Ordering::Relaxed) as f32,
                MAX_ADDED_PER_TASK.load(Ordering::Relaxed),
            )
        } else {
            merge_visibility_margin(
                output,
                scratch,
                count,
                MAX_ADDED_PER_TASK.load(Ordering::Relaxed),
            )
        }
    });
    match res {
        Ok(added) => added,
        Err(()) => {
            *fault = true;
            0
        }
    }
}

unsafe fn run_smart360_task(
    task: *mut c_void,
    context: *mut c_void,
    orig: TestVisibilityFn,
) {
    // Do not spin Smart 360° behind-camera culling in menus or loading screens when no fresh
    // valid gameplay camera exists (prevents idle CPU burn and `cameraAge=4294967295` spam).
    let camera_fresh = if WORLD_CAMERA_ACTIVE.load(Ordering::Relaxed) {
        let now = GetTickCount();
        let state = FULL_STATE.read();
        state.full_eye_known && now.wrapping_sub(state.full_eye_tick) <= 2000
    } else {
        false
    };
    if !camera_fresh {
        forget_full_task(task);
        orig(task, context);
        return;
    }

    forget_full_task(task);
    let mut copy = TaskCopy([0u8; 0xb0]);
    let mut info = FullTask::EMPTY;
    if !prepare_full_task(task, &mut copy.0, &mut info, false) {
        orig(task, context);
        return;
    }

    // 1. Run the native SIMD frustum culler first so the primary camera frustum is 100% lossless.
    orig(task, context);

    let mut t0: i64 = 0;
    let mut t1: i64 = 0;
    QueryPerformanceCounter(&mut t0);

    let plane_slice = std::slice::from_raw_parts(copy.0.as_ptr().add(0x18) as *const f32, 24);
    let Some(camera) = extract_smart360_camera(plane_slice) else {
        FULL_INVALID.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let cfg = *SMART360_CONFIG.read();
    let sun = if cfg.sun_aware {
        current_sun_pose().map(|p| Smart360Sun {
            ray: p.ray,
            elevation_deg: p.elevation,
        })
    } else {
        None
    };

    let input_ptr = *(copy.0.as_ptr().add(0x08) as *const *const u32);
    let output_ptr = info.output as *mut u32;
    let bounds_ptr = info.bounds as *const f32;
    let min_size = *(copy.0.as_ptr().add(0xac) as *const f32);
    let count = info.count;
    let words = ((count + 31) / 32) as usize;

    // SEH skips Rust destructors inside its callback. Keep the lock and temporary masks here.
    let mut rt = SMART360_RUNTIME.write();
    let slot_idx = rt.slots.iter().position(|s| !s.in_use);
    let temp_words = if slot_idx.is_some() { 0 } else { words };
    let mut native_copy = vec![0u32; temp_words];
    let mut extra_tmp = vec![0u32; temp_words];
    let eval_res = seh_try(|| {
        let output_slice = std::slice::from_raw_parts_mut(output_ptr, words);
        let bounds_slice = std::slice::from_raw_parts(bounds_ptr, (count as usize) * 6);

        // When the task requests a non-zero native min_size filter, run the engine's exact
        // native plane_count=0 pass into a reusable scratch mask so Smart 360° never revives
        // sub-min_size micro-candidates.
        let use_min_size_mask = min_size > 0.0;
        if use_min_size_mask {
            if rt.min_size_scratch.len() < words {
                rt.min_size_scratch.resize(words, 0);
            }
            let mut size_copy = copy;
            *(size_copy.0.as_mut_ptr().add(0xa8) as *mut u32) = 0;
            *(size_copy.0.as_mut_ptr().add(0x0c) as *mut *mut u32) =
                rt.min_size_scratch.as_mut_ptr();
            orig(size_copy.0.as_mut_ptr().cast(), context);
        }

        let (stats, claimed_slot) = if let Some(idx) = slot_idx {
            let Smart360Runtime {
                history,
                slots,
                min_size_scratch,
            } = &mut *rt;
            let active_slice = if use_min_size_mask {
                &min_size_scratch[..words]
            } else {
                std::slice::from_raw_parts(input_ptr, words)
            };
            let slot = &mut slots[idx];
            if slot.native_visible.len() < words {
                slot.native_visible.resize(words, 0);
            }
            if slot.smart_extra.len() < words {
                slot.smart_extra.resize(words, 0);
            }
            slot.native_visible[..words].copy_from_slice(output_slice);
            slot.smart_extra[..words].fill(0);
            let stats = evaluate_smart360_candidates(
                active_slice,
                &slot.native_visible[..words],
                bounds_slice,
                count,
                &camera,
                sun,
                &cfg,
                Some(history),
                info.tick,
                info.bounds,
                output_slice,
                &mut slot.smart_extra[..words],
            );
            slot.in_use = true;
            slot.words = words;
            (stats, idx as u16)
        } else {
            // Fallback when all 16 occlusion slots are busy: evaluate into temporary scratch
            // and let occlusion bypass for this task so no Smart 360° geometry is lost.
            let Smart360Runtime {
                history,
                min_size_scratch,
                ..
            } = &mut *rt;
            let active_slice = if use_min_size_mask {
                &min_size_scratch[..words]
            } else {
                std::slice::from_raw_parts(input_ptr, words)
            };
            native_copy.copy_from_slice(output_slice);
            let stats = evaluate_smart360_candidates(
                active_slice,
                &native_copy,
                bounds_slice,
                count,
                &camera,
                sun,
                &cfg,
                Some(history),
                info.tick,
                info.bounds,
                output_slice,
                &mut extra_tmp,
            );
            (stats, u16::MAX)
        };
        (stats, claimed_slot)
    });
    if eval_res.is_err() {
        rt.history.invalidate();
    }
    drop(rt);

    QueryPerformanceCounter(&mut t1);
    let freq = CLOCK_FREQUENCY.load(Ordering::Relaxed);
    if freq > 0 && t1 > t0 {
        let us = (((t1 - t0) as f64) * 1_000_000.0 / (freq as f64)) as u64;
        S360_CULLING_CPU_US.fetch_add(us, Ordering::Relaxed);
    }

    match eval_res {
        Ok((stats, claimed_slot)) => {
            info.smart_slot = claimed_slot;
            remember_full_task(info);
            FULL_CALLS.fetch_add(1, Ordering::Relaxed);
            FULL_CANDIDATES.fetch_add(count, Ordering::Relaxed);
            S360_TOTAL_CANDIDATES.fetch_add(stats.total_candidates, Ordering::Relaxed);
            S360_VISIBLE_CANDIDATES.fetch_add(stats.visible_candidates, Ordering::Relaxed);
            S360_REFLECTION_CANDIDATES.fetch_add(stats.reflection_candidates, Ordering::Relaxed);
            S360_SHADOW_CASTERS.fetch_add(stats.shadow_casters, Ordering::Relaxed);
            S360_EMISSIVE_CANDIDATES.fetch_add(stats.emissive_candidates, Ordering::Relaxed);
            S360_REJECTED_DISTANCE.fetch_add(stats.rejected_by_distance, Ordering::Relaxed);
            S360_REJECTED_SIZE.fetch_add(stats.rejected_by_size, Ordering::Relaxed);
            S360_REJECTED_CONTRIBUTION.fetch_add(stats.rejected_by_contribution, Ordering::Relaxed);
            S360_INVALID_BOUNDS.fetch_add(stats.invalid_bounds, Ordering::Relaxed);
            S360_CACHE_HITS.fetch_add(stats.cache_hits, Ordering::Relaxed);
            S360_CACHE_MISSES.fetch_add(stats.cache_misses, Ordering::Relaxed);
        }
        Err(()) => {
            FAULTS.fetch_add(1, Ordering::Relaxed);
            MODE.store(0, Ordering::Relaxed);
        }
    }
}

unsafe fn write_full_visibility_mask(
    copy: &mut TaskCopy,
    info: &FullTask,
    context: *mut c_void,
    orig: TestVisibilityFn,
) -> Result<bool, ()> {
    let input = *(copy.0.as_ptr().add(0x08) as *const *const u32);
    let bytes = ((info.count + 31) / 32) as usize * std::mem::size_of::<u32>();
    let min_size = *(copy.0.as_ptr().add(0xac) as *const f32);
    if min_size == 0.0
        && (input as usize).abs_diff(info.output) >= bytes
        && seh_try(|| copy_visibility_candidates(input, info.output as *mut u32, info.count))
            .unwrap_or(false)
    {
        return Ok(true);
    }

    // The native zero-plane pass overwrites the mask, including after a partial copy.
    seh_try(|| orig(copy.0.as_mut_ptr().cast(), context)).map(|()| false)
}

#[cfg(test)]
mod full_visibility_mask_tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;

    unsafe extern "C" fn faulting_native(_task: *mut c_void, context: *mut c_void) {
        *context.cast::<u32>() += 1;
        RaiseException(0xe000_0001, 0, 0, std::ptr::null());
    }

    #[test]
    fn copies_the_mask_or_calls_native_once() {
        let input = [u32::MAX; 2];
        let mut output = [0u32; 2];
        let mut copy = TaskCopy([0u8; 0xb0]);
        let mut info = FullTask::EMPTY;
        info.count = 33;
        info.output = output.as_mut_ptr() as usize;
        let mut calls = 0u32;
        let context = (&mut calls as *mut u32).cast();
        unsafe {
            *copy.0.as_mut_ptr().add(0x08).cast::<*const u32>() = input.as_ptr();
            assert_eq!(
                write_full_visibility_mask(&mut copy, &info, context, faulting_native),
                Ok(true)
            );
            assert_eq!(output, [u32::MAX, 1]);
            assert_eq!(calls, 0);

            // Overlapping masks take the native path. Its exception must not lead to a retry.
            *copy.0.as_mut_ptr().add(0x08).cast::<*const u32>() = output.as_ptr();
            assert_eq!(
                write_full_visibility_mask(&mut copy, &info, context, faulting_native),
                Err(())
            );
            assert_eq!(calls, 1);
        }
    }
}

unsafe extern "C" fn visibility_hook(task: *mut c_void, context: *mut c_void) {
    let orig: TestVisibilityFn = std::mem::transmute(ORIG_VISIBILITY.load(Ordering::Acquire));
    let mode = MODE.load(Ordering::Relaxed);
    if mode == 3 {
        forget_full_task(task);
        let mut copy = TaskCopy([0u8; 0xb0]);
        let mut info = FullTask::EMPTY;
        if prepare_full_task(task, &mut copy.0, &mut info, true) {
            match write_full_visibility_mask(&mut copy, &info, context, orig) {
                Ok(true) => {
                    FULL_MASK_COPIES.fetch_add(1, Ordering::Relaxed);
                }
                Ok(false) => {}
                Err(()) => {
                    FAULTS.fetch_add(1, Ordering::Relaxed);
                    MODE.store(0, Ordering::Relaxed);
                    return;
                }
            }
            remember_full_task(info);
            FULL_CALLS.fetch_add(1, Ordering::Relaxed);
            FULL_CANDIDATES.fetch_add(info.count, Ordering::Relaxed);
            return;
        }
        orig(task, context);
        return;
    }
    if mode == 4 && SMART360_ENABLED.load(Ordering::Relaxed) {
        run_smart360_task(task, context, orig);
        return;
    }

    orig(task, context);
    let active_mode = MODE.load(Ordering::Relaxed);
    if active_mode == 0 {
        return;
    }
    if EXPANSION_BUSY.swap(true, Ordering::Acquire) {
        BUDGET_SKIPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }

    let mut copy = TaskCopy([0u8; 0xb0]);
    let mut scratch = [0u32; 128];
    let mut count = 0u32;
    let reason = prepare_expanded_task(task, &mut copy.0, scratch.as_mut_ptr(), &mut count, active_mode);
    let eligible = reason == VisibilityReject::None;
    let admitted = (*(&raw mut EXPANSION_STATE)).frame_budget.admit(eligible);
    if !admitted {
        if !eligible {
            REJECTED.fetch_add(1, Ordering::Relaxed);
            let idx = reason as usize;
            if idx < REJECT_REASONS.len() {
                REJECT_REASONS[idx].fetch_add(1, Ordering::Relaxed);
            }
            if reason == VisibilityReject::MemoryFault {
                FAULTS.fetch_add(1, Ordering::Relaxed);
                MODE.store(0, Ordering::Relaxed);
            }
        } else {
            BUDGET_SKIPPED.fetch_add(1, Ordering::Relaxed);
        }
        EXPANSION_BUSY.store(false, Ordering::Release);
        return;
    }

    let mut start: i64 = 0;
    let mut end: i64 = 0;
    QueryPerformanceCounter(&mut start);
    let mut fault = false;
    let added = expand_task(task, context, &mut copy.0, &scratch, count, &mut fault, active_mode);
    ADDED_OBJECTS.fetch_add(added, Ordering::Relaxed);
    QueryPerformanceCounter(&mut end);
    let freq = CLOCK_FREQUENCY.load(Ordering::Relaxed);
    let elapsed = if freq > 0 {
        ((end - start) as f64) * 1000.0 / (freq as f64)
    } else {
        0.5
    };
    (*(&raw mut EXPANSION_STATE)).frame_budget.finish(elapsed);
    let extra_us = (elapsed * 1000.0).clamp(0.0, 1_000_000.0) as u32;
    EXTRA_MICROSECONDS.fetch_add(extra_us, Ordering::Relaxed);
    if fault {
        FAULTS.fetch_add(1, Ordering::Relaxed);
        MODE.store(0, Ordering::Relaxed);
    }
    EXPANSION_BUSY.store(false, Ordering::Release);
}

pub fn publish_engine_visibility_eye(eye: &[f32; 3]) -> bool {
    for &v in eye {
        if !v.is_finite() || v.abs() > 1_000_000.0 {
            return false;
        }
    }
    let now = unsafe { GetTickCount() };
    {
        let mut state = FULL_STATE.write();
        state.full_eye = *eye;
        state.full_eye_tick = now;
        state.full_eye_known = true;
    }
    if EXPANSION_BUSY.swap(true, Ordering::Acquire) {
        return false;
    }
    unsafe {
        EXPANSION_STATE.camera_eye = *eye;
        EXPANSION_STATE.camera_tick = GetTickCount();
        EXPANSION_STATE.camera_known = true;
    }
    EXPANSION_BUSY.store(false, Ordering::Release);
    true
}

pub fn engine_visibility_frame() {
    if !EXPANSION_BUSY.swap(true, Ordering::Acquire) {
        unsafe {
            EXPANSION_STATE.frame_budget = VisibilityFrameBudget::default();
        }
        EXPANSION_BUSY.store(false, Ordering::Release);
    }
}

/// # Safety
/// The engine must remain loaded and the RVAs must come from resolving this image
/// before its game code was patched.
pub unsafe fn install_engine_visibility_hooks(engine: HMODULE, layout: &VisibilityLayout) -> bool {
    if engine.is_null() || INSTALLED.load(Ordering::Acquire) {
        return INSTALLED.load(Ordering::Acquire);
    }
    let base = engine as *const u8;
    unsafe {
        let a = base.add(layout.visibility_rva) as *mut c_void;
        let b = base.add(layout.occlusion_rva) as *mut c_void;
        let c = base.add(layout.sphere_rva) as *mut c_void;
        let d = base.add(layout.create_rva) as *mut c_void;
        let e = base.add(layout.combined_rva) as *mut c_void;

        let mut freq: i64 = 0;
        if QueryPerformanceFrequency(&mut freq) == 0 || freq <= 0 {
            return false;
        }
        CLOCK_FREQUENCY.store(freq, Ordering::Relaxed);

        let (mut oa, mut ob, mut oc, mut od, mut oe) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if crate::ffi::minhook::create_tracked("Visibility worker", a, visibility_hook as *mut c_void, &mut oa) != MH_OK {
            return false;
        }
        if crate::ffi::minhook::create_tracked("Occlusion", b, occlusion_hook as *mut c_void, &mut ob) != MH_OK {
            MH_RemoveHook(a);
            return false;
        }
        if crate::ffi::minhook::create_tracked("Lighting sphere", c, proto_hook_lighting_sphere as *mut c_void, &mut oc) != MH_OK {
            MH_RemoveHook(a);
            MH_RemoveHook(b);
            return false;
        }
        if crate::ffi::minhook::create_tracked("Create visibility", d, proto_hook_create_visibility as *mut c_void, &mut od) != MH_OK {
            MH_RemoveHook(a);
            MH_RemoveHook(b);
            MH_RemoveHook(c);
            return false;
        }
        if crate::ffi::minhook::create_tracked("Create combined visibility", e, proto_hook_create_combined_visibility as *mut c_void, &mut oe) != MH_OK {
            MH_RemoveHook(a);
            MH_RemoveHook(b);
            MH_RemoveHook(c);
            MH_RemoveHook(d);
            return false;
        }

        ORIG_VISIBILITY.store(oa, Ordering::Release);
        ORIG_OCCLUSION.store(ob, Ordering::Release);
        ORIG_SPHERE.store(oc, Ordering::Release);
        ORIG_CREATE.store(od, Ordering::Release);
        ORIG_COMBINED_CREATE.store(oe, Ordering::Release);

        LIGHT_PREP_RETURN_0.store(base.add(layout.prep_call_a_rva + 5) as usize, Ordering::Relaxed);
        LIGHT_PREP_RETURN_1.store(base.add(layout.prep_call_b_rva + 5) as usize, Ordering::Relaxed);
        RENDERER_CREATE_RETURN_0.store(
            base.add(layout.renderer_call_a_rva + 5) as usize,
            Ordering::Relaxed,
        );
        RENDERER_CREATE_RETURN_1.store(
            base.add(layout.renderer_call_b_rva + 5) as usize,
            Ordering::Relaxed,
        );
        MAIN_RENDERER_CREATE_RETURN.store(
            base.add(layout.main_renderer_call_rva + 5) as usize,
            Ordering::Relaxed,
        );

        if crate::ffi::minhook::enable_tracked("Lighting sphere", c) != MH_OK
            || crate::ffi::minhook::enable_tracked("Create visibility", d) != MH_OK
            || crate::ffi::minhook::enable_tracked("Create combined visibility", e) != MH_OK
            || crate::ffi::minhook::enable_tracked("Visibility worker", a) != MH_OK
            || crate::ffi::minhook::enable_tracked("Occlusion", b) != MH_OK
        {
            for target in [a, b, c, d, e] {
                MH_DisableHook(target);
                MH_RemoveHook(target);
            }
            return false;
        }

        INSTALLED.store(true, Ordering::Release);
        log_msg!(
            "[V41-CULL] Verified main combined + alternate renderer task creation, frustum/occlusion/light preparation ready. F6: Native (0) <-> Smart 360 (4); initial mode={}\n",
            MODE.load(Ordering::Relaxed)
        );
        true
    }
}

pub fn configure_engine_visibility(value: i32, margin: u32, max_added: u32, radius: u32) {
    MARGIN_UNITS.store(margin.clamp(1, 20), Ordering::Relaxed);
    MAX_ADDED_PER_TASK.store(max_added.clamp(1, 32), Ordering::Relaxed);
    NEARBY_RADIUS.store(radius.clamp(4, 64), Ordering::Relaxed);
    let mode = if value == 4 && SMART360_ENABLED.load(Ordering::Relaxed) {
        4
    } else if (1..=3).contains(&value) {
        value
    } else {
        0
    };
    MODE.store(mode, Ordering::Relaxed);
    {
        let mut state = FULL_STATE.write();
        state.full_tasks = [FullTask::EMPTY; 256];
        state.queued_views = [QueuedView::EMPTY; 256];
    }
    {
        let mut rt = SMART360_RUNTIME.write();
        rt.history.invalidate();
        for s in &mut rt.slots {
            s.in_use = false;
            s.words = 0;
        }
    }
    let max_a = MAX_ADDED_PER_TASK.load(Ordering::Relaxed);
    log_msg!(
        "[V38-CULL] Requested mode={} installed={} margin={} maxAddedPerTask={} maxAddedPerFrame={} radius={} (0 original, 1 margin, 2 nearby360, 3 full 360, 4 smart360)\n",
        MODE.load(Ordering::Relaxed),
        INSTALLED.load(Ordering::Relaxed) as i32,
        MARGIN_UNITS.load(Ordering::Relaxed),
        max_a,
        4 * max_a,
        NEARBY_RADIUS.load(Ordering::Relaxed)
    );
}

pub fn engine_visibility_mode() -> i32 {
    MODE.load(Ordering::Relaxed)
}

pub fn toggle_engine_visibility() {
    if !INSTALLED.load(Ordering::Relaxed) {
        log_msg!("[V24-CULL] F6 ignored: no verified hook\n");
        return;
    }
    let next = next_f6_visibility_mode(
        MODE.load(Ordering::Relaxed),
        SMART360_ENABLED.load(Ordering::Relaxed),
    );
    configure_engine_visibility(
        next,
        MARGIN_UNITS.load(Ordering::Relaxed),
        MAX_ADDED_PER_TASK.load(Ordering::Relaxed),
        NEARBY_RADIUS.load(Ordering::Relaxed),
    );
}

pub fn report_engine_visibility() {
    if SMART360_DIAGNOSTICS.load(Ordering::Relaxed) {
        let total = S360_TOTAL_CANDIDATES.swap(0, Ordering::Relaxed);
        let visible = S360_VISIBLE_CANDIDATES.swap(0, Ordering::Relaxed);
        let refl = S360_REFLECTION_CANDIDATES.swap(0, Ordering::Relaxed);
        let shadow = S360_SHADOW_CASTERS.swap(0, Ordering::Relaxed);
        let emissive = S360_EMISSIVE_CANDIDATES.swap(0, Ordering::Relaxed);
        let lights = S360_PRESERVED_LIGHTS.swap(0, Ordering::Relaxed);
        let rej_dist = S360_REJECTED_DISTANCE.swap(0, Ordering::Relaxed);
        let rej_size = S360_REJECTED_SIZE.swap(0, Ordering::Relaxed);
        let rej_contrib = S360_REJECTED_CONTRIBUTION.swap(0, Ordering::Relaxed);
        let invalid = S360_INVALID_BOUNDS.swap(0, Ordering::Relaxed);
        let skipped = S360_NATIVE_PASSES_SKIPPED.swap(0, Ordering::Relaxed);
        let hits = S360_CACHE_HITS.swap(0, Ordering::Relaxed);
        let misses = S360_CACHE_MISSES.swap(0, Ordering::Relaxed);
        let cpu_ms = S360_CULLING_CPU_US.swap(0, Ordering::Relaxed) as f64 / 1000.0;
        let draws = S360_SUBMITTED_DRAWS.swap(0, Ordering::Relaxed);
        let prims = S360_SUBMITTED_PRIMITIVES.swap(0, Ordering::Relaxed);
        let depth_offscreen = S360_DEPTH_OFFSCREEN_SKIPPED.swap(0, Ordering::Relaxed);
        let depth_small = S360_DEPTH_SMALL_SKIPPED.swap(0, Ordering::Relaxed);
        let depth_prims = S360_DEPTH_PRIMS_SKIPPED.swap(0, Ordering::Relaxed);
        let rear_particles = S360_REAR_PARTICLES_CULLED.swap(0, Ordering::Relaxed);
        log_msg!(
            "[V56-SMART360] mode={} TotalCandidates={} VisibleCandidates={} ReflectionCandidates={} ShadowCasters={} EmissiveCandidates={} PreservedLights={} RejectedByDistance={} RejectedBySize={} RejectedByContribution={} InvalidBounds={} NativePassesSkipped={} VisibilityCacheHits={} VisibilityCacheMisses={} CullingCpuTime={:.3}ms SubmittedDrawCalls={} SubmittedPrimitives={}\n",
            MODE.load(Ordering::Relaxed),
            total,
            visible,
            refl,
            shadow,
            emissive,
            lights,
            rej_dist,
            rej_size,
            rej_contrib,
            invalid,
            skipped,
            hits,
            misses,
            cpu_ms,
            draws,
            prims
        );
        log_msg!(
            "[V57-DEPTH-SKIP] offscreenSkipped={} smallSkipped={} primsSkipped={} rearParticlesCulled={}\n",
            depth_offscreen,
            depth_small,
            depth_prims,
            rear_particles
        );
    }
    log_msg!("[V51-FULL-MASK] copied={}\n", FULL_MASK_COPIES.swap(0, Ordering::Relaxed));
    log_msg!(
        "[V41-MAIN-QUEUE] queued={} rejected={}\n",
        MAIN_RENDERER_QUEUED.swap(0, Ordering::Relaxed),
        MAIN_RENDERER_REJECTED.swap(0, Ordering::Relaxed)
    );
    log_msg!(
        "[V41-RENDER-QUEUE] queued={} nativeOrAuxiliary={} unmatchedWorker={} queueFull={}\n",
        RENDERER_QUEUED.swap(0, Ordering::Relaxed),
        RENDERER_REJECTED.swap(0, Ordering::Relaxed),
        QUEUE_MISS.swap(0, Ordering::Relaxed),
        QUEUE_FULL.swap(0, Ordering::Relaxed)
    );
    log_msg!(
        "[V39-LIGHT-PREP] tested={} addedBehindCamera={}\n",
        LIGHT_PREP_TESTS.swap(0, Ordering::Relaxed),
        LIGHT_PREP_ADDED.swap(0, Ordering::Relaxed)
    );
    let (sample_count, samples) = {
        let mut state = FULL_STATE.write();
        let n = state.full_sample_count;
        let copy = state.full_samples;
        state.full_sample_count = 0;
        (n, copy)
    };
    for s in samples.iter().take(sample_count) {
        if s.age == u32::MAX {
            log_msg!(
                "[V38-VIEW-SAMPLE] count={} planes={} minSize={:.6} cameraAge=unknown accepted={} eyePlaneDistances={:.3},{:.3},{:.3},{:.3},{:.3},{:.3}\n",
                s.count, s.planes, s.size, s.accepted,
                s.distances[0], s.distances[1], s.distances[2], s.distances[3], s.distances[4], s.distances[5]
            );
        } else {
            log_msg!(
                "[V38-VIEW-SAMPLE] count={} planes={} minSize={:.6} cameraAge={} accepted={} eyePlaneDistances={:.3},{:.3},{:.3},{:.3},{:.3},{:.3}\n",
                s.count, s.planes, s.size, s.age, s.accepted,
                s.distances[0], s.distances[1], s.distances[2], s.distances[3], s.distances[4], s.distances[5]
            );
        }
    }
    log_msg!(
        "[V41-FULLVIEW] mode={} tasks={} inputCandidates={} occlusionBypass={} invalidTasks={} registryFull={}\n",
        MODE.load(Ordering::Relaxed),
        FULL_CALLS.swap(0, Ordering::Relaxed),
        FULL_CANDIDATES.swap(0, Ordering::Relaxed),
        FULL_OCCLUSION.swap(0, Ordering::Relaxed),
        FULL_INVALID.swap(0, Ordering::Relaxed),
        FULL_REGISTRY_MISS.swap(0, Ordering::Relaxed)
    );
    log_msg!(
        "[V24-CULL] mode={} installed={} expandedTasks={} addedCandidates={} rejected={} budgetSkipped={} faults={} extraCpuUs={}\n",
        MODE.load(Ordering::Relaxed),
        INSTALLED.load(Ordering::Relaxed) as i32,
        FRUSTUM_CALLS.swap(0, Ordering::Relaxed),
        ADDED_OBJECTS.swap(0, Ordering::Relaxed),
        REJECTED.swap(0, Ordering::Relaxed),
        BUDGET_SKIPPED.swap(0, Ordering::Relaxed),
        FAULTS.swap(0, Ordering::Relaxed),
        EXTRA_MICROSECONDS.swap(0, Ordering::Relaxed)
    );
    log_msg!(
        "[V24-CULL-REJECT] task={} count={} planes={} output={} invalidPlanes={} memory={} camera={} bounds={}\n",
        REJECT_REASONS[1].swap(0, Ordering::Relaxed),
        REJECT_REASONS[2].swap(0, Ordering::Relaxed),
        REJECT_REASONS[3].swap(0, Ordering::Relaxed),
        REJECT_REASONS[4].swap(0, Ordering::Relaxed),
        REJECT_REASONS[5].swap(0, Ordering::Relaxed),
        REJECT_REASONS[6].swap(0, Ordering::Relaxed),
        REJECT_REASONS[7].swap(0, Ordering::Relaxed),
        REJECT_REASONS[8].swap(0, Ordering::Relaxed)
    );
}
