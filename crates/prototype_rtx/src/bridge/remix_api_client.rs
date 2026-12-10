// Unified thread-safe Remix Plus v2.0.0 (`Remix API 1.0.0`) client and `[V58-REMIX-API]` telemetry.
// Shared across sun sync (`sun_bridge`), direct camera & camera cuts (`api_camera`),
// atmosphere/color-grading (`api_atmosphere`), and direct engine lights (`api_lights`).

use crate::engine::identity::{identify_remix_bridge, ptr_in_module, RemixBridgeIdentity};
use crate::ffi::remix_api::{
    PfnInitializeLibrary, RemixApiCameraInfo, RemixApiCapabilities, RemixApiColorGradeEXT,
    RemixApiExtensions, RemixApiInitializeLibraryInfo, RemixApiInterface, RemixApiInterfaceBuffer, RemixApiLightHandle,
    RemixApiLightInfo, REMIXAPI_ERROR_CODE_INCOMPATIBLE_VERSION, REMIXAPI_ERROR_CODE_SUCCESS,
    REMIXAPI_STRUCT_TYPE_INITIALIZE_LIBRARY_INFO, REMIXAPI_VERSION_1_0_0,
    REMIXAPI_VERSION_LEGACY_0_1000_0,
};
use crate::log_msg;
use crate::policy::remix_api_policy::{parse_remix_api_ini, RemixApiConfig};
use crate::policy::static_ffp_policy::MAX_STATIC_FFP_EXCLUDES;
use crate::sync::SrwLock;
use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

struct ClientState {
    interface: RemixApiInterface,
    extensions: RemixApiExtensions,
    capabilities: RemixApiCapabilities,
    bridge_identity: RemixBridgeIdentity,
    negotiated_version: u64,
    abi_checked: bool,
    abi_valid: bool,
    attempts: u32,
    last_attempt: u32,
    set_config_failures: u32,
    set_game_value_failures: u32,
    color_grade_failures: u32,
    light_failures: u32,
    camera_failures: u32,
}

unsafe impl Send for ClientState {}

impl ClientState {
    fn new() -> Self {
        Self {
            interface: RemixApiInterface::default(),
            extensions: RemixApiExtensions::default(),
            capabilities: RemixApiCapabilities::default(),
            bridge_identity: RemixBridgeIdentity::Unknown,
            negotiated_version: 0,
            abi_checked: false,
            abi_valid: false,
            attempts: 0,
            last_attempt: 0,
            set_config_failures: 0,
            set_game_value_failures: 0,
            color_grade_failures: 0,
            light_failures: 0,
            camera_failures: 0,
        }
    }
}

static CLIENT: SrwLock<Option<ClientState>> = SrwLock::new(None);
static CONFIG: SrwLock<RemixApiConfig> = SrwLock::new(RemixApiConfig {
    api_camera_enabled: true,
    api_camera_cut_enabled: true,
    api_lights_enabled: true,
    api_atmosphere_enabled: true,
    static_ffp_bypass: false,
    static_ffp_exclude_vs: [0u64; MAX_STATIC_FFP_EXCLUDES],
    static_ffp_exclude_vs_count: 0,
    api_water_enabled: false,
    api_static_world_enabled: false,
    camera_cut_teleport_meters: 25.0,
    camera_cut_angle_degrees: 70.0,
    camera_cut_fov_delta_degrees: 12.0,
    camera_cut_menu_idle_frames: 3,
    lights_max_count: 96,
    lights_radius: 140.0,
    rear_lights_radius: 75.0,
    point_light_intensity_scale: 1.0,
    spot_light_intensity_scale: 1.35,
    lights_min_radius: 0.08,
    lights_suppress_native_point_pass: true,
    lights_split_vehicle_headlights: true,
    lights_vehicle_headlight_half_spacing: 0.72,
    point_light_radius_scale: 1.0,
    spot_light_radius_scale: 1.0,
    point_light_color_scale: [1.0, 1.0, 1.0],
    spot_light_color_scale: [1.0, 1.0, 1.0],
    dynamic_light_intensity_scale: 1.15,
    dynamic_light_radius_scale: 1.0,
    light_volumetric_scale: 1.0,
    atmosphere_sync_fog: true,
    atmosphere_sync_color_grade: true,
    atmosphere_sync_game_values: true,
    atmosphere_dirty_epsilon: 0.01,
    atmosphere_fog_color_strength: 1.0,
    atmosphere_grade_strength: 0.2,
});

// Lock-free `[V58-REMIX-API]` telemetry accumulators (reset every 300 frames)
static QPC_FREQ: AtomicU64 = AtomicU64::new(0);
static API_CPU_US: AtomicU64 = AtomicU64::new(0);
static API_FRAMES: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_ACTIVE_POINT: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_ACTIVE_SPOT: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_CACHED_LIGHTS: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_CREATED_LIGHTS: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_DESTROYED_LIGHTS: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_REAR_LIGHTS: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_SUPPRESSED_ADDITIVE: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_CAMERA_CUTS: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_ATMO_UPDATES: AtomicU32 = AtomicU32::new(0);
static TELEMETRY_ENGINE_LIGHTS_RAW: AtomicU32 = AtomicU32::new(0);

#[inline]
fn qpc_now() -> i64 {
    let mut t = 0i64;
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

#[inline]
fn qpc_freq() -> u64 {
    let f = QPC_FREQ.load(Ordering::Relaxed);
    if f != 0 {
        return f;
    }
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let val = freq.max(1) as u64;
    QPC_FREQ.store(val, Ordering::Relaxed);
    val
}

pub struct ApiCpuTimer {
    start: i64,
}

impl ApiCpuTimer {
    #[inline]
    pub fn start() -> Self {
        Self { start: qpc_now() }
    }
}

impl Drop for ApiCpuTimer {
    #[inline]
    fn drop(&mut self) {
        let end = qpc_now();
        if end > self.start {
            let us = (((end - self.start) as f64) * 1_000_000.0 / (qpc_freq() as f64)) as u64;
            API_CPU_US.fetch_add(us, Ordering::Relaxed);
        }
    }
}

// Lock-free V60 Stage 0 hot-path mirrors (zero SrwLock on draw path when disabled)
static STATIC_FFP_BYPASS_ACTIVE: AtomicBool = AtomicBool::new(false);
static STATIC_FFP_EXCLUDE_COUNT: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn static_ffp_bypass_enabled() -> bool {
    STATIC_FFP_BYPASS_ACTIVE.load(Ordering::Relaxed)
}

#[inline]
pub fn is_static_ffp_vs_excluded(vs_hash: u64) -> bool {
    if vs_hash == 0 || STATIC_FFP_EXCLUDE_COUNT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let cfg = CONFIG.read();
    let n = (cfg.static_ffp_exclude_vs_count as usize).min(MAX_STATIC_FFP_EXCLUDES);
    cfg.static_ffp_exclude_vs[..n].contains(&vs_hash)
}

fn sync_static_ffp_atomics(cfg: &RemixApiConfig) {
    STATIC_FFP_BYPASS_ACTIVE.store(cfg.static_ffp_bypass, Ordering::Relaxed);
    STATIC_FFP_EXCLUDE_COUNT.store(cfg.static_ffp_exclude_vs_count as u32, Ordering::Relaxed);
}

pub fn configure_remix_api_from_ini_path(ini_path: &str) {
    let text = std::fs::read_to_string(ini_path).unwrap_or_default();
    let cfg = parse_remix_api_ini(&text);
    sync_static_ffp_atomics(&cfg);
    *CONFIG.write() = cfg;
    log_msg!(
        "[V58-REMIX-API] Config loaded camera={} cameraCut={} lights={} atmosphere={} staticFfpBypass={} excludeVs={} water={} staticWorld={} maxLights={} radius={:.0} rearRadius={:.0} suppressNativePoint={} splitHeadlights={} pointScale={:.2} spotScale={:.2}\n",
        cfg.api_camera_enabled as i32,
        cfg.api_camera_cut_enabled as i32,
        cfg.api_lights_enabled as i32,
        cfg.api_atmosphere_enabled as i32,
        cfg.static_ffp_bypass as i32,
        cfg.static_ffp_exclude_vs_count,
        cfg.api_water_enabled as i32,
        cfg.api_static_world_enabled as i32,
        cfg.lights_max_count,
        cfg.lights_radius,
        cfg.rear_lights_radius,
        cfg.lights_suppress_native_point_pass as i32,
        cfg.lights_split_vehicle_headlights as i32,
        cfg.point_light_intensity_scale,
        cfg.spot_light_intensity_scale
    );
}

pub fn remix_api_config() -> RemixApiConfig {
    *CONFIG.read()
}

pub fn set_remix_api_config_for_test(cfg: RemixApiConfig) {
    let clean = cfg.sanitized();
    sync_static_ffp_atomics(&clean);
    *CONFIG.write() = clean;
}

pub fn set_remix_api_config(cfg: RemixApiConfig) {
    let clean = cfg.sanitized();
    sync_static_ffp_atomics(&clean);
    *CONFIG.write() = clean;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RemixApiLiveStats {
    pub connected: bool,
    pub engine_raw: u32,
    pub active_point: u32,
    pub active_spot: u32,
    pub cached_handles: u32,
    pub rear_lights: u32,
    pub suppressed_additive: u32,
    pub camera_cuts: u32,
    pub atmo_updates: u32,
}

pub fn remix_api_live_stats() -> RemixApiLiveStats {
    RemixApiLiveStats {
        connected: is_connected(),
        engine_raw: TELEMETRY_ENGINE_LIGHTS_RAW.load(Ordering::Relaxed),
        active_point: TELEMETRY_ACTIVE_POINT.load(Ordering::Relaxed),
        active_spot: TELEMETRY_ACTIVE_SPOT.load(Ordering::Relaxed),
        cached_handles: TELEMETRY_CACHED_LIGHTS.load(Ordering::Relaxed),
        rear_lights: TELEMETRY_REAR_LIGHTS.load(Ordering::Relaxed),
        suppressed_additive: TELEMETRY_SUPPRESSED_ADDITIVE.load(Ordering::Relaxed),
        camera_cuts: TELEMETRY_CAMERA_CUTS.load(Ordering::Relaxed),
        atmo_updates: TELEMETRY_ATMO_UPDATES.load(Ordering::Relaxed),
    }
}

pub fn is_connected() -> bool {
    CLIENT
        .read()
        .as_ref()
        .is_some_and(|st| st.capabilities.connected)
}

pub fn capabilities() -> RemixApiCapabilities {
    CLIENT
        .read()
        .as_ref()
        .map_or_else(RemixApiCapabilities::default, |st| st.capabilities)
}

pub fn ensure_connected() -> bool {
    if is_connected() {
        return true;
    }
    let mut guard = CLIENT.write();
    let st = guard.get_or_insert_with(ClientState::new);
    if st.capabilities.connected {
        return true;
    }
    if st.attempts >= 5 {
        return false;
    }
    let d3d9_w: [u16; 9] = [
        b'd' as u16,
        b'3' as u16,
        b'd' as u16,
        b'9' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];
    let bridge = unsafe { GetModuleHandleW(d3d9_w.as_ptr()) };
    if bridge.is_null() {
        return false;
    }
    if !st.abi_checked {
        st.abi_checked = true;
        st.bridge_identity = identify_remix_bridge(bridge);
        st.abi_valid = st.bridge_identity != RemixBridgeIdentity::Unknown;
        if !st.abi_valid {
            log_msg!("[V58-REMIX-API] Unknown d3d9.dll bridge ABI; Remix API disabled (D3D9 fallback active)\n");
        }
    }
    if !st.abi_valid {
        return false;
    }
    let now = unsafe { GetTickCount() };
    if st.attempts != 0 && now.wrapping_sub(st.last_attempt) < 2000 {
        return false;
    }
    st.last_attempt = now;
    st.attempts += 1;

    let proc = unsafe { GetProcAddress(bridge, b"remixapi_InitializeLibrary\0".as_ptr()) };
    let Some(proc_fn) = proc else {
        return false;
    };
    let initialize: PfnInitializeLibrary = unsafe { std::mem::transmute(proc_fn) };

    let versions: &[u64] = match st.bridge_identity {
        RemixBridgeIdentity::VerifiedV1 => {
            &[REMIXAPI_VERSION_LEGACY_0_1000_0, REMIXAPI_VERSION_1_0_0]
        }
        _ => &[REMIXAPI_VERSION_1_0_0, REMIXAPI_VERSION_LEGACY_0_1000_0],
    };

    let mut buffer = RemixApiInterfaceBuffer::default();
    let mut status = REMIXAPI_ERROR_CODE_INCOMPATIBLE_VERSION;
    let mut chosen_version = 0u64;
    for &ver in versions {
        buffer = RemixApiInterfaceBuffer::default();
        let info = RemixApiInitializeLibraryInfo {
            s_type: REMIXAPI_STRUCT_TYPE_INITIALIZE_LIBRARY_INFO,
            p_next: std::ptr::null_mut(),
            version: ver,
        };
        status = unsafe { initialize(&info, std::ptr::addr_of_mut!(buffer).cast()) };
        if status == REMIXAPI_ERROR_CODE_SUCCESS {
            chosen_version = ver;
            break;
        }
        if status != REMIXAPI_ERROR_CODE_INCOMPATIBLE_VERSION {
            break;
        }
    }

    let api = buffer.interface;
    let Some(set_cfg) = api.set_config_variable else {
        log_msg!(
            "[V58-REMIX-API] InitializeLibrary failed status={} setConfig=0 attempt={}\n",
            status,
            st.attempts
        );
        return false;
    };
    let set_cfg_ptr = set_cfg as *const c_void;
    let in_module = ptr_in_module(bridge, set_cfg_ptr);
    let legacy_ok = if st.bridge_identity == RemixBridgeIdentity::VerifiedV1 {
        set_cfg_ptr == unsafe { (bridge as *const u8).add(0x62e20).cast() }
    } else {
        true
    };
    if status != REMIXAPI_ERROR_CODE_SUCCESS || !in_module || !legacy_ok {
        log_msg!(
            "[V58-REMIX-API] InitializeLibrary rejected status={} inModule={} legacyOk={} attempt={}\n",
            status,
            in_module as i32,
            legacy_ok as i32,
            st.attempts
        );
        return false;
    }

    let ext = unsafe { RemixApiExtensions::probe(bridge) };
    let caps = RemixApiCapabilities::from_probed(&api, &ext, st.bridge_identity, chosen_version);
    st.interface = api;
    st.extensions = ext;
    st.capabilities = caps;
    st.negotiated_version = chosen_version;

    log_msg!(
        "[V57-REMIX-API] Connected api={}.{}.{} bridge={:?} setConfig=1 createLight={} drawInstance={} setGameValue={} retained={} colorGrade={} memPressure={}\n",
        caps.api_major,
        caps.api_minor,
        caps.api_patch,
        st.bridge_identity,
        caps.create_light as i32,
        caps.draw_instance as i32,
        caps.set_game_value as i32,
        caps.retained as i32,
        caps.color_grade as i32,
        caps.mem_pressure as i32
    );
    log_msg!(
        "[V58-REMIX-API] ABI audit: setupCamera={} cameraCutExt={} updateLightReal={} hostSettings={} retained={} colorGrade={} setGameValue={} memPressure={} vramCompaction={} (32-bit bridge fallback active for absent exports)\n",
        caps.setup_camera as i32,
        caps.camera_cut_ext as i32,
        caps.update_light_definition_real as i32,
        caps.host_settings as i32,
        caps.retained as i32,
        caps.color_grade as i32,
        caps.set_game_value as i32,
        caps.mem_pressure as i32,
        caps.vram_compaction as i32
    );
    true
}

pub fn set_config_variable(key: &str, value: &str) -> bool {
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.set_config_variable)
    };
    let Some(set_cfg) = f else {
        return false;
    };
    let Ok(c_key) = CString::new(key) else {
        return false;
    };
    let Ok(c_val) = CString::new(value) else {
        return false;
    };
    let status = unsafe { set_cfg(c_key.as_ptr(), c_val.as_ptr()) };
    if status != REMIXAPI_ERROR_CODE_SUCCESS {
        let mut guard = CLIENT.write();
        if let Some(st) = guard.as_mut() {
            let n = st.set_config_failures;
            st.set_config_failures += 1;
            if n < 8 {
                log_msg!("[V58-REMIX-API] SetConfigVariable failed key={} status={}\n", key, status);
            }
        }
        return false;
    }
    true
}

pub fn set_game_value(key: &str, value: &str) -> bool {
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.set_game_value)
    };
    let Some(set_gv) = f else {
        return false;
    };
    let Ok(c_key) = CString::new(key) else {
        return false;
    };
    let Ok(c_val) = CString::new(value) else {
        return false;
    };
    let status = unsafe { set_gv(c_key.as_ptr(), c_val.as_ptr()) };
    if status != REMIXAPI_ERROR_CODE_SUCCESS {
        let mut guard = CLIENT.write();
        if let Some(st) = guard.as_mut() {
            let n = st.set_game_value_failures;
            st.set_game_value_failures += 1;
            if n < 8 {
                log_msg!("[V58-REMIX-API] SetGameValue failed key={} status={}\n", key, status);
            }
        }
        return false;
    }
    true
}

pub fn set_color_grade(grade: &RemixApiColorGradeEXT) -> bool {
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.extensions.set_color_grade)
    };
    let Some(set_cg) = f else {
        return false;
    };
    let status = unsafe { set_cg(grade as *const RemixApiColorGradeEXT) };
    if status != REMIXAPI_ERROR_CODE_SUCCESS {
        let mut guard = CLIENT.write();
        if let Some(st) = guard.as_mut() {
            let n = st.color_grade_failures;
            st.color_grade_failures += 1;
            if n < 8 {
                log_msg!("[V58-REMIX-API] SetColorGrade failed status={}\n", status);
            }
        }
        return false;
    }
    true
}

pub fn setup_camera(info: &RemixApiCameraInfo) -> bool {
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.setup_camera)
    };
    let Some(setup_cam) = f else {
        return false;
    };
    let status = unsafe { setup_cam(info as *const RemixApiCameraInfo) };
    if status != REMIXAPI_ERROR_CODE_SUCCESS {
        let mut guard = CLIENT.write();
        if let Some(st) = guard.as_mut() {
            let n = st.camera_failures;
            st.camera_failures += 1;
            if n < 8 {
                log_msg!("[V58-REMIX-API] SetupCamera failed status={}\n", status);
            }
        }
        return false;
    }
    true
}

pub fn create_light(info: &RemixApiLightInfo) -> Option<RemixApiLightHandle> {
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.create_light)
    };
    let create = f?;
    let mut handle: RemixApiLightHandle = std::ptr::null_mut();
    let status = unsafe { create(info as *const RemixApiLightInfo, &mut handle) };
    if status != REMIXAPI_ERROR_CODE_SUCCESS || handle.is_null() {
        let mut guard = CLIENT.write();
        if let Some(st) = guard.as_mut() {
            let n = st.light_failures;
            st.light_failures += 1;
            if n < 8 {
                log_msg!(
                    "[V58-REMIX-API] CreateLight failed hash={:016X} status={}\n",
                    info.hash,
                    status
                );
            }
        }
        return None;
    }
    Some(handle)
}

pub fn destroy_light(handle: RemixApiLightHandle) -> bool {
    if handle.is_null() {
        return true;
    }
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.destroy_light)
    };
    let Some(destroy) = f else {
        return false;
    };
    let status = unsafe { destroy(handle) };
    status == REMIXAPI_ERROR_CODE_SUCCESS
}

pub fn draw_light_instance(handle: RemixApiLightHandle) -> bool {
    if handle.is_null() {
        return false;
    }
    let _timer = ApiCpuTimer::start();
    let f = {
        let guard = CLIENT.read();
        guard.as_ref().and_then(|st| st.interface.draw_light_instance)
    };
    let Some(draw) = f else {
        return false;
    };
    let status = unsafe { draw(handle) };
    status == REMIXAPI_ERROR_CODE_SUCCESS
}

// ============================================================================
// `[V58-REMIX-API]` Telemetry Recording & 300-Frame Report
// ============================================================================

pub fn record_frame_tick() {
    API_FRAMES.fetch_add(1, Ordering::Relaxed);
}

pub fn record_camera_cut() {
    TELEMETRY_CAMERA_CUTS.fetch_add(1, Ordering::Relaxed);
}

pub fn record_atmosphere_updates(count: u32) {
    if count > 0 {
        TELEMETRY_ATMO_UPDATES.fetch_add(count, Ordering::Relaxed);
    }
}

pub fn record_suppressed_additive_pass() {
    TELEMETRY_SUPPRESSED_ADDITIVE.fetch_add(1, Ordering::Relaxed);
}

pub fn record_lights_frame_snapshot(
    raw_engine_lights: u32,
    active_point: u32,
    active_spot: u32,
    cached_handles: u32,
    created: u32,
    destroyed: u32,
    rear_kept: u32,
) {
    TELEMETRY_ENGINE_LIGHTS_RAW.store(raw_engine_lights, Ordering::Relaxed);
    TELEMETRY_ACTIVE_POINT.store(active_point, Ordering::Relaxed);
    TELEMETRY_ACTIVE_SPOT.store(active_spot, Ordering::Relaxed);
    TELEMETRY_CACHED_LIGHTS.store(cached_handles, Ordering::Relaxed);
    if created > 0 {
        TELEMETRY_CREATED_LIGHTS.fetch_add(created, Ordering::Relaxed);
    }
    if destroyed > 0 {
        TELEMETRY_DESTROYED_LIGHTS.fetch_add(destroyed, Ordering::Relaxed);
    }
    TELEMETRY_REAR_LIGHTS.store(rear_kept, Ordering::Relaxed);
}

pub fn report_remix_api_telemetry() {
    let caps = capabilities();
    let cfg = remix_api_config();
    let frames = API_FRAMES.swap(0, Ordering::Relaxed).max(1);
    let total_us = API_CPU_US.swap(0, Ordering::Relaxed);
    let avg_ms = (total_us as f64) / 1000.0 / (frames as f64);

    let raw_lights = TELEMETRY_ENGINE_LIGHTS_RAW.load(Ordering::Relaxed);
    let active_point = TELEMETRY_ACTIVE_POINT.load(Ordering::Relaxed);
    let active_spot = TELEMETRY_ACTIVE_SPOT.load(Ordering::Relaxed);
    let cached = TELEMETRY_CACHED_LIGHTS.load(Ordering::Relaxed);
    let created = TELEMETRY_CREATED_LIGHTS.swap(0, Ordering::Relaxed);
    let destroyed = TELEMETRY_DESTROYED_LIGHTS.swap(0, Ordering::Relaxed);
    let rear_lights = TELEMETRY_REAR_LIGHTS.load(Ordering::Relaxed);
    let suppressed_add = TELEMETRY_SUPPRESSED_ADDITIVE.swap(0, Ordering::Relaxed);
    let cuts = TELEMETRY_CAMERA_CUTS.swap(0, Ordering::Relaxed);
    let atmo_updates = TELEMETRY_ATMO_UPDATES.swap(0, Ordering::Relaxed);

    log_msg!(
        "[V58-REMIX-API] connected={} api={}.{}.{} caps(retained={} camera={} cameraCutExt={} hostSettings={} atmosphere={} memPressure={}) switches(cam={} cut={} lights={} atmo={}) lights(engineRaw={} point={} spot={} cached={} created={} destroyed={} rear360={} suppressedAdd={}) cameraCuts={} atmoDirtyUpdates={} apiCpuMsPerFrame={:.3}\n",
        caps.connected as i32,
        caps.api_major,
        caps.api_minor,
        caps.api_patch,
        caps.retained as i32,
        caps.setup_camera as i32,
        caps.camera_cut_ext as i32,
        caps.host_settings as i32,
        (caps.color_grade || caps.set_config || caps.set_game_value) as i32,
        caps.mem_pressure as i32,
        cfg.api_camera_enabled as i32,
        cfg.api_camera_cut_enabled as i32,
        cfg.api_lights_enabled as i32,
        cfg.api_atmosphere_enabled as i32,
        raw_lights,
        active_point,
        active_spot,
        cached,
        created,
        destroyed,
        rear_lights,
        suppressed_add,
        cuts,
        atmo_updates,
        avg_ms
    );
}
