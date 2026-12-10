// V59 Unified Deferred COM Retirement Queue & Plugin D3D9 VRAM Telemetry.
//
// Why deferred retirement is mandatory under Remix Plus v2 (32-bit -> 64-bit async bridge):
// Releasing a D3D9 texture / IB / VB on the exact same frame it was submitted causes flickering
// geometry (roads, vehicle bodies, facades) because the bridge drains command buffers
// asynchronously. Holding evicted handles for `DEFAULT_RETIRE_DELAY_FRAMES` (5 frames) before
// calling `IUnknown::Release()` reduces the chance of releasing resources too early. A frame
// delay alone does not prove that the GPU or bridge has finished using them.

use crate::bridge::facade_glow::{facade_glow_vram_stats, trim_stale_facade_glow};
use crate::bridge::particle_atlas::{particle_atlas_vram_stats, trim_stale_particle_atlases};
use crate::bridge::texture_bridge::solid_paint_texture_count;
use crate::bridge::vehicle_paint::{trim_stale_vehicle_paint, vehicle_paint_vram_stats};
use crate::bridge::vertex_range_guard::{trim_stale_vertex_range_buffers, vertex_range_vram_stats};
use crate::ffi::d3d9::{com_release, IUnknown};
use crate::log_msg;
use crate::sync::SrwLock;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

pub const DEFAULT_RETIRE_DELAY_FRAMES: u32 = 5;
const MAX_RELEASES_PER_PUMP: usize = 64;

#[derive(Clone, Copy, Debug)]
struct RetiredEntry {
    retire_after_frame: u32,
    ptr: usize,
}

static RETIRE_QUEUE: SrwLock<VecDeque<RetiredEntry>> = SrwLock::new(VecDeque::new());
static CURRENT_FRAME: AtomicU32 = AtomicU32::new(0);
static TOTAL_RETIRED: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub struct PluginVramSnapshot {
    pub facade_count: u32,
    pub facade_bytes: u64,
    pub facade_builds_total: u64,
    pub facade_reused_total: u64,
    pub paint_count: u32,
    pub paint_bytes: u64,
    pub atlas_count: u32,
    pub atlas_bytes: u64,
    pub ib_count: u32,
    pub ib_bytes: u64,
    pub vb_count: u32,
    pub vb_bytes: u64,
    pub solid_1x1_count: u32,
    pub deferred_pending: u32,
    pub deferred_released_total: u32,
}

impl PluginVramSnapshot {
    #[inline]
    pub fn total_bytes(&self) -> u64 {
        self.facade_bytes
            .saturating_add(self.paint_bytes)
            .saturating_add(self.atlas_bytes)
            .saturating_add(self.ib_bytes)
            .saturating_add(self.vb_bytes)
            .saturating_add((self.solid_1x1_count as u64) * 64)
    }

    #[inline]
    pub fn total_mib(&self) -> f64 {
        self.total_bytes() as f64 / (1024.0 * 1024.0)
    }
}

/// Treat frame counters up to half the u32 range ahead as future timestamps, including wraparound.
#[inline]
pub const fn is_frame_age_stale(
    current_frame: u32,
    last_used_frame: u32,
    max_idle_frames: u32,
) -> bool {
    let age = current_frame.wrapping_sub(last_used_frame);
    (age as i32) > 0 && age >= max_idle_frames
}

#[inline]
pub const fn effective_retire_base_frame(caller_frame: u32, global_frame: u32) -> u32 {
    if (global_frame.wrapping_sub(caller_frame) as i32) > 0 {
        global_frame
    } else {
        caller_frame
    }
}

#[cfg(test)]
mod frame_age_tests {
    use super::{effective_retire_base_frame, is_frame_age_stale};

    #[test]
    fn frame_age_handles_future_timestamps_and_counter_wrap() {
        assert!(!is_frame_age_stale(100, 101, 5));
        assert!(!is_frame_age_stale(104, 100, 5));
        assert!(is_frame_age_stale(105, 100, 5));
        assert!(is_frame_age_stale(3, u32::MAX - 2, 5));
        assert!(!is_frame_age_stale(u32::MAX - 2, 3, 5));
        assert_eq!(effective_retire_base_frame(100, 105), 105);
        assert_eq!(effective_retire_base_frame(105, 100), 105);
        assert_eq!(effective_retire_base_frame(u32::MAX - 2, 3), 3);
    }
}

/// Schedules a COM pointer for release once `current_frame` advances by `delay_frames`.
/// Ownership of one COM reference transfers into this queue.
pub unsafe fn defer_com_release<T>(ptr: *mut T, current_frame: u32, delay_frames: u32) {
    if ptr.is_null() {
        return;
    }
    let base = effective_retire_base_frame(current_frame, CURRENT_FRAME.load(Ordering::Relaxed));
    let retire_after = base.wrapping_add(delay_frames.max(1));
    RETIRE_QUEUE.write().push_back(RetiredEntry {
        retire_after_frame: retire_after,
        ptr: ptr as usize,
    });
}

/// Releases retired COM handles whose frame delay has elapsed (bounded per frame to avoid spikes).
pub unsafe fn pump_deferred_releases(current_frame: u32) -> u32 {
    CURRENT_FRAME.store(current_frame, Ordering::Relaxed);
    let mut ready = [0usize; MAX_RELEASES_PER_PUMP];
    let mut ready_len = 0usize;
    {
        let mut q = RETIRE_QUEUE.write();
        while ready_len < MAX_RELEASES_PER_PUMP {
            let Some(&front) = q.front() else {
                break;
            };
            // Wrapping signed delta >= 0 means `current_frame >= front.retire_after_frame`.
            if (current_frame.wrapping_sub(front.retire_after_frame) as i32) < 0 {
                break;
            }
            if let Some(item) = q.pop_front() {
                ready[ready_len] = item.ptr;
                ready_len += 1;
            }
        }
    }
    for &addr in &ready[..ready_len] {
        com_release(addr as *mut IUnknown);
    }
    if ready_len > 0 {
        TOTAL_RETIRED.fetch_add(ready_len as u32, Ordering::Relaxed);
    }
    ready_len as u32
}

/// Immediately releases ALL pending deferred COM handles (must be called before `IDirect3DDevice9::Reset`
/// and on plugin shutdown so zero D3D9 objects remain alive across device reset).
pub unsafe fn flush_all_deferred_releases() -> u32 {
    let drained: Vec<usize> = {
        let mut q = RETIRE_QUEUE.write();
        q.drain(..).map(|e| e.ptr).collect()
    };
    let n = drained.len() as u32;
    for addr in drained {
        com_release(addr as *mut IUnknown);
    }
    if n > 0 {
        TOTAL_RETIRED.fetch_add(n, Ordering::Relaxed);
    }
    n
}

pub fn pending_deferred_releases() -> u32 {
    RETIRE_QUEUE.read().len() as u32
}

pub fn current_vram_frame() -> u32 {
    CURRENT_FRAME.load(Ordering::Relaxed)
}

/// Evicts stale LRU entries across all plugin D3D9 resource caches (e.g., on teleport/camera cut
/// or periodically every 300 frames) via deferred retirement so game textures can be freed.
pub unsafe fn trim_stale_plugin_caches(current_frame: u32, max_idle_frames: u32) {
    trim_stale_facade_glow(current_frame, max_idle_frames);
    trim_stale_vehicle_paint(current_frame, max_idle_frames);
    trim_stale_particle_atlases(current_frame, max_idle_frames);
    trim_stale_vertex_range_buffers(current_frame, max_idle_frames);
}

pub fn plugin_vram_snapshot() -> PluginVramSnapshot {
    let (facade_count, facade_bytes, facade_builds_total, facade_reused_total) =
        facade_glow_vram_stats();
    let (paint_count, paint_bytes) = vehicle_paint_vram_stats();
    let (atlas_count, atlas_bytes) = particle_atlas_vram_stats();
    let (ib_count, ib_bytes, vb_count, vb_bytes) = vertex_range_vram_stats();
    PluginVramSnapshot {
        facade_count,
        facade_bytes,
        facade_builds_total,
        facade_reused_total,
        paint_count,
        paint_bytes,
        atlas_count,
        atlas_bytes,
        ib_count,
        ib_bytes,
        vb_count,
        vb_bytes,
        solid_1x1_count: solid_paint_texture_count(),
        deferred_pending: pending_deferred_releases(),
        deferred_released_total: TOTAL_RETIRED.load(Ordering::Relaxed),
    }
}

pub unsafe fn vram_guard_frame(current_frame: u32) {
    pump_deferred_releases(current_frame);
    if current_frame != 0 && current_frame % 300 == 0 {
        // Reclaim textures/buffers untouched for > 1800 frames (~30-60s) so streamed-out
        // city blocks don't stay pinned in VRAM.
        trim_stale_plugin_caches(current_frame, 1800);
        let snap = plugin_vram_snapshot();
        log_msg!(
            "[V59-VRAM] total={:.1}MiB facade=({},{:.1}MiB,builds={},reused={}) paint=({},{:.1}MiB) atlas=({},{:.1}MiB) ib=({},{:.1}MiB) vb=({},{:.1}MiB) solid1x1={} retirePending={}\n",
            snap.total_mib(),
            snap.facade_count,
            snap.facade_bytes as f64 / (1024.0 * 1024.0),
            snap.facade_builds_total,
            snap.facade_reused_total,
            snap.paint_count,
            snap.paint_bytes as f64 / (1024.0 * 1024.0),
            snap.atlas_count,
            snap.atlas_bytes as f64 / (1024.0 * 1024.0),
            snap.ib_count,
            snap.ib_bytes as f64 / (1024.0 * 1024.0),
            snap.vb_count,
            snap.vb_bytes as f64 / (1024.0 * 1024.0),
            snap.solid_1x1_count,
            snap.deferred_pending
        );
    }
}

/// Pure, testable LRU eviction selector for fixed-capacity caches with a minimum in-flight frame age.
/// Returns `Some(slot_index)` for an empty slot first, or the least-recently-used slot whose age
/// `current_frame.wrapping_sub(last_used) >= min_age_frames`. Returns `None` if all slots are active.
pub fn select_lru_evict_slot(
    occupied: &[bool],
    last_used: &[u32],
    current_frame: u32,
    min_age_frames: u32,
) -> Option<usize> {
    debug_assert_eq!(occupied.len(), last_used.len());
    let mut best: Option<(usize, u32)> = None;
    for i in 0..occupied.len() {
        if !occupied[i] {
            return Some(i);
        }
        let age = current_frame.wrapping_sub(last_used[i]);
        if age >= min_age_frames {
            match best {
                None => best = Some((i, age)),
                Some((_, best_age)) if age > best_age => best = Some((i, age)),
                _ => {}
            }
        }
    }
    best.map(|(idx, _)| idx)
}
