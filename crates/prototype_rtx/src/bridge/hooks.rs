use crate::bridge::api_atmosphere::{
    observe_world_fog_once, reset_api_atmosphere, update_api_atmosphere,
};
use crate::bridge::api_camera::{reset_api_camera, update_api_camera};
use crate::bridge::api_lights::{reset_api_lights, update_api_lights};
use crate::bridge::particle_probe::initialize_particle_probe;
use crate::bridge::particle_query_replay::{
    initialize_particle_query_replay, is_particle_query_replay, shutdown_particle_query_replay,
};
use crate::bridge::remix_api_client::{record_frame_tick, report_remix_api_telemetry};
use crate::bridge::render_performance::{
    render_optimizations_enabled, render_performance_frame, reset_render_performance, DrawPhase,
    RenderDrawSample,
};
use crate::bridge::submission_diagnostics::{
    initialize_submission_diagnostics, shutdown_submission_diagnostics,
    submission_diagnostics_frame, submission_order,
};
use crate::bridge::texture_bridge::{
    can_skip_native_shadow_draw, configure_depth_batching, end_depth_batch,
    initialize_texture_bridge, is_current_depth_disabled_world_effect, match_native_shadow_draw,
    read_current_shader_matrices, reset_texture_bridge, texture_bridge_capture_active,
    texture_bridge_frame, warmup_texture_bridge_effects, DepthColorDraw, DepthDecision,
    DrawCallInfo, MaterialDrawScope, ShaderMatrices,
};
use crate::bridge::vertex_range_guard::{
    initialize_vertex_range_guard, invalidate_vertex_range_shadow_state, reset_vertex_range_guard,
    shutdown_vertex_range_guard, vertex_range_guard_frame, VertexRangeGuard,
};
use crate::engine::main_camera::{
    current_main_renderer_camera, invalidate_main_renderer_camera,
    report_main_renderer_camera,
};
use crate::engine::visibility::{
    publish_engine_visibility_eye, record_native_pass_skipped, record_submitted_draw,
    set_world_camera_active,
};
use crate::ffi::d3d9::{
    com_add_ref, com_release, com_vtable, dev_get_back_buffer, dev_get_creation_parameters,
    dev_get_render_state, dev_get_render_target, dev_get_vertex_declaration, dev_get_viewport,
    failed, succeeded, surf_get_desc, vdecl_get_declaration, ComRef, D3DBACKBUFFER_TYPE_MONO,
    D3DCOLOR, D3DDECLUSAGE_POSITIONT, D3DDEVICE_CREATION_PARAMETERS, D3DFMT_A16B16G16R16F,
    D3DFMT_UNKNOWN, D3DFORMAT, D3DMATRIX, D3DPRESENT_PARAMETERS, D3DPRIMITIVETYPE,
    D3DPT_TRIANGLEFAN, D3DPT_TRIANGLELIST, D3DPT_TRIANGLESTRIP, D3DRECT, D3DRS_COLORWRITEENABLE,
    D3DRS_ZENABLE, D3DSURFACE_DESC, D3DTEXTUREFILTERTYPE, D3DUSAGE_RENDERTARGET, D3DVERTEXELEMENT9,
    D3DVIEWPORT9, D3DZB_FALSE, D3DZB_TRUE, DWORD, E_FAIL, HRESULT, IDirect3DDevice9,
    IDirect3DSurface9, IDirect3DVertexBuffer9, IDirect3DVertexDeclaration9, IDirect3DVertexShader9,
    INT, MAXD3DDECLLENGTH, S_OK, UINT,
};
use crate::ffi::minhook::{
    MH_CreateHook, MH_DisableHook, MH_EnableHook, MH_RemoveHook, MH_ALL_HOOKS, MH_OK,
};
use crate::log_msg;
use crate::math::camera_cache::CameraRecoveryCache;
use crate::math::camera_math::{
    camera_matches_wvp, matches_main_renderer_camera, recover_camera, recover_world_for_camera,
    recover_world_with_draw_depth, RecoveredCamera, ViewInverseCache,
};
use crate::math::matrix;
use crate::policy::material_policy::is_horizontal_fov_valid;
use crate::policy::visibility_policy::world_pos_if_placed;
use crate::scopes::draw_state_scope::CameraTransformScope;
use crate::sync::SrwLock;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::RECT;

pub static G_DEVICE: AtomicPtr<IDirect3DDevice9> = AtomicPtr::new(std::ptr::null_mut());

#[inline]
pub fn active_device() -> *mut IDirect3DDevice9 {
    G_DEVICE.load(Ordering::Acquire)
}


type DrawPrimitiveFn =
    unsafe extern "system" fn(*mut IDirect3DDevice9, D3DPRIMITIVETYPE, UINT, UINT) -> HRESULT;
type DrawIndexedPrimitiveFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    D3DPRIMITIVETYPE,
    INT,
    UINT,
    UINT,
    UINT,
    UINT,
) -> HRESULT;
type DrawPrimitiveUpFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    D3DPRIMITIVETYPE,
    UINT,
    *const c_void,
    UINT,
) -> HRESULT;
type DrawIndexedPrimitiveUpFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    D3DPRIMITIVETYPE,
    UINT,
    UINT,
    UINT,
    *const c_void,
    D3DFORMAT,
    *const c_void,
    UINT,
) -> HRESULT;
type ResetFn =
    unsafe extern "system" fn(*mut IDirect3DDevice9, *mut D3DPRESENT_PARAMETERS) -> HRESULT;


static ORIG_DRAW_PRIM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_INDEXED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_PRIM_UP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_INDEXED_UP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_RESET: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static DEVICE_SUSPENDED: AtomicBool = AtomicBool::new(false);

static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);
static PUBLISHED_VIS_FRAME: AtomicU32 = AtomicU32::new(u32::MAX);

// Lock-free hot-path mirror values & counters to avoid per-draw SrwLock contention.
static MAIN_TARGET_WIDTH: AtomicU32 = AtomicU32::new(0);
static MAIN_TARGET_HEIGHT: AtomicU32 = AtomicU32::new(0);
static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);
static REMIX_READY: AtomicBool = AtomicBool::new(false);
static HAS_SHADER_CAMERA: AtomicBool = AtomicBool::new(false);
static DIRECT_CAMERA_DRAWS: AtomicU64 = AtomicU64::new(0);
static DIRECT_CAMERA_MISSES: AtomicU64 = AtomicU64::new(0);
static SHADER_CAMERAS: AtomicU64 = AtomicU64::new(0);
static ENGINE_MATCHES: AtomicU64 = AtomicU64::new(0);
static CAMERA_FAILURES: AtomicU64 = AtomicU64::new(0);
static CACHED_CAMERAS: AtomicU64 = AtomicU64::new(0);
static DRAW_DEPTH_CAMERAS: AtomicU64 = AtomicU64::new(0);
static UP_DRAWS: AtomicU64 = AtomicU64::new(0);
static UP_WORLD_DRAWS: AtomicU64 = AtomicU64::new(0);
static DIRECT_CACHE_FRAME: AtomicU32 = AtomicU32::new(u32::MAX);
static WORLD_DRAWS_THIS_FRAME: AtomicU64 = AtomicU64::new(0);
static NON_WORLD_FRAME_STREAK: AtomicU32 = AtomicU32::new(0);

// V59: Zero-bridge-call shadow tracking for RT0 & DepthStencilSurface (eliminates ~5,500-6,000
// `Device9Ex_GetRenderTarget` IPC calls/frame in `is_world_draw` and `match_native_shadow_draw`).
static SHADOW_RT0_VALID: AtomicBool = AtomicBool::new(false);
static SHADOW_RT0_PTR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SHADOW_RT0_WIDTH: AtomicU32 = AtomicU32::new(0);
static SHADOW_RT0_HEIGHT: AtomicU32 = AtomicU32::new(0);
static SHADOW_RT0_FORMAT: AtomicU32 = AtomicU32::new(0);
static SHADOW_RT0_USAGE: AtomicU32 = AtomicU32::new(0);
// A cached RT0 description is only reliable while SetRenderTarget is hooked.
static SHADOW_RT0_TRACKED: AtomicBool = AtomicBool::new(false);
static SHADOW_DS_VALID: AtomicBool = AtomicBool::new(false);
static SHADOW_DS_PTR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[inline]
pub fn invalidate_shadow_render_targets() {
    SHADOW_RT0_VALID.store(false, Ordering::Release);
    SHADOW_RT0_PTR.store(0, Ordering::Relaxed);
    SHADOW_DS_VALID.store(false, Ordering::Release);
    SHADOW_DS_PTR.store(0, Ordering::Relaxed);
}

#[inline]
pub unsafe fn get_shadow_rt0_desc(dev: *mut IDirect3DDevice9) -> Option<D3DSURFACE_DESC> {
    if SHADOW_RT0_TRACKED.load(Ordering::Acquire) && SHADOW_RT0_VALID.load(Ordering::Acquire) {
        let mut d = D3DSURFACE_DESC::default();
        d.width = SHADOW_RT0_WIDTH.load(Ordering::Relaxed);
        d.height = SHADOW_RT0_HEIGHT.load(Ordering::Relaxed);
        d.format = SHADOW_RT0_FORMAT.load(Ordering::Relaxed);
        d.usage = SHADOW_RT0_USAGE.load(Ordering::Relaxed);
        return Some(d);
    }
    let mut target: *mut IDirect3DSurface9 = std::ptr::null_mut();
    if failed(dev_get_render_target(dev, 0, &mut target)) || target.is_null() {
        return None;
    }
    let mut d = D3DSURFACE_DESC::default();
    let hr = surf_get_desc(target, &mut d);
    let ptr_addr = target as usize;
    com_release(target);
    if failed(hr) {
        return None;
    }
    SHADOW_RT0_PTR.store(ptr_addr, Ordering::Relaxed);
    SHADOW_RT0_WIDTH.store(d.width, Ordering::Relaxed);
    SHADOW_RT0_HEIGHT.store(d.height, Ordering::Relaxed);
    SHADOW_RT0_FORMAT.store(d.format, Ordering::Relaxed);
    SHADOW_RT0_USAGE.store(d.usage, Ordering::Relaxed);
    SHADOW_RT0_VALID.store(true, Ordering::Release);
    Some(d)
}

#[cfg(test)]
mod rt0_tracking_tests {
    use super::*;

    #[test]
    fn untracked_render_target_is_queried_again() {
        #[repr(C)]
        struct Surface { vtable: *const *mut c_void, width: u32 }
        #[repr(C)]
        struct Device { vtable: *const *mut c_void, surface: *mut Surface, gets: u32 }
        extern "system" fn release(_: *mut c_void) -> u32 { 1 }
        extern "system" fn get_desc(this: *mut c_void, out: *mut D3DSURFACE_DESC) -> HRESULT {
            unsafe { (*out).width = (*this.cast::<Surface>()).width; }
            0
        }
        extern "system" fn get_rt(this: *mut c_void, _: DWORD, out: *mut *mut IDirect3DSurface9) -> HRESULT {
            unsafe {
                let dev = &mut *this.cast::<Device>();
                dev.gets += 1;
                *out = dev.surface.cast();
            }
            0
        }
        let mut surface_vtable = [std::ptr::null_mut::<c_void>(); 13];
        surface_vtable[2] = release as *mut c_void;
        surface_vtable[12] = get_desc as *mut c_void;
        let mut device_vtable = [std::ptr::null_mut::<c_void>(); 39];
        device_vtable[38] = get_rt as *mut c_void;
        let mut surface = Surface { vtable: surface_vtable.as_ptr(), width: 320 };
        let mut device = Device { vtable: device_vtable.as_ptr(), surface: &raw mut surface, gets: 0 };
        let dev = (&raw mut device).cast::<IDirect3DDevice9>();
        SHADOW_RT0_TRACKED.store(false, Ordering::Release);
        invalidate_shadow_render_targets();
        assert_eq!(unsafe { get_shadow_rt0_desc(dev) }.unwrap().width, 320);
        surface.width = 640;
        std::hint::black_box(surface.width);
        assert_eq!(unsafe { get_shadow_rt0_desc(dev) }.unwrap().width, 640);
        assert_eq!(device.gets, 2);
        invalidate_shadow_render_targets();
    }
}

#[derive(Clone, Copy)]
struct PretransformedDeclEntry {
    decl: *mut IDirect3DVertexDeclaration9,
    pretransformed: bool,
}

unsafe impl Send for PretransformedDeclEntry {}

impl PretransformedDeclEntry {
    const fn empty() -> Self {
        Self {
            decl: std::ptr::null_mut(),
            pretransformed: false,
        }
    }
}

struct PretransformedCache {
    entries: [PretransformedDeclEntry; 64],
    count: usize,
}

static PRETRANSFORMED_CACHE: SrwLock<PretransformedCache> = SrwLock::new(PretransformedCache {
    entries: [PretransformedDeclEntry::empty(); 64],
    count: 0,
});

unsafe fn clear_pretransformed_cache() {
    let mut cache = PRETRANSFORMED_CACHE.write();
    for i in 0..cache.count {
        com_release(cache.entries[i].decl);
        cache.entries[i] = PretransformedDeclEntry::empty();
    }
    cache.count = 0;
}

struct HookState {
    remix_ready: bool,
    mat_view: D3DMATRIX,
    mat_proj: D3DMATRIX,
    mat_world: D3DMATRIX,
    raw_engine_view: D3DMATRIX,
    mat_ortho_ui: D3DMATRIX,
    cam_fov_x: f32,
    cam_aspect: f32,
    cam_near: f32,
    cam_far: f32,
    has_engine_camera: bool,
    main_target_width: UINT,
    main_target_height: UINT,
    frame_count: UINT,
    engine_frame: UINT,
    shader_frame: UINT,
    has_shader_camera: bool,
    engine_view_hits: u64,
    engine_setup_hits: u64,
    last_camera: RecoveredCamera,
    camera_samples: u32,
    device_hooks: Vec<usize>,
}

impl HookState {
    const fn new() -> Self {
        let zero = D3DMATRIX { m: [[0.0; 4]; 4] };
        Self {
            remix_ready: false,
            mat_view: zero,
            mat_proj: zero,
            mat_world: zero,
            raw_engine_view: zero,
            mat_ortho_ui: zero,
            cam_fov_x: 0.0,
            cam_aspect: 0.0,
            cam_near: 0.0,
            cam_far: 0.0,
            has_engine_camera: false,
            main_target_width: 0,
            main_target_height: 0,
            frame_count: 0,
            engine_frame: 0,
            shader_frame: 0,
            has_shader_camera: false,
            engine_view_hits: 0,
            engine_setup_hits: 0,
            last_camera: RecoveredCamera {
                view: zero,
                projection: zero,
                fov_y: 0.0,
                aspect: 0.0,
                near_z: 0.0,
                far_z: 0.0,
                reconstruction_error: 0.0,
            },
            camera_samples: 0,
            device_hooks: Vec::new(),
        }
    }
}

static STATE: SrwLock<HookState> = SrwLock::new(HookState::new());

thread_local! {
    static DRAW_DEPTH: Cell<u32> = const { Cell::new(0) };
    static CAMERA_RECOVERY_CACHE: RefCell<CameraRecoveryCache> = RefCell::new(CameraRecoveryCache::new());
    static VIEW_INVERSE: RefCell<ViewInverseCache> = RefCell::new(ViewInverseCache::default());
}

pub struct DrawDepthScope;
impl DrawDepthScope {
    pub fn enter() -> Self {
        DRAW_DEPTH.with(|c| c.set(c.get() + 1));
        Self
    }
}
impl Drop for DrawDepthScope {
    fn drop(&mut self) {
        DRAW_DEPTH.with(|c| c.set(c.get() - 1));
    }
}

pub fn enter_internal_draw() -> DrawDepthScope {
    DrawDepthScope::enter()
}

pub fn main_target_dimensions() -> (u32, u32) {
    (
        MAIN_TARGET_WIDTH.load(Ordering::Relaxed),
        MAIN_TARGET_HEIGHT.load(Ordering::Relaxed),
    )
}

macro_rules! define_depth_boundary {
    ($mod_name:ident, $slot:expr, ($($arg:ident : $ty:ty),*)) => {
        mod $mod_name {
            use super::*;
            type Method = unsafe extern "system" fn(*mut IDirect3DDevice9 $(, $ty)*) -> HRESULT;
            static NEXT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

            unsafe extern "system" fn call(device: *mut IDirect3DDevice9 $(, $arg: $ty)*) -> HRESULT {
                let next: Method = std::mem::transmute(NEXT.load(Ordering::Acquire));
                if device != active_device() {
                    return next(device $(, $arg)*);
                }
                let _order = submission_order().lock();
                if DEVICE_SUSPENDED.load(Ordering::Acquire) {
                    return next(device $(, $arg)*);
                }
                end_depth_batch();
                next(device $(, $arg)*)
            }

            pub unsafe fn install(table: *const *mut c_void, created: &mut Vec<*mut c_void>) -> bool {
                let target = *table.add($slot);
                let mut orig: *mut c_void = std::ptr::null_mut();
                let status = MH_CreateHook(target, call as *mut c_void, &mut orig);
                if status != MH_OK {
                    log_msg!("[V53-DEPTH] boundary slot {} unavailable ({})\n", $slot, status);
                    return false;
                }
                NEXT.store(orig, Ordering::Release);
                created.push(target);
                MH_EnableHook(target) == MH_OK
            }
        }
    };
}

define_depth_boundary!(boundary_end_scene, 42, ());

mod boundary_set_rt {
    use super::*;
    type Method =
        unsafe extern "system" fn(*mut IDirect3DDevice9, DWORD, *mut IDirect3DSurface9) -> HRESULT;
    static NEXT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    unsafe extern "system" fn call(
        device: *mut IDirect3DDevice9,
        idx: DWORD,
        surf: *mut IDirect3DSurface9,
    ) -> HRESULT {
        let next: Method = std::mem::transmute(NEXT.load(Ordering::Acquire));
        if device != active_device() {
            return next(device, idx, surf);
        }
        let _order = submission_order().lock();
        if DEVICE_SUSPENDED.load(Ordering::Acquire) {
            return next(device, idx, surf);
        }
        end_depth_batch();
        let hr = next(device, idx, surf);
        if succeeded(hr) && idx == 0 {
            if surf.is_null() {
                SHADOW_RT0_VALID.store(false, Ordering::Release);
                SHADOW_RT0_PTR.store(0, Ordering::Relaxed);
            } else {
                let addr = surf as usize;
                if !SHADOW_RT0_VALID.load(Ordering::Relaxed)
                    || SHADOW_RT0_PTR.load(Ordering::Relaxed) != addr
                {
                    let mut d = D3DSURFACE_DESC::default();
                    if succeeded(surf_get_desc(surf, &mut d)) {
                        SHADOW_RT0_PTR.store(addr, Ordering::Relaxed);
                        SHADOW_RT0_WIDTH.store(d.width, Ordering::Relaxed);
                        SHADOW_RT0_HEIGHT.store(d.height, Ordering::Relaxed);
                        SHADOW_RT0_FORMAT.store(d.format, Ordering::Relaxed);
                        SHADOW_RT0_USAGE.store(d.usage, Ordering::Relaxed);
                        SHADOW_RT0_VALID.store(true, Ordering::Release);
                    } else {
                        SHADOW_RT0_VALID.store(false, Ordering::Release);
                    }
                }
            }
        }
        hr
    }

    pub unsafe fn install(table: *const *mut c_void, created: &mut Vec<*mut c_void>) -> bool {
        let target = *table.add(37);
        let mut orig: *mut c_void = std::ptr::null_mut();
        let status = MH_CreateHook(target, call as *mut c_void, &mut orig);
        if status != MH_OK {
            log_msg!("[V53-DEPTH] boundary slot 37 unavailable ({})\n", status);
            return false;
        }
        NEXT.store(orig, Ordering::Release);
        created.push(target);
        MH_EnableHook(target) == MH_OK
    }
}

mod boundary_set_ds {
    use super::*;
    type Method =
        unsafe extern "system" fn(*mut IDirect3DDevice9, *mut IDirect3DSurface9) -> HRESULT;
    static NEXT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    unsafe extern "system" fn call(
        device: *mut IDirect3DDevice9,
        surf: *mut IDirect3DSurface9,
    ) -> HRESULT {
        let next: Method = std::mem::transmute(NEXT.load(Ordering::Acquire));
        if device != active_device() {
            return next(device, surf);
        }
        let hr = next(device, surf);
        if succeeded(hr) && !DEVICE_SUSPENDED.load(Ordering::Acquire) {
            SHADOW_DS_PTR.store(surf as usize, Ordering::Relaxed);
            SHADOW_DS_VALID.store(true, Ordering::Release);
        }
        hr
    }

    pub unsafe fn install(table: *const *mut c_void, created: &mut Vec<*mut c_void>) -> bool {
        let target = *table.add(39);
        let mut orig: *mut c_void = std::ptr::null_mut();
        let status = MH_CreateHook(target, call as *mut c_void, &mut orig);
        if status != MH_OK {
            log_msg!("[V59-RT-SHADOW] slot 39 unavailable ({})\n", status);
            return false;
        }
        NEXT.store(orig, Ordering::Release);
        created.push(target);
        MH_EnableHook(target) == MH_OK
    }
}
define_depth_boundary!(boundary_clear, 43, (count: DWORD, rects: *const D3DRECT, flags: DWORD, color: D3DCOLOR, z: f32, stencil: DWORD));
define_depth_boundary!(boundary_stretch_rect, 34, (src: *mut IDirect3DSurface9, src_r: *const RECT, dst: *mut IDirect3DSurface9, dst_r: *const RECT, filter: D3DTEXTUREFILTERTYPE));
define_depth_boundary!(boundary_color_fill, 35, (surf: *mut IDirect3DSurface9, rect: *const RECT, color: D3DCOLOR));
define_depth_boundary!(boundary_process_vertices, 85, (src_start: UINT, dst_idx: UINT, vcount: UINT, dst_vb: *mut IDirect3DVertexBuffer9, decl: *mut IDirect3DVertexDeclaration9, flags: DWORD));
define_depth_boundary!(boundary_rect_patch, 115, (handle: UINT, segs: *const f32, info: *const c_void));
define_depth_boundary!(boundary_tri_patch, 116, (handle: UINT, segs: *const f32, info: *const c_void));

unsafe fn install_depth_boundaries(dev: *mut IDirect3DDevice9) -> bool {
    let mut parameters = D3DDEVICE_CREATION_PARAMETERS::default();
    if failed(dev_get_creation_parameters(dev, &mut parameters)) {
        return false;
    }
    log_msg!("[V53-DEPTH] deviceFlags={:08X}\n", parameters.behavior_flags);
    let table = com_vtable(dev.cast());
    let mut created = Vec::new();
    let ok = boundary_end_scene::install(table, &mut created)
        && boundary_set_rt::install(table, &mut created)
        && boundary_clear::install(table, &mut created)
        && boundary_stretch_rect::install(table, &mut created)
        && boundary_color_fill::install(table, &mut created)
        && boundary_process_vertices::install(table, &mut created)
        && boundary_rect_patch::install(table, &mut created)
        && (*table.add(115) == *table.add(116) || boundary_tri_patch::install(table, &mut created));
    if ok {
        let _ = boundary_set_ds::install(table, &mut created);
    }
    if !ok {
        for target in created {
            MH_DisableHook(target);
            MH_RemoveHook(target);
        }
    }
    ok
}

// Engine stable-camera hooks

unsafe fn refresh_target(dev: *mut IDirect3DDevice9) {
    invalidate_shadow_render_targets();
    let mut surface: *mut IDirect3DSurface9 = std::ptr::null_mut();
    let mut width = 0u32;
    let mut height = 0u32;
    if succeeded(dev_get_back_buffer(
        dev,
        0,
        0,
        D3DBACKBUFFER_TYPE_MONO,
        &mut surface,
    )) && !surface.is_null()
    {
        let mut desc = D3DSURFACE_DESC::default();
        if succeeded(surf_get_desc(surface, &mut desc)) {
            width = desc.width;
            height = desc.height;
        }
        com_release(surface);
    }
    let mut st = STATE.write();
    if width != 0 && height != 0 {
        st.main_target_width = width;
        st.main_target_height = height;
        MAIN_TARGET_WIDTH.store(width, Ordering::Relaxed);
        MAIN_TARGET_HEIGHT.store(height, Ordering::Relaxed);
    }
    let w = if st.main_target_width != 0 {
        st.main_target_width as f32
    } else {
        2560.0
    };
    let h = if st.main_target_height != 0 {
        st.main_target_height as f32
    } else {
        1440.0
    };
    st.mat_ortho_ui = matrix::ortho_lh(w, h, 0.0, 1.0);
}

fn camera_ready() -> bool {
    if HAS_SHADER_CAMERA.load(Ordering::Relaxed) {
        return true;
    }
    let st = STATE.read();
    st.has_shader_camera
        || (st.has_engine_camera
            && is_horizontal_fov_valid(st.cam_fov_x, st.cam_aspect, st.cam_near, st.cam_far))
}

unsafe fn pretransformed(dev: *mut IDirect3DDevice9) -> bool {
    let mut declaration: *mut IDirect3DVertexDeclaration9 = std::ptr::null_mut();
    if failed(dev_get_vertex_declaration(dev, &mut declaration)) || declaration.is_null() {
        return false;
    }
    {
        let cache = PRETRANSFORMED_CACHE.read();
        for i in 0..cache.count {
            if cache.entries[i].decl == declaration {
                let hit = cache.entries[i].pretransformed;
                com_release(declaration);
                return hit;
            }
        }
    }
    let mut result = false;
    let mut elements = [D3DVERTEXELEMENT9::default(); MAXD3DDECLLENGTH + 1];
    let mut count = elements.len() as UINT;
    if succeeded(vdecl_get_declaration(
        declaration,
        elements.as_mut_ptr(),
        &mut count,
    )) {
        for el in elements.iter().take(count as usize) {
            if el.usage == D3DDECLUSAGE_POSITIONT {
                result = true;
                break;
            }
        }
        let mut cache = PRETRANSFORMED_CACHE.write();
        let exists = cache.entries[..cache.count]
            .iter()
            .any(|e| e.decl == declaration);
        if !exists && cache.count < cache.entries.len() {
            com_add_ref(declaration);
            let idx = cache.count;
            cache.entries[idx] = PretransformedDeclEntry {
                decl: declaration,
                pretransformed: result,
            };
            cache.count += 1;
        }
    }
    com_release(declaration);
    result
}

struct DrawDestination {
    format: D3DFORMAT,
    shadow_ps: u64,
    shadow_vs: u64,
    masked_depth_target: bool,
}

impl Default for DrawDestination {
    fn default() -> Self {
        Self {
            format: D3DFMT_UNKNOWN,
            shadow_ps: 0,
            shadow_vs: 0,
            masked_depth_target: false,
        }
    }
}

unsafe fn is_world_draw(
    dev: *mut IDirect3DDevice9,
    prim_type: D3DPRIMITIVETYPE,
    count: UINT,
    dst: &mut DrawDestination,
    check_shadow: bool,
) -> bool {
    if count == 0
        || (prim_type != D3DPT_TRIANGLELIST
            && prim_type != D3DPT_TRIANGLESTRIP
            && prim_type != D3DPT_TRIANGLEFAN)
    {
        return false;
    }
    let optimize = render_optimizations_enabled();
    if !optimize && pretransformed(dev) {
        return false;
    }
    let mut viewport = D3DVIEWPORT9::default();
    if failed(dev_get_viewport(dev, &mut viewport)) {
        return false;
    }
    let main_w = MAIN_TARGET_WIDTH.load(Ordering::Relaxed);
    let main_h = MAIN_TARGET_HEIGHT.load(Ordering::Relaxed);
    if viewport.x != 0 || viewport.y != 0 || viewport.width != main_w || viewport.height != main_h {
        if check_shadow
            && optimize
            && crate::shaders::shader_fixes::is_captured_shadow_viewport(&viewport)
        {
            match_native_shadow_draw(dev, &mut dst.shadow_ps, &mut dst.shadow_vs);
        }
        return false;
    }
    let Some(d) = get_shadow_rt0_desc(dev) else {
        return false;
    };
    if d.width != main_w || d.height != main_h {
        return false;
    }
    let (mut z, mut color) = (0u32, 0u32);
    if failed(dev_get_render_state(dev, D3DRS_ZENABLE, &mut z)) {
        return false;
    }
    if z == D3DZB_FALSE && !is_current_depth_disabled_world_effect(dev) {
        return false;
    }
    if failed(dev_get_render_state(dev, D3DRS_COLORWRITEENABLE, &mut color)) {
        return false;
    }
    if (color & 7) != 7 {
        dst.masked_depth_target = check_shadow
            && optimize
            && color == 0
            && z == D3DZB_TRUE
            && d.format == D3DFMT_A16B16G16R16F
            && (d.usage & D3DUSAGE_RENDERTARGET) != 0;
        return false;
    }
    if optimize && pretransformed(dev) {
        return false;
    }
    dst.format = d.format;
    true
}

struct CameraDrawScope {
    current_vs: ComRef<IDirect3DVertexShader9>,
    transforms: CameraTransformScope<*mut IDirect3DDevice9>,
    world_applied: bool,
    non_scene_camera: bool,
    world_pos: Option<[f32; 3]>,
}

impl CameraDrawScope {
    unsafe fn new(dev: *mut IDirect3DDevice9, candidate: bool) -> Self {
        let mut current_vs: ComRef<IDirect3DVertexShader9> = ComRef::null();
        let mut transforms = CameraTransformScope::new(dev);
        let mut have_camera = false;
        let mut non_scene_camera = false;
        let mut matrices = ShaderMatrices::default();
        let mut camera = RecoveredCamera::default();
        let frame_now = FRAME_COUNT.load(Ordering::Relaxed);

        if candidate {
            matrices = read_current_shader_matrices(dev, current_vs.out_ptr());
            let scene_pass =
                matrices.hash != 0x7213_F080_B725_08C8 && matrices.hash != 0x7800_59C2_ECAF_5BBE;
            let engine_camera = if scene_pass && matrices.has_world && matrices.has_wvp {
                current_main_renderer_camera()
            } else {
                None
            };
            let mut engine_error = -1.0f32;
            let direct = engine_camera.as_ref().is_some_and(|ec| {
                matches_main_renderer_camera(&matrices.world, &matrices.wvp, ec, Some(&mut engine_error))
            });
            non_scene_camera = !scene_pass || (engine_camera.is_some() && !direct);
            if engine_camera.is_some() && !direct {
                DIRECT_CAMERA_MISSES.fetch_add(1, Ordering::Relaxed);
            }
            let recovered = if direct {
                true
            } else if matrices.has_world && matrices.has_wvp {
                if render_optimizations_enabled() {
                    CAMERA_RECOVERY_CACHE.with(|c| {
                        c.borrow_mut()
                            .recover(&matrices.world, &matrices.wvp, &mut camera)
                    })
                } else {
                    recover_camera(&matrices.world, &matrices.wvp, &mut camera)
                }
            } else {
                false
            };

            if recovered {
                have_camera = true;
                if direct {
                    camera = engine_camera.unwrap();
                    DIRECT_CAMERA_DRAWS.fetch_add(1, Ordering::Relaxed);
                    ENGINE_MATCHES.fetch_add(1, Ordering::Relaxed);
                } else {
                    SHADER_CAMERAS.fetch_add(1, Ordering::Relaxed);
                }
                let need_state_update = !direct
                    || DIRECT_CACHE_FRAME.load(Ordering::Relaxed) != frame_now
                    || !HAS_SHADER_CAMERA.load(Ordering::Relaxed)
                    || PUBLISHED_VIS_FRAME.load(Ordering::Relaxed) != frame_now;
                let mut publish_eye: Option<[f32; 3]> = None;
                if need_state_update {
                    let mut st = STATE.write();
                    let matched = !direct
                        && st.has_engine_camera
                        && st.engine_frame == st.frame_count
                        && camera_matches_wvp(
                            &matrices.world,
                            &st.raw_engine_view,
                            &camera.projection,
                            &matrices.wvp,
                            Some(&mut engine_error),
                        );
                    if matched {
                        camera.view = st.raw_engine_view;
                        ENGINE_MATCHES.fetch_add(1, Ordering::Relaxed);
                    }
                    if scene_pass {
                        st.last_camera = camera;
                        st.shader_frame = st.frame_count;
                        st.has_shader_camera = true;
                        HAS_SHADER_CAMERA.store(true, Ordering::Relaxed);
                        if direct {
                            DIRECT_CACHE_FRAME.store(frame_now, Ordering::Relaxed);
                        }
                        if PUBLISHED_VIS_FRAME.load(Ordering::Relaxed) != st.frame_count {
                            if let Some(inv) = matrix::inverse(&camera.view) {
                                publish_eye = Some([inv.m[3][0], inv.m[3][1], inv.m[3][2]]);
                            }
                        }
                    }
                    if st.camera_samples < 6 {
                        st.camera_samples += 1;
                        log_msg!(
                            "[V24-CAMERA] vs={:016X} fovY={:.5} aspect={:.6} near={:.6} farEstimate={:.2} residual={:.8} engineViewMatch={} engineResidual={:.8} hookFovX={:.4} hookNear={:.4} hookFar={:.2}\n",
                            matrices.hash,
                            camera.fov_y * 57.2957795f32,
                            camera.aspect,
                            camera.near_z,
                            camera.far_z,
                            if direct { engine_error } else { camera.reconstruction_error },
                            (matched || direct) as i32,
                            engine_error,
                            if direct {
                                2.0 * (1.0 / camera.projection.m[0][0]).atan() * 57.2957795f32
                            } else {
                                st.cam_fov_x * 57.2957795f32
                            },
                            if direct { camera.near_z } else { st.cam_near },
                            if direct { camera.far_z } else { st.cam_far }
                        );
                        if let Some(ec) = engine_camera {
                            if !direct {
                                log_msg!(
                                    "[V51-COMPARE] VS view row0={:.4} {:.4} {:.4} t={:.4} {:.4} {:.4} lens={:.4} {:.4}; engine row0={:.4} {:.4} {:.4} t={:.4} {:.4} {:.4} lens={:.4} {:.4}\n",
                                    camera.view.m[0][0], camera.view.m[0][1], camera.view.m[0][2],
                                    camera.view.m[3][0], camera.view.m[3][1], camera.view.m[3][2],
                                    camera.projection.m[0][0], camera.projection.m[1][1],
                                    ec.view.m[0][0], ec.view.m[0][1], ec.view.m[0][2],
                                    ec.view.m[3][0], ec.view.m[3][1], ec.view.m[3][2],
                                    ec.projection.m[0][0], ec.projection.m[1][1]
                                );
                            }
                        }
                    }
                }
                if let Some(eye) = publish_eye {
                    if publish_engine_visibility_eye(&eye) {
                        PUBLISHED_VIS_FRAME.store(frame_now, Ordering::Relaxed);
                    }
                }
            } else {
                let fallback_cam = {
                    let st = STATE.read();
                    if st.has_shader_camera
                        && st.shader_frame == st.frame_count
                        && (matrices.has_world || matrices.has_wvp)
                    {
                        Some(st.last_camera)
                    } else {
                        None
                    }
                };
                if let Some(last_cam) = fallback_cam {
                    camera = last_cam;
                    let mut world_valid = if matrices.has_world {
                        !matrices.has_wvp
                            || camera_matches_wvp(
                                &matrices.world,
                                &camera.view,
                                &camera.projection,
                                &matrices.wvp,
                                None,
                            )
                    } else if render_optimizations_enabled() {
                        VIEW_INVERSE.with(|vi| {
                            recover_world_for_camera(
                                &matrices.wvp,
                                &camera,
                                &mut matrices.world,
                                Some(&mut *vi.borrow_mut()),
                            )
                        })
                    } else {
                        recover_world_for_camera(&matrices.wvp, &camera, &mut matrices.world, None)
                    };
                    if !matrices.has_world
                        && !world_valid
                        && matrices.hash == 0x29D7_237D_7CB0_7992
                        && recover_world_with_draw_depth(
                            &matrices.wvp,
                            &last_cam,
                            &mut camera,
                            &mut matrices.world,
                        )
                    {
                        world_valid = true;
                        DRAW_DEPTH_CAMERAS.fetch_add(1, Ordering::Relaxed);
                    }
                    if world_valid {
                        have_camera = true;
                        CACHED_CAMERAS.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            if !have_camera {
                CAMERA_FAILURES.fetch_add(1, Ordering::Relaxed);
            }
        }

        if !have_camera && !camera_ready() {
            return Self {
                current_vs,
                transforms,
                world_applied: false,
                non_scene_camera,
                world_pos: None,
            };
        }
        if !transforms.save() {
            return Self {
                current_vs,
                transforms,
                world_applied: false,
                non_scene_camera,
                world_pos: None,
            };
        }
        let skip_identical = render_optimizations_enabled();
        if !have_camera {
            let id = matrix::identity();
            let ortho = STATE.read().mat_ortho_ui;
            transforms.apply(&id, &ortho, &id, skip_identical);
            return Self {
                current_vs,
                transforms,
                world_applied: false,
                non_scene_camera,
                world_pos: None,
            };
        }
        let camera_valid = matrix::is_matrix_safe(&camera.view)
            && matrix::is_matrix_safe(&camera.projection)
            && camera.projection.m[0][0].abs() > 1.0e-4
            && camera.projection.m[1][1].abs() > 1.0e-4
            && matrix::is_matrix_safe(&matrices.world);
        if !camera_valid {
            transforms.restore();
            return Self {
                current_vs,
                transforms,
                world_applied: false,
                non_scene_camera,
                world_pos: None,
            };
        }
        let world_pos = world_pos_if_placed(&matrices.world.m);
        let world_applied =
            transforms.apply(&camera.view, &camera.projection, &matrices.world, skip_identical);
        if !world_applied {
            static FIRST_FAILURE: std::sync::Once = std::sync::Once::new();
            FIRST_FAILURE.call_once(|| log_msg!("[CAMERA-PIPELINE] D3D9 rejected world camera transforms\n"));
            transforms.restore();
        } else {
            static FIRST_WORLD_TRANSFORMS: std::sync::Once = std::sync::Once::new();
            FIRST_WORLD_TRANSFORMS.call_once(|| {
                log_msg!("[CAMERA-PIPELINE] D3D9 accepted world/view/projection before draw\n");
            });
            WORLD_DRAWS_THIS_FRAME.fetch_add(1, Ordering::Relaxed);
            set_world_camera_active(true);
            observe_world_fog_once(dev, frame_now);
            if !REMIX_READY.load(Ordering::Relaxed) {
                REMIX_READY.store(true, Ordering::Relaxed);
                STATE.write().remix_ready = true;
            }
        }
        Self {
            current_vs,
            transforms,
            world_applied,
            non_scene_camera,
            world_pos,
        }
    }
}

unsafe extern "system" fn hooked_draw_indexed_primitive(
    dev: *mut IDirect3DDevice9,
    prim_type: D3DPRIMITIVETYPE,
    base: INT,
    min: UINT,
    vertices: UINT,
    start: UINT,
    count: UINT,
) -> HRESULT {
    let orig: DrawIndexedPrimitiveFn = std::mem::transmute(ORIG_DRAW_INDEXED.load(Ordering::Acquire));
    if dev != active_device() {
        return orig(dev, prim_type, base, min, vertices, start, count);
    }
    let _order = submission_order().lock();
    if DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, prim_type, base, min, vertices, start, count);
    }
    if DRAW_DEPTH.with(|c| c.get() != 0) || is_particle_query_replay() {
        end_depth_batch();
        return orig(dev, prim_type, base, min, vertices, start, count);
    }
    let _depth = DrawDepthScope::enter();
    let mut performance = RenderDrawSample::new(count);
    let mut dst = DrawDestination::default();
    static FIRST_INDEXED_DRAW: std::sync::Once = std::sync::Once::new();
    FIRST_INDEXED_DRAW.call_once(|| log_msg!("[HOOKS] HIT DrawIndexedPrimitive (active device)\n"));
    let world = is_world_draw(dev, prim_type, count, &mut dst, true);
    performance.classified(dev, world);
    if dst.shadow_ps != 0 {
        end_depth_batch();
        performance.tag(dst.shadow_ps, dst.shadow_vs);
        if can_skip_native_shadow_draw() {
            record_native_pass_skipped();
            performance.mark(DrawPhase::Submit);
            return S_OK;
        }
        let hr = orig(dev, prim_type, base, min, vertices, start, count);
        record_submitted_draw(count);
        performance.mark(DrawPhase::Submit);
        return hr;
    }
    let mut depth_color = DepthColorDraw::new();
    let info = DrawCallInfo::buffered(prim_type, true, base, min, vertices, start, count);
    if dst.masked_depth_target || dst.format == D3DFMT_A16B16G16R16F {
        match depth_color.begin(dev, &info, world) {
            DepthDecision::Skip => {
                performance.tag(depth_color.ps, depth_color.vs);
                performance.camera_prepared(0);
                performance.mark(DrawPhase::Submit);
                return S_OK;
            }
            DepthDecision::Submit => {
                performance.tag(depth_color.ps, depth_color.vs);
                performance.camera_prepared(0);
                let hr = orig(dev, prim_type, base, min, vertices, start, count);
                record_submitted_draw(count);
                performance.mark(DrawPhase::Submit);
                depth_color.trace(dev, world);
                if failed(hr) {
                    end_depth_batch();
                }
                return hr;
            }
            DepthDecision::None => {}
        }
    }
    end_depth_batch();
    let camera = CameraDrawScope::new(dev, world);
    performance.camera_prepared(camera.transforms.avoided_writes);
    let mut result = E_FAIL;
    let submitted = Cell::new(false);
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let mut material = MaterialDrawScope::new(
            dev,
            camera.world_applied,
            camera.non_scene_camera,
            &info,
            dst.format,
            camera.current_vs.as_ptr(),
            camera.world_pos,
        );
        performance.tag(material.original_ps(), material.original_vs());
        performance.mark(DrawPhase::Material);
        submitted.set(true);
        if material.should_skip_draw() {
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        let (vr_guard, plan) = VertexRangeGuard::prepare_indexed(
            dev,
            camera.world_applied,
            material.original_ps(),
            material.original_vs(),
            prim_type,
            base,
            min,
            vertices,
            start,
            count,
        );
        if plan.skip {
            drop(vr_guard);
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        result = orig(
            dev,
            plan.prim_type,
            plan.base_vertex,
            plan.min_vertex,
            plan.num_vertices,
            plan.start_index,
            plan.prim_count,
        );
        drop(vr_guard);
        record_submitted_draw(plan.prim_count);
        performance.mark(DrawPhase::Submit);
        if succeeded(result) {
            material.record_query_draw(&info);
            if material.begin_particle_residual() {
                let (res_guard, res_plan) = VertexRangeGuard::prepare_indexed(
                    dev,
                    camera.world_applied,
                    material.original_ps(),
                    material.original_vs(),
                    prim_type,
                    base,
                    min,
                    vertices,
                    start,
                    count,
                );
                if !res_plan.skip
                    && succeeded(orig(
                        dev,
                        res_plan.prim_type,
                        res_plan.base_vertex,
                        res_plan.min_vertex,
                        res_plan.num_vertices,
                        res_plan.start_index,
                        res_plan.prim_count,
                    ))
                {
                    drop(res_guard);
                    record_submitted_draw(res_plan.prim_count);
                    material.record_query_draw(&info);
                } else {
                    drop(res_guard);
                }
            }
            if material.begin_facade_glow() {
                let (fg_guard, fg_plan) = VertexRangeGuard::prepare_indexed(
                    dev,
                    camera.world_applied,
                    material.original_ps(),
                    material.original_vs(),
                    prim_type,
                    base,
                    min,
                    vertices,
                    start,
                    count,
                );
                if !fg_plan.skip {
                    orig(
                        dev,
                        fg_plan.prim_type,
                        fg_plan.base_vertex,
                        fg_plan.min_vertex,
                        fg_plan.num_vertices,
                        fg_plan.start_index,
                        fg_plan.prim_count,
                    );
                    record_submitted_draw(fg_plan.prim_count);
                }
                drop(fg_guard);
            }
        }
        performance.mark(DrawPhase::Extras);
    }));
    if caught.is_err() {
        log_msg!(
            "[V24] Material processing exception (indexed), submitted={}\n",
            submitted.get() as i32
        );
        if !submitted.get() {
            result = orig(dev, prim_type, base, min, vertices, start, count);
            record_submitted_draw(count);
        }
    }
    result
}

unsafe extern "system" fn hooked_draw_primitive(
    dev: *mut IDirect3DDevice9,
    prim_type: D3DPRIMITIVETYPE,
    start: UINT,
    count: UINT,
) -> HRESULT {
    let orig: DrawPrimitiveFn = std::mem::transmute(ORIG_DRAW_PRIM.load(Ordering::Acquire));
    if dev != active_device() {
        return orig(dev, prim_type, start, count);
    }
    let _order = submission_order().lock();
    if DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, prim_type, start, count);
    }
    if dev == active_device() {
        end_depth_batch();
    }
    if dev != active_device() || DRAW_DEPTH.with(|c| c.get() != 0) || is_particle_query_replay() {
        return orig(dev, prim_type, start, count);
    }
    let _depth = DrawDepthScope::enter();
    let mut performance = RenderDrawSample::new(count);
    let mut dst = DrawDestination::default();
    let world = is_world_draw(dev, prim_type, count, &mut dst, false);
    performance.classified(dev, world);
    let camera = CameraDrawScope::new(dev, world);
    performance.camera_prepared(camera.transforms.avoided_writes);
    let mut result = E_FAIL;
    let submitted = Cell::new(false);
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let info = DrawCallInfo::buffered(prim_type, false, 0, 0, 0, start, count);
        let mut material = MaterialDrawScope::new(
            dev,
            camera.world_applied,
            camera.non_scene_camera,
            &info,
            dst.format,
            camera.current_vs.as_ptr(),
            camera.world_pos,
        );
        performance.tag(material.original_ps(), material.original_vs());
        performance.mark(DrawPhase::Material);
        submitted.set(true);
        if material.should_skip_draw() {
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        let (vr_guard, safe_count) = VertexRangeGuard::prepare_non_indexed(
            dev,
            camera.world_applied,
            material.original_ps(),
            material.original_vs(),
            prim_type,
            start,
            count,
        );
        if safe_count == 0 {
            drop(vr_guard);
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        result = orig(dev, prim_type, start, safe_count);
        drop(vr_guard);
        record_submitted_draw(safe_count);
        performance.mark(DrawPhase::Submit);
        if succeeded(result) {
            material.record_query_draw(&info);
            if material.begin_particle_residual() {
                let (res_guard, res_count) = VertexRangeGuard::prepare_non_indexed(
                    dev,
                    camera.world_applied,
                    material.original_ps(),
                    material.original_vs(),
                    prim_type,
                    start,
                    count,
                );
                if res_count > 0 && succeeded(orig(dev, prim_type, start, res_count)) {
                    drop(res_guard);
                    record_submitted_draw(res_count);
                    material.record_query_draw(&info);
                } else {
                    drop(res_guard);
                }
            }
            if material.begin_facade_glow() {
                let (fg_guard, fg_count) = VertexRangeGuard::prepare_non_indexed(
                    dev,
                    camera.world_applied,
                    material.original_ps(),
                    material.original_vs(),
                    prim_type,
                    start,
                    count,
                );
                if fg_count > 0 {
                    orig(dev, prim_type, start, fg_count);
                    record_submitted_draw(fg_count);
                }
                drop(fg_guard);
            }
        }
        performance.mark(DrawPhase::Extras);
    }));
    if caught.is_err() {
        log_msg!(
            "[V24] Material processing exception, submitted={}\n",
            submitted.get() as i32
        );
        if !submitted.get() {
            result = orig(dev, prim_type, start, count);
            record_submitted_draw(count);
        }
    }
    result
}

unsafe extern "system" fn hooked_draw_primitive_up(
    dev: *mut IDirect3DDevice9,
    prim_type: D3DPRIMITIVETYPE,
    count: UINT,
    vertices: *const c_void,
    stride: UINT,
) -> HRESULT {
    let orig: DrawPrimitiveUpFn = std::mem::transmute(ORIG_DRAW_PRIM_UP.load(Ordering::Acquire));
    if dev != active_device() {
        return orig(dev, prim_type, count, vertices, stride);
    }
    let _order = submission_order().lock();
    if DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, prim_type, count, vertices, stride);
    }
    if dev == active_device() {
        end_depth_batch();
    }
    if dev != active_device() || DRAW_DEPTH.with(|c| c.get() != 0) {
        return orig(dev, prim_type, count, vertices, stride);
    }
    let _depth = DrawDepthScope::enter();
    let mut performance = RenderDrawSample::new(count);
    let mut dst = DrawDestination::default();
    let world = is_world_draw(dev, prim_type, count, &mut dst, false);
    performance.classified(dev, world);
    let camera = CameraDrawScope::new(dev, world);
    performance.camera_prepared(camera.transforms.avoided_writes);
    UP_DRAWS.fetch_add(1, Ordering::Relaxed);
    if camera.world_applied {
        UP_WORLD_DRAWS.fetch_add(1, Ordering::Relaxed);
    }
    let mut result = E_FAIL;
    let submitted = Cell::new(false);
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let info = DrawCallInfo {
            prim_type,
            indexed: false,
            base_vertex: 0,
            min_vertex: 0,
            vertex_count: 0,
            start_element: 0,
            primitive_count: count,
            user_memory: true,
            user_vertices: vertices,
            user_indices: std::ptr::null(),
            user_stride: stride,
            user_index_format: D3DFMT_UNKNOWN,
        };
        let material = MaterialDrawScope::new(
            dev,
            camera.world_applied,
            camera.non_scene_camera,
            &info,
            dst.format,
            camera.current_vs.as_ptr(),
            camera.world_pos,
        );
        performance.tag(material.original_ps(), material.original_vs());
        performance.mark(DrawPhase::Material);
        submitted.set(true);
        if material.should_skip_draw() {
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        result = orig(dev, prim_type, count, vertices, stride);
        record_submitted_draw(count);
        performance.mark(DrawPhase::Submit);
    }));
    if caught.is_err() {
        log_msg!(
            "[V24] Material exception (UP), submitted={}\n",
            submitted.get() as i32
        );
        if !submitted.get() {
            result = orig(dev, prim_type, count, vertices, stride);
            record_submitted_draw(count);
        }
    }
    result
}

unsafe extern "system" fn hooked_draw_indexed_primitive_up(
    dev: *mut IDirect3DDevice9,
    prim_type: D3DPRIMITIVETYPE,
    min: UINT,
    vertex_count: UINT,
    count: UINT,
    indices: *const c_void,
    format: D3DFORMAT,
    vertices: *const c_void,
    stride: UINT,
) -> HRESULT {
    let orig: DrawIndexedPrimitiveUpFn =
        std::mem::transmute(ORIG_DRAW_INDEXED_UP.load(Ordering::Acquire));
    if dev != active_device() {
        return orig(dev, prim_type, min, vertex_count, count, indices, format, vertices, stride);
    }
    let _order = submission_order().lock();
    if DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, prim_type, min, vertex_count, count, indices, format, vertices, stride);
    }
    if dev == active_device() {
        end_depth_batch();
    }
    if dev != active_device() || DRAW_DEPTH.with(|c| c.get() != 0) {
        return orig(
            dev,
            prim_type,
            min,
            vertex_count,
            count,
            indices,
            format,
            vertices,
            stride,
        );
    }
    let _depth = DrawDepthScope::enter();
    let mut performance = RenderDrawSample::new(count);
    let mut dst = DrawDestination::default();
    let world = is_world_draw(dev, prim_type, count, &mut dst, false);
    performance.classified(dev, world);
    let camera = CameraDrawScope::new(dev, world);
    performance.camera_prepared(camera.transforms.avoided_writes);
    UP_DRAWS.fetch_add(1, Ordering::Relaxed);
    if camera.world_applied {
        UP_WORLD_DRAWS.fetch_add(1, Ordering::Relaxed);
    }
    let mut result = E_FAIL;
    let submitted = Cell::new(false);
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let info = DrawCallInfo {
            prim_type,
            indexed: true,
            base_vertex: 0,
            min_vertex: min,
            vertex_count,
            start_element: 0,
            primitive_count: count,
            user_memory: true,
            user_vertices: vertices,
            user_indices: indices,
            user_stride: stride,
            user_index_format: format,
        };
        let material = MaterialDrawScope::new(
            dev,
            camera.world_applied,
            camera.non_scene_camera,
            &info,
            dst.format,
            camera.current_vs.as_ptr(),
            camera.world_pos,
        );
        performance.tag(material.original_ps(), material.original_vs());
        performance.mark(DrawPhase::Material);
        submitted.set(true);
        if material.should_skip_draw() {
            result = S_OK;
            performance.mark(DrawPhase::Submit);
            return;
        }
        result = orig(
            dev,
            prim_type,
            min,
            vertex_count,
            count,
            indices,
            format,
            vertices,
            stride,
        );
        record_submitted_draw(count);
        performance.mark(DrawPhase::Submit);
    }));
    if caught.is_err() {
        log_msg!(
            "[V24] Material exception (indexed UP), submitted={}\n",
            submitted.get() as i32
        );
        if !submitted.get() {
            result = orig(
                dev,
                prim_type,
                min,
                vertex_count,
                count,
                indices,
                format,
                vertices,
                stride,
            );
            record_submitted_draw(count);
        }
    }
    result
}

unsafe extern "system" fn hooked_reset(
    dev: *mut IDirect3DDevice9,
    parameters: *mut D3DPRESENT_PARAMETERS,
) -> HRESULT {
    let orig: ResetFn = std::mem::transmute(ORIG_RESET.load(Ordering::Acquire));
    if dev != active_device() {
        return orig(dev, parameters);
    }
    let _order = submission_order().lock();
    DEVICE_SUSPENDED.store(true, Ordering::Release);
    invalidate_shadow_render_targets();
    crate::overlay::imgui_menu::invalidate_overlay_device_objects();
    reset_api_lights();
    reset_api_atmosphere();
    reset_api_camera();
    set_world_camera_active(false);
    WORLD_DRAWS_THIS_FRAME.store(0, Ordering::Relaxed);
    NON_WORLD_FRAME_STREAK.store(0, Ordering::Relaxed);
    reset_texture_bridge();
    reset_vertex_range_guard();
    crate::bridge::vram_guard::flush_all_deferred_releases();
    clear_pretransformed_cache();
    CAMERA_RECOVERY_CACHE.with(|c| c.borrow_mut().clear());
    reset_render_performance();
    invalidate_main_renderer_camera();
    VIEW_INVERSE.with(|vi| {
        let mut v = vi.borrow_mut();
        v.initialized = false;
        v.hits = 0;
        v.misses = 0;
    });
    REMIX_READY.store(false, Ordering::Relaxed);
    HAS_SHADER_CAMERA.store(false, Ordering::Relaxed);
    DIRECT_CACHE_FRAME.store(u32::MAX, Ordering::Relaxed);
    {
        let mut st = STATE.write();
        st.remix_ready = false;
        st.has_engine_camera = false;
        st.has_shader_camera = false;
        st.camera_samples = 0;
        st.mat_world = matrix::identity();
    }
    let hr = orig(dev, parameters);
    if succeeded(hr) {
        refresh_target(dev);
        // Calls made by the device during Reset may have updated shadow state.
        invalidate_vertex_range_shadow_state();
        DEVICE_SUSPENDED.store(false, Ordering::Release);
        warmup_texture_bridge_effects(dev);
    }
    let (w, h) = (
        MAIN_TARGET_WIDTH.load(Ordering::Relaxed),
        MAIN_TARGET_HEIGHT.load(Ordering::Relaxed),
    );
    log_msg!("[V24] Reset hr={:08X} target={}x{}\n", hr as u32, w, h);
    hr
}

pub fn on_frame_begin(dev: *mut IDirect3DDevice9) {
    if dev != active_device() {
        return;
    }
    let frame_count = {
        let mut st = STATE.write();
        st.frame_count += 1;
        st.frame_count
    };
    FRAME_COUNT.store(frame_count, Ordering::Relaxed);
    invalidate_vertex_range_shadow_state();
    submission_diagnostics_frame(frame_count);
    let world_draws_last_frame = WORLD_DRAWS_THIS_FRAME.swap(0, Ordering::Relaxed);
    let in_world = camera_ready() && world_draws_last_frame >= 4;
    if in_world {
        NON_WORLD_FRAME_STREAK.store(0, Ordering::Relaxed);
        set_world_camera_active(true);
    } else {
        let streak = NON_WORLD_FRAME_STREAK
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        if streak >= 3 {
            set_world_camera_active(false);
        }
    }
    record_frame_tick();
    // Run V58 Remix API camera/cut, atmosphere, and engine light sync BEFORE clearing the
    // main renderer camera for the next frame.
    if catch_unwind(AssertUnwindSafe(|| {
        update_api_camera(world_draws_last_frame, camera_ready());
        update_api_atmosphere(in_world);
        update_api_lights(in_world);
    }))
    .is_err()
    {
        log_msg!("[V58-REMIX-API] Frame sync exception caught\n");
    }
    invalidate_main_renderer_camera();
    if frame_count % 300 == 0 {
        report_remix_api_telemetry();
        let (cache_hits, cache_misses) = CAMERA_RECOVERY_CACHE.with(|c| {
            let mut b = c.borrow_mut();
            let res = (b.hits, b.misses);
            b.hits = 0;
            b.misses = 0;
            res
        });
        let (inv_hits, inv_misses) = VIEW_INVERSE.with(|vi| {
            let mut v = vi.borrow_mut();
            let res = (v.hits, v.misses);
            v.hits = 0;
            v.misses = 0;
            res
        });
        log_msg!(
            "[V42-CAMERA-CACHE] exactHits={} recoveries={} enabled={}\n",
            cache_hits,
            cache_misses,
            render_optimizations_enabled() as i32
        );
        report_main_renderer_camera();
        let direct = DIRECT_CAMERA_DRAWS.swap(0, Ordering::Relaxed);
        let mismatched = DIRECT_CAMERA_MISSES.swap(0, Ordering::Relaxed);
        let shader = SHADER_CAMERAS.swap(0, Ordering::Relaxed);
        let engine_matched = ENGINE_MATCHES.swap(0, Ordering::Relaxed);
        let cached = CACHED_CAMERAS.swap(0, Ordering::Relaxed);
        let rejected = CAMERA_FAILURES.swap(0, Ordering::Relaxed);
        let depth_adj = DRAW_DEPTH_CAMERAS.swap(0, Ordering::Relaxed);
        let up_draws = UP_DRAWS.swap(0, Ordering::Relaxed);
        let up_world = UP_WORLD_DRAWS.swap(0, Ordering::Relaxed);
        let (setup_hits, view_hits) = {
            let st = STATE.read();
            (st.engine_setup_hits, st.engine_view_hits)
        };
        log_msg!(
            "[V51-CAMERA-DRAWS] direct={} mismatched={} shaderRecovered={}\n",
            direct,
            mismatched,
            shader
        );
        log_msg!(
            "[V46-CAMERA] inverseHits={} inverseMisses={}\n",
            inv_hits,
            inv_misses
        );
        log_msg!("[V24-UP] draws={} world={}\n", up_draws, up_world);
        log_msg!(
            "[V24-CAMERA-STATS] frame={} shader={} engineMatched={} cached={} rejected={} engineSetupHits={} engineViewHits={} effectDepthAdjusted={}\n",
            frame_count,
            shader,
            engine_matched,
            cached,
            rejected,
            setup_hits,
            view_hits,
            depth_adj
        );
    }
    if catch_unwind(AssertUnwindSafe(|| {
        texture_bridge_frame(camera_ready());
        vertex_range_guard_frame();
        unsafe { crate::bridge::vram_guard::vram_guard_frame(frame_count) };
    }))
    .is_err()
    {
        log_msg!("[V24] Frame diagnostic exception\n");
    }
    render_performance_frame(texture_bridge_capture_active());
}

const CORE_DEVICE_METHODS: usize = 6;
type CoreMethod<'a> = (&'static str, usize, *mut c_void, &'a AtomicPtr<c_void>);

struct CoreDeviceHooks {
    targets: [usize; CORE_DEVICE_METHODS],
    created: usize,
    enabled: usize,
}

impl CoreDeviceHooks {
    const EMPTY: Self = Self {
        targets: [0; CORE_DEVICE_METHODS],
        created: 0,
        enabled: 0,
    };

    fn install(
        &mut self,
        methods: &[CoreMethod<'_>; CORE_DEVICE_METHODS],
        mut create: impl FnMut(&str, *mut c_void, *mut c_void, &mut *mut c_void) -> bool,
        mut enable: impl FnMut(&str, *mut c_void) -> bool,
        mut remove: impl FnMut(&str, *mut c_void) -> bool,
    ) -> bool {
        let targets = methods.map(|(_, target, _, _)| target);
        for (i, &target) in targets.iter().enumerate() {
            if target == 0 || targets[..i].contains(&target) {
                log_msg!("[HOOKS] Invalid D3D9 target for {} at {:#X}\n", methods[i].0, target);
                return false;
            }
        }
        if self.created != 0 && targets != self.targets {
            log_msg!("[HOOKS] D3D9 device method addresses changed during installation\n");
            return false;
        }
        self.targets = targets;
        // Publish every trampoline before enabling any detour. If an enable fails, any
        // detour already entered can keep forwarding while the device stays unpublished.
        for &(name, target, detour, original) in &methods[self.created..] {
            let mut trampoline = std::ptr::null_mut();
            if !create(name, target as *mut c_void, detour, &mut trampoline) {
                // Creation finishes before any enable is attempted. Remove only our
                // disabled hooks, and retain the tracked prefix if removal itself fails.
                for &(name, target, _, original) in methods[..self.created].iter().rev() {
                    if !remove(name, target as *mut c_void) {
                        return false;
                    }
                    original.store(std::ptr::null_mut(), Ordering::Release);
                    self.created -= 1;
                }
                *self = Self::EMPTY;
                return false;
            }
            original.store(trampoline, Ordering::Release);
            self.created += 1;
        }
        for &(name, target, _, _) in &methods[self.enabled..] {
            if !enable(name, target as *mut c_void) {
                return false;
            }
            self.enabled += 1;
        }
        true
    }
}


#[cfg(test)]
mod core_device_hook_tests {
    use super::*;

    fn test_methods(
        originals: &[AtomicPtr<c_void>; CORE_DEVICE_METHODS],
        first_target: usize,
    ) -> [CoreMethod<'_>; CORE_DEVICE_METHODS] {
        std::array::from_fn(|i| {
            let name = if i == CORE_DEVICE_METHODS - 1 { "Present" } else { "Render" };
            (name, first_target + i, std::ptr::null_mut(), &originals[i])
        })
    }

    #[test]
    fn create_failure_removes_disabled_hooks_and_allows_a_different_device() {
        let originals = std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut()));
        let methods = test_methods(&originals, 1);
        let mut state = CoreDeviceHooks::EMPTY;
        let mut removed = Vec::new();
        assert!(!state.install(
            &methods,
            |name, target, _, out| {
                *out = target;
                name != "Present"
            },
            |_, _| panic!("enabled before all creates"),
            |_, target| {
                removed.push(target as usize);
                true
            },
        ));
        assert_eq!(removed, (1..CORE_DEVICE_METHODS).rev().collect::<Vec<_>>());
        assert!(originals.iter().all(|original| original.load(Ordering::Acquire).is_null()));
        assert!(state.install(
            &test_methods(&originals, 10),
            |_, target, _, out| {
                *out = target;
                true
            },
            |_, _| true,
            |_, _| panic!("removed a hook on success"),
        ));
        assert_eq!(originals[0].load(Ordering::Acquire) as usize, 10);
    }

    #[test]
    fn rejects_invalid_targets_before_creating_hooks() {
        let originals = std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut()));
        let methods = test_methods(&originals, 1);
        let mut state = CoreDeviceHooks::EMPTY;
        for invalid in [0, methods[0].1] {
            let mut invalid_methods = methods;
            invalid_methods[CORE_DEVICE_METHODS - 1].1 = invalid;
            assert!(!state.install(
                &invalid_methods,
                |_, _, _, _| panic!("created with an invalid target"),
                |_, _| panic!("enabled with an invalid target"),
                |_, _| panic!("removed a hook without creating it"),
            ));
        }
    }

    #[test]
    fn retries_present_failure_without_replacing_existing_trampolines() {
        let originals = std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut()));
        let methods = test_methods(&originals, 1);
        let mut state = CoreDeviceHooks::EMPTY;
        let mut enabled = Vec::new();
        assert!(!state.install(
            &methods,
            |_, target, _, out| {
                *out = target;
                true
            },
            |name, target| {
                assert!(originals.iter().all(|original| !original.load(Ordering::Acquire).is_null()));
                enabled.push(target as usize);
                name != "Present"
            },
            |_, _| panic!("removed after enable was attempted"),
        ));
        assert_eq!(enabled, (1..=CORE_DEVICE_METHODS).collect::<Vec<_>>());

        assert!(!state.install(
            &test_methods(&originals, 10),
            |_, _, _, _| panic!("replaced a live trampoline"),
            |_, _| panic!("enabled a different target group"),
            |_, _| panic!("removed a live trampoline"),
        ));
        assert!(state.install(
            &methods,
            |_, _, _, _| panic!("recreated an original"),
            |name, target| {
                assert_eq!(name, "Present");
                assert_eq!(target as usize, CORE_DEVICE_METHODS);
                true
            },
            |_, _| panic!("removed a live trampoline"),
        ));
        for (i, original) in originals.iter().enumerate() {
            assert_eq!(original.load(Ordering::Acquire) as usize, i + 1);
        }
    }
}

static CORE_DEVICE_HOOKS: SrwLock<CoreDeviceHooks> = SrwLock::new(CoreDeviceHooks::EMPTY);

pub(crate) unsafe fn install_hooks(dev: *mut IDirect3DDevice9) -> bool {
    if HOOKS_INSTALLED.load(Ordering::Acquire) {
        return true;
    }
    if dev.is_null() {
        return false;
    }
    let table = com_vtable(dev.cast());
    if table.is_null() {
        return false;
    }
    let methods: [CoreMethod<'_>; CORE_DEVICE_METHODS] = [
        ("Reset", 16, hooked_reset as *mut c_void, &ORIG_RESET),
        ("DrawPrimitive", 81, hooked_draw_primitive as *mut c_void, &ORIG_DRAW_PRIM),
        ("DrawIndexedPrimitive", 82, hooked_draw_indexed_primitive as *mut c_void, &ORIG_DRAW_INDEXED),
        ("DrawPrimitiveUP", 83, hooked_draw_primitive_up as *mut c_void, &ORIG_DRAW_PRIM_UP),
        ("DrawIndexedPrimitiveUP", 84, hooked_draw_indexed_primitive_up as *mut c_void, &ORIG_DRAW_INDEXED_UP),
        ("Present", 17, crate::hooked_present as *mut c_void, &crate::ORIG_PRESENT),
    ]
    .map(|(name, index, detour, original)| (name, *table.add(index) as usize, detour, original));
    if !CORE_DEVICE_HOOKS.write().install(
        &methods,
        |name, target, detour, original| {
            crate::ffi::minhook::create_tracked(name, target, detour, original) == MH_OK
        },
        |name, target| crate::ffi::minhook::enable_tracked(name, target) == MH_OK,
        |name, target| {
            let status = MH_RemoveHook(target);
            crate::ffi::minhook::report_stage(name, "REMOVE", target, status);
            status == MH_OK
        },
    ) {
        return false;
    }

    {
        let mut st = STATE.write();
        st.mat_world = matrix::identity();
        st.mat_view = matrix::identity();
        st.mat_proj = matrix::identity();
        st.device_hooks = methods.iter().map(|&(_, target, _, _)| target).collect();
    }
    refresh_target(dev);
    initialize_texture_bridge();
    initialize_particle_probe(dev);
    let query_observation = initialize_submission_diagnostics(dev);
    initialize_particle_query_replay(dev);
    initialize_vertex_range_guard(dev);
    let boundaries_installed = query_observation && install_depth_boundaries(dev);
    SHADOW_RT0_TRACKED.store(boundaries_installed, Ordering::Release);
    invalidate_shadow_render_targets();
    configure_depth_batching(boundaries_installed);
    warmup_texture_bridge_effects(dev);
    crate::overlay::imgui_menu::initialize_overlay(dev);
    HOOKS_INSTALLED.store(true, Ordering::Release);
    log_msg!("[Prototype1-rtx] Active: Engine Camera + Material Routing v60 (Smart 360° + Remix API 1.0.0 + Stage 0 Static FFP Bypass + TTF Overlay)\n");
    true
}

pub unsafe fn uninstall_hooks() {
    SHADOW_RT0_TRACKED.store(false, Ordering::Release);
    crate::overlay::imgui_menu::shutdown_overlay();
    MH_DisableHook(MH_ALL_HOOKS);
    crate::bridge::sky_reader_client::shutdown_sky_reader();
    reset_api_lights();
    reset_api_atmosphere();
    reset_api_camera();
    set_world_camera_active(false);
    reset_texture_bridge();
    crate::bridge::vram_guard::flush_all_deferred_releases();
    clear_pretransformed_cache();
    shutdown_vertex_range_guard();
    shutdown_particle_query_replay();
    shutdown_submission_diagnostics();
    MH_RemoveHook(MH_ALL_HOOKS);
    *CORE_DEVICE_HOOKS.write() = CoreDeviceHooks::EMPTY;
    STATE.write().device_hooks.clear();
    HOOKS_INSTALLED.store(false, Ordering::Release);
}
