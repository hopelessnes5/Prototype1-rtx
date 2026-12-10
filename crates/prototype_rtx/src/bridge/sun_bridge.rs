use crate::bridge::remix_api_client::{
    ensure_connected, is_connected, set_config_variable,
};
use crate::bridge::sky_reader_client::read_remix_sky_mode;
use crate::ffi::d3d9::{
    dev_get_pixel_shader_constant_f, dev_get_vertex_shader_constant_f, failed, IDirect3DDevice9,
};
use crate::log_msg;
use crate::math::sun_math::{recover_sky_sun, sky_sun_radiance, SunPose};
use crate::policy::sky_reader_protocol::{verified_sky_mode, SkyReaderSnapshot};
use crate::sync::SrwLock;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::WindowsProgramming::{
    GetPrivateProfileIntA, GetPrivateProfileStringA,
};

struct SunState {
    enabled: bool,
    enable_fallback: bool,
    connected_logged: bool,
    radiance_scale: f32,
    sample_radiance: [f32; 3],
    sent_radiance: [f32; 3],
    last_sky_mode: i32,
    owns_fallback: bool,
    have_sample: bool,
    have_sent: bool,
    stale_reported: bool,
    sample: SunPose,
    sent: SunPose,
    sample_time: u32,
    last_send: u32,
    updates: u32,
}

unsafe impl Send for SunState {}

impl SunState {
    fn new() -> Self {
        Self {
            enabled: true,
            enable_fallback: true,
            connected_logged: false,
            radiance_scale: 2.0,
            sample_radiance: [0.0; 3],
            sent_radiance: [0.0; 3],
            last_sky_mode: -99,
            owns_fallback: false,
            have_sample: false,
            have_sent: false,
            stale_reported: false,
            sample: SunPose {
                ray: [0.0; 3],
                elevation: 0.0,
                rotation: 0.0,
            },
            sent: SunPose {
                ray: [0.0; 3],
                elevation: 0.0,
                rotation: 0.0,
            },
            sample_time: 0,
            last_send: 0,
            updates: 0,
        }
    }
}

static STATE: SrwLock<Option<SunState>> = SrwLock::new(None);

fn with_sun_state<R>(f: impl FnOnce(&mut SunState) -> R) -> R {
    let mut guard = STATE.write();
    let st = guard.get_or_insert_with(SunState::new);
    f(st)
}

// Lock-free sun pose + radiance mirror for engine visibility worker threads (Smart 360°)
// and atmosphere/color-grade sync (`api_atmosphere`).
// Seq-lock style generation counter avoids torn reads across the floats.
static LIVE_SUN_SEQ: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_VALID: AtomicBool = AtomicBool::new(false);
static LIVE_SUN_RAY_X: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_RAY_Y: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_RAY_Z: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_ELEVATION: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_ROTATION: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_RAD_R: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_RAD_G: AtomicU32 = AtomicU32::new(0);
static LIVE_SUN_RAD_B: AtomicU32 = AtomicU32::new(0);
static LIVE_SKY_MODE: AtomicI32 = AtomicI32::new(0);

fn publish_live_sun(pose: Option<SunPose>, radiance: [f32; 3]) {
    LIVE_SUN_SEQ.fetch_add(1, Ordering::AcqRel);
    match pose {
        Some(p) => {
            LIVE_SUN_RAY_X.store(p.ray[0].to_bits(), Ordering::Relaxed);
            LIVE_SUN_RAY_Y.store(p.ray[1].to_bits(), Ordering::Relaxed);
            LIVE_SUN_RAY_Z.store(p.ray[2].to_bits(), Ordering::Relaxed);
            LIVE_SUN_ELEVATION.store(p.elevation.to_bits(), Ordering::Relaxed);
            LIVE_SUN_ROTATION.store(p.rotation.to_bits(), Ordering::Relaxed);
            LIVE_SUN_RAD_R.store(radiance[0].to_bits(), Ordering::Relaxed);
            LIVE_SUN_RAD_G.store(radiance[1].to_bits(), Ordering::Relaxed);
            LIVE_SUN_RAD_B.store(radiance[2].to_bits(), Ordering::Relaxed);
            LIVE_SUN_VALID.store(true, Ordering::Release);
        }
        None => {
            LIVE_SUN_VALID.store(false, Ordering::Release);
        }
    }
    LIVE_SUN_SEQ.fetch_add(1, Ordering::Release);
}

pub fn current_sun_pose() -> Option<SunPose> {
    current_sun_pose_and_radiance().map(|(pose, _)| pose)
}

pub fn current_sun_pose_and_radiance() -> Option<(SunPose, [f32; 3])> {
    if !LIVE_SUN_VALID.load(Ordering::Acquire) {
        return None;
    }
    for _ in 0..4 {
        let s0 = LIVE_SUN_SEQ.load(Ordering::Acquire);
        if (s0 & 1) != 0 {
            continue;
        }
        if !LIVE_SUN_VALID.load(Ordering::Acquire) {
            return None;
        }
        let pose = SunPose {
            ray: [
                f32::from_bits(LIVE_SUN_RAY_X.load(Ordering::Relaxed)),
                f32::from_bits(LIVE_SUN_RAY_Y.load(Ordering::Relaxed)),
                f32::from_bits(LIVE_SUN_RAY_Z.load(Ordering::Relaxed)),
            ],
            elevation: f32::from_bits(LIVE_SUN_ELEVATION.load(Ordering::Relaxed)),
            rotation: f32::from_bits(LIVE_SUN_ROTATION.load(Ordering::Relaxed)),
        };
        let rad = [
            f32::from_bits(LIVE_SUN_RAD_R.load(Ordering::Relaxed)),
            f32::from_bits(LIVE_SUN_RAD_G.load(Ordering::Relaxed)),
            f32::from_bits(LIVE_SUN_RAD_B.load(Ordering::Relaxed)),
        ];
        let s1 = LIVE_SUN_SEQ.load(Ordering::Acquire);
        if s0 == s1 {
            return Some((pose, rad));
        }
    }
    None
}

pub fn current_runtime_sky_mode() -> i32 {
    LIVE_SKY_MODE.load(Ordering::Relaxed)
}

pub fn set_sun_pose_for_test(pose: Option<SunPose>) {
    publish_live_sun(pose, [1.0, 1.0, 1.0]);
}

pub fn remix_api_connected() -> bool {
    is_connected()
}

fn initialize_api(state: &mut SunState) -> bool {
    if !ensure_connected() {
        return false;
    }
    if !state.connected_logged {
        state.connected_logged = true;
        log_msg!("[V19-SUN] Verified Remix Plus runtime API connected\n");
    }
    true
}

fn format_number(x: f32) -> String {
    format!("{:.7}", x)
}

/// Optional Remix Plus v2.0.0 helper: notifies the runtime via `rtx.skyProvider.worldChangeCount`
/// (from `docs/RemixSkyAPI.md`) when a major scene/world reset occurs (e.g. device reset or teleport)
/// ONLY when NUMOS (`skyMode > 0`) is active, so original sky and user NUMOS parameters stay untouched.
pub fn notify_world_change(generation: u32) {
    if is_connected() && LIVE_SKY_MODE.load(Ordering::Relaxed) > 0 {
        let val = generation.to_string();
        let _ = set_config_variable("rtx.skyProvider.worldChangeCount", &val);
    }
}

pub fn configure_sun_bridge(ini: &str) {
    let Ok(c_ini) = CString::new(ini) else {
        return;
    };
    with_sun_state(|state| {
        unsafe {
            state.enabled = GetPrivateProfileIntA(
                b"Sun\0".as_ptr(),
                b"Enabled\0".as_ptr(),
                1,
                c_ini.as_ptr() as *const u8,
            ) != 0;
            state.enable_fallback = GetPrivateProfileIntA(
                b"Sun\0".as_ptr(),
                b"EnableFallbackLight\0".as_ptr(),
                1,
                c_ini.as_ptr() as *const u8,
            ) != 0;
            let mut scale = [0u8; 64];
            let len = GetPrivateProfileStringA(
                b"Sun\0".as_ptr(),
                b"RadianceScale\0".as_ptr(),
                b"2.0\0".as_ptr(),
                scale.as_mut_ptr(),
                scale.len() as u32,
                c_ini.as_ptr() as *const u8,
            ) as usize;
            let s = std::str::from_utf8(&scale[..len.min(scale.len())])
                .unwrap_or("2.0")
                .trim();
            let mut value = s.parse::<f32>().unwrap_or(2.0);
            if !value.is_finite() || !(0.0..=100.0).contains(&value) {
                value = 2.0;
            }
            state.radiance_scale = value;
        }
        state.have_sent = false;
        log_msg!(
            "[V19-SUN] enabled={} fallback={} radianceScale={:.3}; original sky only, Numos untouched\n",
            state.enabled as i32,
            state.enable_fallback as i32,
            state.radiance_scale
        );
    });
}

pub unsafe fn observe_sky_sun(device: *mut IDirect3DDevice9, ps: u64, vs: u64) {
    if ps != 0x1559_FD7C_EBA2_424E || vs != 0x7213_F080_B725_08C8 {
        return;
    }
    with_sun_state(|state| {
        if !state.enabled {
            return;
        }
        let mut light = [0.0f32; 4];
        let mut color = [0.0f32; 4];
        let mut world = [0.0f32; 16];
        if failed(dev_get_pixel_shader_constant_f(
            device,
            12,
            light.as_mut_ptr(),
            1,
        )) || failed(dev_get_pixel_shader_constant_f(
            device,
            3,
            color.as_mut_ptr(),
            1,
        )) || failed(dev_get_vertex_shader_constant_f(
            device,
            4,
            world.as_mut_ptr(),
            4,
        )) {
            return;
        }
        let mut value = SunPose::default();
        let mut radiance = [0.0f32; 3];
        let light3 = [light[0], light[1], light[2]];
        let color3 = [color[0], color[1], color[2]];
        if recover_sky_sun(&light3, &world, &mut value)
            && sky_sun_radiance(&color3, state.radiance_scale, &mut radiance)
        {
            if state.stale_reported {
                log_msg!("[V19-SUN] Sky samples resumed\n");
            }
            state.stale_reported = false;
            state.sample = value;
            state.sample_radiance = radiance;
            state.sample_time = GetTickCount();
            state.have_sample = true;
            publish_live_sun(Some(value), radiance);
        }
    });
}

fn should_disable_fallback(state: &SunState, mode: Option<i32>) -> bool {
    if !state.enabled {
        return state.owns_fallback;
    }
    mode.is_some_and(|mode| mode > 0)
        && (state.owns_fallback || (state.enable_fallback && !state.have_sent))
}

pub fn update_sun_bridge() {
    with_sun_state(|state| unsafe {
        let now = GetTickCount();
        let mut sky = SkyReaderSnapshot::default();
        let read = state.enabled && read_remix_sky_mode(&mut sky);
        let mode = if read {
            verified_sky_mode(sky, GetTickCount())
        } else {
            None
        };
        if let Some(mode) = mode {
            LIVE_SKY_MODE.store(mode, Ordering::Relaxed);
        }
        let reported_mode = mode.unwrap_or(-1);
        if reported_mode != state.last_sky_mode {
            log_msg!(
                "[V19-SUN] runtime skyMode={} status={} (0 original; others stop sync)\n",
                reported_mode,
                sky.status
            );
            state.last_sky_mode = reported_mode;
            state.have_sent = false;
        }
        if mode != Some(0) {
            // Disable only the plugin-controlled fallback; never touch Numos sun,
            // time cycle, sky mode or radiance on this path.
            if should_disable_fallback(state, mode) {
                if initialize_api(state) && set_config_variable("rtx.fallbackLightMode", "0") {
                    state.owns_fallback = false;
                    state.have_sent = true;
                    log_msg!("[V19-SUN] Original-sky fallback off\n");
                }
            }
            return;
        }
        if state.have_sample
            && now.wrapping_sub(state.sample_time) > 2000
            && !state.stale_reported
        {
            log_msg!("[V19-SUN] No sky draw for 2s; holding last original-sky light (cutscene/interior/loading)\n");
            state.stale_reported = true;
        }
        if !state.have_sample
            || now.wrapping_sub(state.sample_time) > 2000
            || now.wrapping_sub(state.last_send) < 250
        {
            return;
        }
        if state.have_sent {
            let mut difference = 0.0f32;
            for i in 0..3 {
                difference += (state.sample.ray[i] - state.sent.ray[i]).abs()
                    + (state.sample_radiance[i] - state.sent_radiance[i]).abs();
            }
            if difference < 0.0001 && now.wrapping_sub(state.last_send) < 5000 {
                return;
            }
        }
        if !initialize_api(state) {
            return;
        }
        state.last_send = now;
        let dir_str = format!(
            "{}, {}, {}",
            format_number(state.sample.ray[0]),
            format_number(state.sample.ray[1]),
            format_number(state.sample.ray[2])
        );
        let rad_str = format!(
            "{}, {}, {}",
            format_number(state.sample_radiance[0]),
            format_number(state.sample_radiance[1]),
            format_number(state.sample_radiance[2])
        );
        let mut ok = set_config_variable("rtx.fallbackLightDirection", &dir_str);
        ok = set_config_variable("rtx.fallbackLightRadiance", &rad_str) && ok;
        if state.enable_fallback {
            ok = set_config_variable("rtx.fallbackLightType", "0") && ok;
            let active = set_config_variable("rtx.fallbackLightMode", "2");
            state.owns_fallback = state.owns_fallback || active;
            ok = active && ok;
        }
        if ok {
            state.sent = state.sample;
            state.sent_radiance = state.sample_radiance;
            state.have_sent = true;
            let u = state.updates;
            state.updates += 1;
            if u < 4 || state.updates % 120 == 0 {
                log_msg!(
                    "[V19-SUN] direction={:.6},{:.6},{:.6} radiance={:.4},{:.4},{:.4} updates={}\n",
                    state.sample.ray[0],
                    state.sample.ray[1],
                    state.sample.ray[2],
                    state.sample_radiance[0],
                    state.sample_radiance[1],
                    state.sample_radiance[2],
                    state.updates
                );
            }
        }
    });
}

pub fn reset_sun_observation() {
    with_sun_state(|state| {
        state.have_sample = false;
        state.have_sent = false;
        state.stale_reported = false;
    });
    publish_live_sun(None, [0.0; 3]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::sky_reader_protocol::SKY_READER_MAGIC;

    #[test]
    fn unknown_sky_mode_holds_fallback_until_verified_mode_returns() {
        let mut state = SunState::new();
        state.owns_fallback = true;
        let mut sky = SkyReaderSnapshot {
            magic: SKY_READER_MAGIC,
            tick: 100,
            status: 1,
            sky_mode: 0,
            server_pid: 42,
        };

        let unknown = verified_sky_mode(sky, 16_000);
        assert_eq!(unknown, None);
        assert!(!should_disable_fallback(&state, unknown));

        sky.tick = 16_001;
        let original = verified_sky_mode(sky, 16_001);
        assert_eq!(original, Some(0));
        assert!(!should_disable_fallback(&state, original));

        sky.sky_mode = 1;
        sky.status = 4;
        assert!(!should_disable_fallback(&state, verified_sky_mode(sky, 16_001)));
        sky.status = 1;
        assert!(should_disable_fallback(&state, verified_sky_mode(sky, 16_001)));

        state.enabled = false;
        assert!(should_disable_fallback(&state, None));
    }
}
