// V58 Direct Engine Lights Bridge over Remix API 1.0.0 (`CreateLight` / `DestroyLight` / `DrawLightInstance`).
// - Consumes unculled 360° `pure3d::Light` snapshots captured directly from `prototypeenginef.dll`
//   (`engine::lights`, LightingManager::CollectFrameLights) — never scrapes D3D9 shader constants.
// - Applies Smart 360° rear light budgeting, `intensity / dist²` prioritization, paired vehicle
//   headlight splitting, and persistent `LightHandleCache` reuse.
// - Exposes `should_suppress_native_additive_light_pass()` so native D3D9 additive light passes
//   are suppressed cleanly while API lights are active (preventing double lighting) and restored
//   immediately on D3D9 fallback (`ApiLightsEnabled=0`).

use crate::bridge::remix_api_client::{
    capabilities, create_light, destroy_light, draw_light_instance, ensure_connected,
    record_lights_frame_snapshot, remix_api_config,
};
use crate::engine::lights::{clear_engine_lights_snapshot, snapshot_engine_lights};
use crate::engine::main_camera::current_main_camera_eye_forward;
use crate::engine::visibility::{
    add_preserved_lights, is_smart360_active, smart360_config_snapshot,
};
use crate::ffi::remix_api::{
    RemixApiFloat3D, RemixApiLightHandle, RemixApiLightInfo, RemixApiLightInfoSphereEXT,
    REMIXAPI_STRUCT_TYPE_LIGHT_INFO, REMIXAPI_STRUCT_TYPE_LIGHT_INFO_SPHERE_EXT,
};
use crate::policy::api_lights_policy::{
    convert_and_budget_lights, ConvertedApiLight, LightHandleCache,
};
use crate::sync::SrwLock;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

struct ApiLightsState {
    cache: LightHandleCache<RemixApiLightHandle>,
}

unsafe impl Send for ApiLightsState {}

impl ApiLightsState {
    fn new() -> Self {
        Self {
            cache: LightHandleCache::new(2),
        }
    }
}

static STATE: SrwLock<Option<ApiLightsState>> = SrwLock::new(None);
static SUPPRESS_NATIVE_ADDITIVE: AtomicBool = AtomicBool::new(false);

fn with_lights_state<R>(f: impl FnOnce(&mut ApiLightsState) -> R) -> R {
    let mut guard = STATE.write();
    let st = guard.get_or_insert_with(ApiLightsState::new);
    f(st)
}

#[inline]
pub fn should_suppress_native_additive_light_pass() -> bool {
    SUPPRESS_NATIVE_ADDITIVE.load(Ordering::Relaxed)
}

fn create_remix_sphere_light(
    api_hash: u64,
    light: &ConvertedApiLight,
) -> Option<RemixApiLightHandle> {
    let mut sphere_ext = RemixApiLightInfoSphereEXT {
        s_type: REMIXAPI_STRUCT_TYPE_LIGHT_INFO_SPHERE_EXT,
        p_next: std::ptr::null_mut(),
        position: RemixApiFloat3D {
            x: light.position[0],
            y: light.position[1],
            z: light.position[2],
        },
        radius: light.radius,
        shaping_hasvalue: if light.is_spot { 1 } else { 0 },
        shaping_direction: RemixApiFloat3D {
            x: light.direction[0],
            y: light.direction[1],
            z: light.direction[2],
        },
        shaping_cone_angle_degrees: light.cone_angle_deg,
        shaping_cone_softness: light.cone_softness,
        shaping_focus_exponent: light.focus_exponent,
        volumetric_radiance_scale: light.volumetric_scale,
    };

    let info = RemixApiLightInfo {
        s_type: REMIXAPI_STRUCT_TYPE_LIGHT_INFO,
        p_next: (&mut sphere_ext as *mut RemixApiLightInfoSphereEXT).cast::<c_void>(),
        hash: api_hash,
        radiance: RemixApiFloat3D {
            x: light.radiance[0],
            y: light.radiance[1],
            z: light.radiance[2],
        },
        is_dynamic: if light.is_dynamic { 1 } else { 0 },
        ignore_view_model: 0,
    };

    create_light(&info)
}

/// Synchronizes engine lights into Remix API 1.0.0 once per frame.
/// Cleanly destroys all API handles when disabled via INI/F9, in menus, or disconnected.
pub fn update_api_lights(in_world: bool) {
    let cfg = remix_api_config();
    let smart360 = is_smart360_active();
    let preserve_rear = smart360_config_snapshot().preserve_lights;

    // Even if ApiLightsEnabled=0, keep Smart 360° `PreservedLights` telemetry accurate in mode=4
    // when deferred LightingMode==3 bypasses V39-LIGHT-PREP.
    let snap_opt = if in_world && (cfg.api_lights_enabled || smart360) {
        snapshot_engine_lights(500)
    } else {
        None
    };

    if !cfg.api_lights_enabled || !in_world {
        SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
        let destroyed = with_lights_state(|st| {
            if st.cache.is_empty() {
                0
            } else {
                st.cache.clear_all(|h| {
                    let _ = destroy_light(h);
                })
            }
        });
        let raw_count = snap_opt.as_ref().map_or(0, |s| s.lights.len() as u32);
        if smart360 && preserve_rear {
            if let (Some(snap), Some((eye, fwd))) = (&snap_opt, current_main_camera_eye_forward()) {
                let budget = convert_and_budget_lights(
                    &snap.lights,
                    &eye,
                    &fwd,
                    true,
                    true,
                    &cfg,
                );
                add_preserved_lights(budget.rear_kept);
            }
        }
        record_lights_frame_snapshot(raw_count, 0, 0, 0, 0, destroyed, 0);
        return;
    }

    if !ensure_connected() {
        SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
        retire_failed_lights();
        return;
    }
    let caps = capabilities();
    if !(caps.create_light && caps.destroy_light && caps.draw_light_instance) {
        SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
        retire_failed_lights();
        return;
    }

    let Some((eye, fwd)) = current_main_camera_eye_forward() else {
        SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
        retire_failed_lights();
        return;
    };
    let Some(snap) = snap_opt else {
        SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
        retire_failed_lights();
        return;
    };

    let raw_count = snap.lights.len() as u32;
    let budget = convert_and_budget_lights(
        &snap.lights,
        &eye,
        &fwd,
        smart360,
        preserve_rear,
        &cfg,
    );
    if smart360 && preserve_rear {
        add_preserved_lights(budget.rear_kept);
    }

    let step = with_lights_state(|st| {
        st.cache.sync(
            &budget.lights,
            |api_hash, l| create_remix_sphere_light(api_hash, l),
            |h| {
                let _ = destroy_light(h);
            },
            draw_light_instance,
        )
    });

    SUPPRESS_NATIVE_ADDITIVE.store(
        cfg.lights_suppress_native_point_pass && step.can_suppress_native_pass(),
        Ordering::Relaxed,
    );

    record_lights_frame_snapshot(
        raw_count,
        budget.point_count,
        budget.spot_count,
        step.total_cached,
        step.created,
        step.destroyed,
        budget.rear_kept,
    );
}

fn retire_failed_lights() {
    with_lights_state(|st| {
        st.cache.retire_failed(|h| {
            let _ = destroy_light(h);
        });
    });
}

pub fn reset_api_lights() {
    SUPPRESS_NATIVE_ADDITIVE.store(false, Ordering::Relaxed);
    clear_engine_lights_snapshot();
    with_lights_state(|st| {
        let destroyed = st.cache.clear_all(|h| {
            let _ = destroy_light(h);
        });
        if destroyed > 0 {
            record_lights_frame_snapshot(0, 0, 0, 0, 0, destroyed, 0);
        }
    });
}
