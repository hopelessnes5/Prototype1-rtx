// Pure policy for translating `prototypeenginef.dll` `pure3d::Light` entries into
// Remix Plus v2.0.0 (`Remix API 1.0.0`) sphere/spot lights:
// - NaN/Inf/degenerate rejection
// - Paired vehicle headlight/taillight splitting along `±right`
// - Smart 360° front/rear distance budgeting & `intensity / dist²` prioritization
// - Handle lifecycle cache (`LightHandleCache`) honoring the 32-bit bridge lifetime rule
//   (`Present` drops same-frame `CreateLight` matching a destroyed `hash`, so updated lights
//   always bump their generation into `api_hash`).

use crate::policy::remix_api_policy::RemixApiConfig;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineLightType {
    Point = 3,
    Spot = 4,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawEngineLight {
    pub source_id: u64,
    pub name_hash: u32,
    pub light_type: EngineLightType,
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub right: [f32; 3],
    pub color_rgb: [f32; 3],
    pub intensity: f32,
    pub diffuse_mult: f32,
    pub atten_type: u32,
    pub range_start: f32,
    pub range_end: f32,
    pub inner_cone_full_rad: f32,
    pub outer_cone_delta_rad: f32,
    pub softness: f32,
    pub is_dynamic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvertedApiLight {
    pub stable_id: u64,
    pub is_spot: bool,
    pub is_dynamic: bool,
    pub is_rear: bool,
    pub position: [f32; 3],
    pub radius: f32,
    pub radiance: [f32; 3],
    pub direction: [f32; 3],
    pub cone_angle_deg: f32,
    pub cone_softness: f32,
    pub focus_exponent: f32,
    pub volumetric_scale: f32,
    pub priority_score: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LightBudgetResult {
    pub lights: Vec<ConvertedApiLight>,
    pub point_count: u32,
    pub spot_count: u32,
    pub rear_kept: u32,
    pub rejected_invalid: u32,
    pub rejected_distance: u32,
    pub split_pairs: u32,
}

#[inline]
fn vec3_finite(v: &[f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn vec3_normalize(v: &[f32; 3]) -> Option<[f32; 3]> {
    if !vec3_finite(v) {
        return None;
    }
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() || len_sq < 1e-8 {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

#[inline]
fn dot3(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn mix_split_id(base: u64, lane: u64) -> u64 {
    base ^ lane.wrapping_mul(0x517C_C1B7_2722_0A95)
}

/// Heuristic detecting a single centered vehicle headlight/taillight spot beam that should be
/// split into left/right emitters along `±right * half_spacing`.
/// Rejects vertical streetlamps (`|dir.y| >= 0.45`) and steep searchlights.
pub fn is_splittable_vehicle_beam(
    light: &RawEngineLight,
    dir_unit: &[f32; 3],
    right_unit: Option<[f32; 3]>,
    effective_range: f32,
) -> Option<[f32; 3]> {
    if light.light_type != EngineLightType::Spot {
        return None;
    }
    let right = right_unit?;
    // Vehicle headlights/taillights point predominantly horizontally along the road
    // and have a near-horizontal lateral `right` axis and moderate beam range (6..85 m).
    if dir_unit[1].abs() >= 0.45 || right[1].abs() >= 0.45 {
        return None;
    }
    if !(6.0..=85.0).contains(&effective_range) {
        return None;
    }
    Some(right)
}

/// Converts raw `pure3d::Light` entries from `prototypeenginef.dll` into prioritized, budgeted
/// Remix API sphere/spot light definitions with Smart 360° behind-camera retention and NaN safety.
pub fn convert_and_budget_lights(
    raw_lights: &[RawEngineLight],
    camera_eye: &[f32; 3],
    camera_forward: &[f32; 3],
    smart360_active: bool,
    preserve_rear_lights: bool,
    cfg: &RemixApiConfig,
) -> LightBudgetResult {
    let mut out = LightBudgetResult::default();
    if cfg.lights_max_count == 0 || !vec3_finite(camera_eye) {
        return out;
    }
    let cam_fwd = vec3_normalize(camera_forward).unwrap_or([0.0, 0.0, 1.0]);
    let front_max_dist = cfg.lights_radius;
    let rear_max_dist = if smart360_active {
        if preserve_rear_lights {
            cfg.rear_lights_radius
        } else {
            0.0
        }
    } else {
        // In native mode still keep nearby lights immediately behind the player so they cast
        // truthful reflections and spill onto walls visible in front of the camera.
        cfg.rear_lights_radius.min(45.0)
    };

    let mut candidates = Vec::<ConvertedApiLight>::with_capacity(raw_lights.len().min(256));

    for raw in raw_lights {
        if !vec3_finite(&raw.position)
            || !vec3_finite(&raw.color_rgb)
            || !raw.intensity.is_finite()
            || !raw.diffuse_mult.is_finite()
            || !raw.range_end.is_finite()
        {
            out.rejected_invalid += 1;
            continue;
        }
        if raw.position[0].abs() > 1e6
            || raw.position[1].abs() > 1e6
            || raw.position[2].abs() > 1e6
        {
            out.rejected_invalid += 1;
            continue;
        }
        if raw.intensity <= 1e-4 || raw.diffuse_mult <= 1e-4 {
            out.rejected_invalid += 1;
            continue;
        }
        let r = raw.color_rgb[0].max(0.0);
        let g = raw.color_rgb[1].max(0.0);
        let b = raw.color_rgb[2].max(0.0);
        if r + g + b <= 1e-4 {
            out.rejected_invalid += 1;
            continue;
        }

        let effective_range = if raw.atten_type != 0 {
            if raw.range_end <= 0.15 {
                out.rejected_invalid += 1;
                continue;
            }
            raw.range_end.clamp(0.5, 250.0)
        } else {
            // Unattenuated fallback range if a local light doesn't set atten_type.
            if raw.range_end > 0.5 && raw.range_end <= 250.0 {
                raw.range_end
            } else {
                20.0
            }
        };

        let to_light = [
            raw.position[0] - camera_eye[0],
            raw.position[1] - camera_eye[1],
            raw.position[2] - camera_eye[2],
        ];
        let dist_sq = dot3(&to_light, &to_light);
        if !dist_sq.is_finite() {
            out.rejected_invalid += 1;
            continue;
        }
        let dist = dist_sq.sqrt();
        let dir_to_light = if dist > 1e-3 {
            [to_light[0] / dist, to_light[1] / dist, to_light[2] / dist]
        } else {
            cam_fwd
        };
        let is_rear = dist > 2.5 && dot3(&dir_to_light, &cam_fwd) < -0.15;

        // Effective cutoff includes a capped portion of the light's own illumination radius
        // so bright lamps just outside the sphere still contribute onto nearby walls.
        let radius_bonus = (effective_range * 0.35).min(25.0);
        let max_dist = if is_rear {
            if rear_max_dist <= 0.0 {
                out.rejected_distance += 1;
                continue;
            }
            rear_max_dist + radius_bonus
        } else {
            front_max_dist + radius_bonus
        };
        if dist > max_dist {
            out.rejected_distance += 1;
            continue;
        }

        let is_spot = raw.light_type == EngineLightType::Spot;
        let spot_dir = if is_spot {
            match vec3_normalize(&raw.direction) {
                Some(d) => d,
                None => {
                    out.rejected_invalid += 1;
                    continue;
                }
            }
        } else {
            [0.0, -1.0, 0.0]
        };

        let (cone_angle_deg, cone_softness, focus_exponent) = if is_spot {
            // Binary-verified `pure3d::Light::GetSpotParams` (`10758D10`):
            // half_inner = [0x120] * 0.5, half_outer = half_inner + [0x124].
            let half_inner = if raw.inner_cone_full_rad.is_finite() && raw.inner_cone_full_rad > 0.0
            {
                (raw.inner_cone_full_rad * 0.5).clamp(0.03, 1.45)
            } else {
                0.35
            };
            let delta = if raw.outer_cone_delta_rad.is_finite() && raw.outer_cone_delta_rad > 0.0 {
                raw.outer_cone_delta_rad
            } else {
                0.15
            };
            let half_outer = (half_inner + delta).clamp(half_inner + 0.02, 1.50);
            let angle_deg = half_outer.to_degrees().clamp(3.0, 88.0);
            let geom_soft = ((half_outer - half_inner) / half_outer.max(1e-3)).clamp(0.05, 1.0);
            let extra_soft = if raw.softness.is_finite() && raw.softness > 0.0 {
                raw.softness.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let softness = geom_soft.max(extra_soft * 0.5).clamp(0.05, 1.0);
            (angle_deg, softness, 1.0)
        } else {
            (180.0, 0.0, 1.0)
        };

        let dyn_int = if raw.is_dynamic {
            cfg.dynamic_light_intensity_scale
        } else {
            1.0
        };
        let dyn_rad = if raw.is_dynamic {
            cfg.dynamic_light_radius_scale
        } else {
            1.0
        };
        let (type_int, type_rad, type_col, base_frac, max_bulb) = if is_spot {
            (
                cfg.spot_light_intensity_scale,
                cfg.spot_light_radius_scale,
                cfg.spot_light_color_scale,
                0.015f32,
                0.35f32,
            )
        } else {
            (
                cfg.point_light_intensity_scale,
                cfg.point_light_radius_scale,
                cfg.point_light_color_scale,
                0.028f32,
                0.65f32,
            )
        };

        let radius = (effective_range * base_frac * type_rad * dyn_rad)
            .clamp(cfg.lights_min_radius, max_bulb.max(cfg.lights_min_radius));

        // Calibrate physical Remix radiance from Prototype's non-physical intensity + range.
        let range_power = (effective_range / 8.0).clamp(0.4, 4.0);
        let power = raw.intensity * raw.diffuse_mult.clamp(0.1, 4.0) * range_power * type_int * dyn_int * 18.0;
        if !power.is_finite() || power <= 1e-4 {
            out.rejected_invalid += 1;
            continue;
        }
        let radiance = [
            (r * type_col[0] * power).clamp(0.0, 4000.0),
            (g * type_col[1] * power).clamp(0.0, 4000.0),
            (b * type_col[2] * power).clamp(0.0, 4000.0),
        ];
        let lum = 0.2126 * radiance[0] + 0.7152 * radiance[1] + 0.0722 * radiance[2];
        if lum <= 1e-3 {
            out.rejected_invalid += 1;
            continue;
        }

        // Contribution priority: `intensity / dist²` (with slight front preference on ties).
        let rear_weight = if is_rear { 0.75 } else { 1.0 };
        let priority_score =
            (lum * (effective_range * 0.25 + 1.0) * rear_weight) / (dist_sq + 4.0);

        let split_right = if cfg.lights_split_vehicle_headlights {
            is_splittable_vehicle_beam(raw, &spot_dir, vec3_normalize(&raw.right), effective_range)
        } else {
            None
        };

        if let Some(right_u) = split_right {
            let offset = cfg.lights_vehicle_headlight_half_spacing;
            let split_rad = [
                radiance[0] * 0.55,
                radiance[1] * 0.55,
                radiance[2] * 0.55,
            ];
            let left_pos = [
                raw.position[0] - right_u[0] * offset,
                raw.position[1] - right_u[1] * offset,
                raw.position[2] - right_u[2] * offset,
            ];
            let right_pos = [
                raw.position[0] + right_u[0] * offset,
                raw.position[1] + right_u[1] * offset,
                raw.position[2] + right_u[2] * offset,
            ];
            out.split_pairs += 1;
            for (lane, pos) in [(1u64, left_pos), (2u64, right_pos)] {
                candidates.push(ConvertedApiLight {
                    stable_id: mix_split_id(raw.source_id, lane),
                    is_spot: true,
                    is_dynamic: raw.is_dynamic,
                    is_rear,
                    position: pos,
                    radius,
                    radiance: split_rad,
                    direction: spot_dir,
                    cone_angle_deg,
                    cone_softness,
                    focus_exponent,
                    volumetric_scale: cfg.light_volumetric_scale,
                    priority_score,
                });
            }
        } else {
            candidates.push(ConvertedApiLight {
                stable_id: raw.source_id,
                is_spot,
                is_dynamic: raw.is_dynamic,
                is_rear,
                position: raw.position,
                radius,
                radiance,
                direction: spot_dir,
                cone_angle_deg,
                cone_softness,
                focus_exponent,
                volumetric_scale: cfg.light_volumetric_scale,
                priority_score,
            });
        }
    }

    candidates.sort_by(|a, b| {
        b.priority_score
            .total_cmp(&a.priority_score)
            .then_with(|| a.stable_id.cmp(&b.stable_id))
    });
    candidates.truncate(cfg.lights_max_count as usize);

    for l in &candidates {
        if l.is_spot {
            out.spot_count += 1;
        } else {
            out.point_count += 1;
        }
        if l.is_rear {
            out.rear_kept += 1;
        }
    }
    out.lights = candidates;
    out
}

// ============================================================================
// Persistent Light Handle Cache (generation-bumped hash for safe 32-bit bridge updates)
// ============================================================================

#[inline]
pub fn make_api_light_hash(stable_id: u64, generation: u16) -> u64 {
    // Prefix tag `0x5052_0000_0000_0000` ("PR") mixed with generation in bits 48..63 so
    // recreated lights NEVER collide with a hash destroyed in the same frame!
    let base = (stable_id & 0x0000_FFFF_FFFF_FFFF) ^ 0x0000_A5A5_5A5A_1337;
    let gen_bits = ((generation as u64).wrapping_add(0x5052)) << 48;
    (gen_bits ^ base).max(1)
}

fn light_params_dirty(a: &ConvertedApiLight, b: &ConvertedApiLight) -> bool {
    if a.is_spot != b.is_spot {
        return true;
    }
    let dx = a.position[0] - b.position[0];
    let dy = a.position[1] - b.position[1];
    let dz = a.position[2] - b.position[2];
    if dx * dx + dy * dy + dz * dz > 0.05 * 0.05 {
        return true;
    }
    if (a.radius - b.radius).abs() > 0.02 {
        return true;
    }
    if (a.volumetric_scale - b.volumetric_scale).abs() > 0.05 {
        return true;
    }
    for i in 0..3 {
        let base = a.radiance[i].max(b.radiance[i]).max(1.0);
        if (a.radiance[i] - b.radiance[i]).abs() > base * 0.04 {
            return true;
        }
    }
    if a.is_spot {
        let d = dot3(&a.direction, &b.direction);
        if d < 0.9985 {
            return true;
        }
        if (a.cone_angle_deg - b.cone_angle_deg).abs() > 1.0
            || (a.cone_softness - b.cone_softness).abs() > 0.05
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug)]
struct CachedLightEntry<H: Copy> {
    handle: H,
    generation: u16,
    api_hash: u64,
    params: ConvertedApiLight,
    last_seen_frame: u32,
    draw_failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightCacheStepStats {
    pub active_drawn: u32,
    pub submit_failures: u32,
    pub cache_hits: u32,
    pub created: u32,
    pub recreated: u32,
    pub destroyed: u32,
    pub total_cached: u32,
}

impl LightCacheStepStats {
    pub fn can_suppress_native_pass(self) -> bool {
        self.active_drawn != 0 && self.submit_failures == 0
    }
}

/// Manages persistent `remixapi_LightHandle` lifecycle across frames.
/// - Reuses handles with zero `CreateLight`/`DestroyLight` calls while unchanged.
/// - Recreates dirty/moving lights with a bumped generation hash so Remix Plus v2.0.0's
///   `Present` (which processes `DestroyLight` before `CreateLight` and drops matching hashes)
///   never drops an updated light.
/// - Grace-expires lights missing for `> expire_grace_frames` to avoid flicker on transient drops.
pub struct LightHandleCache<H: Copy> {
    entries: HashMap<u64, CachedLightEntry<H>>,
    frame: u32,
    expire_grace_frames: u32,
}

impl<H: Copy> Default for LightHandleCache<H> {
    fn default() -> Self {
        Self::new(2)
    }
}

impl<H: Copy> LightHandleCache<H> {
    pub fn new(expire_grace_frames: u32) -> Self {
        Self {
            entries: HashMap::with_capacity(128),
            frame: 0,
            expire_grace_frames,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn sync<FC, FD, FI>(
        &mut self,
        desired: &[ConvertedApiLight],
        mut create_fn: FC,
        mut destroy_fn: FD,
        mut draw_fn: FI,
    ) -> LightCacheStepStats
    where
        FC: FnMut(u64, &ConvertedApiLight) -> Option<H>,
        FD: FnMut(H),
        FI: FnMut(H) -> bool,
    {
        self.frame = self.frame.wrapping_add(1);
        let cur_frame = self.frame;
        let mut stats = LightCacheStepStats::default();

        for light in desired {
            if let Some(entry) = self.entries.get_mut(&light.stable_id) {
                if entry.last_seen_frame == cur_frame {
                    continue;
                }
                if !entry.draw_failed && !light_params_dirty(&entry.params, light) {
                    entry.last_seen_frame = cur_frame;
                    entry.draw_failed = !draw_fn(entry.handle);
                    stats.cache_hits += 1;
                    stats.active_drawn += u32::from(!entry.draw_failed);
                    stats.submit_failures += u32::from(entry.draw_failed);
                    continue;
                }
            }

            let mut params = *light;
            let replaced = self.entries.remove(&light.stable_id);
            let generation = match replaced {
                Some(old) => {
                    destroy_fn(old.handle);
                    stats.destroyed += 1;
                    params.is_dynamic |= old.params.is_dynamic || light_params_dirty(&old.params, light);
                    old.generation.wrapping_add(1)
                }
                None => cur_frame as u16,
            };
            let api_hash = make_api_light_hash(light.stable_id, generation);
            let Some(handle) = create_fn(api_hash, &params) else {
                stats.submit_failures += 1;
                continue;
            };
            let draw_failed = !draw_fn(handle);
            // Keep a failed handle only until the next frame. Destroying a just-created
            // handle here would queue both operations for the same hash in this Present.
            self.entries.insert(
                light.stable_id,
                CachedLightEntry {
                    handle,
                    generation,
                    api_hash,
                    params,
                    last_seen_frame: cur_frame,
                    draw_failed,
                },
            );
            stats.created += 1;
            stats.recreated += u32::from(replaced.is_some());
            stats.active_drawn += u32::from(!draw_failed);
            stats.submit_failures += u32::from(draw_failed);
        }

        let grace = self.expire_grace_frames;
        self.entries.retain(|_, entry| {
            let age = cur_frame.wrapping_sub(entry.last_seen_frame);
            let retire = age > grace || (age != 0 && entry.draw_failed);
            if retire {
                destroy_fn(entry.handle);
                stats.destroyed += 1;
            }
            !retire
        });

        stats.total_cached = self.entries.len() as u32;
        stats
    }

    pub fn retire_failed<FD: FnMut(H)>(&mut self, mut destroy_fn: FD) {
        self.entries.retain(|_, entry| {
            if entry.draw_failed {
                destroy_fn(entry.handle);
            }
            !entry.draw_failed
        });
    }

    pub fn clear_all<FD: FnMut(H)>(&mut self, mut destroy_fn: FD) -> u32 {
        let mut destroyed = 0u32;
        for (_, entry) in self.entries.drain() {
            destroy_fn(entry.handle);
            destroyed += 1;
        }
        destroyed
    }

    pub fn entry_api_hash(&self, stable_id: u64) -> Option<u64> {
        self.entries.get(&stable_id).map(|e| e.api_hash)
    }
}
