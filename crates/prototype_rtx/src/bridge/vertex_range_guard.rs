//! Runtime Remix Plus v2 `vertexRange` sanitizer (`[Compatibility] FixVertexBufferRange=1`).
//!
//! Remix Plus v2.0.0 removed `rtx.validateCPUIndexData` and always validates that every
//! RTX-checked `D3DVERTEXELEMENT9` (including `COLOR0` unconditionally) lies strictly inside
//! its bound vertex buffer for the draw's actual index range `[minIndex, maxIndex]`.
//! Draws that violate this check fall back to plain D3D9 rasterization (`rasterFallback`)
//! and disappear from the ray-traced image (roads, distant city blocks, parked car bodies).
//!
//! This guard mirrors Remix Plus v2's exact check with an O(1) fast path (~30 ns, zero locks
//! on valid draws) and surgically repairs only failing draws using RAII state restoration:
//!   1. `COLOR0`-only failures -> swap cached stripped `VertexDeclaration` (no geometry loss).
//!   2. Short secondary streams (`stream > 0`) -> swap cached zero-padded `MANAGED` shadow VB.
//!   3. Out-of-range IB indices / short Stream 0 -> swap cached sanitized `MANAGED` IB keeping
//!      100% of in-range triangles with preserved winding order.
//!   4. Non-indexed `DrawPrimitive` overflow -> clamp `prim_count` to fit Stream 0.

use crate::bridge::particle_probe::{
    particle_probe_lock_address, particle_probe_unlock_address, set_raw_buffer_lock_observers,
};
use crate::bridge::particle_query_replay::{
    index_lock_hook_address, set_index_buffer_lock_observer,
};
use crate::bridge::vram_guard::{defer_com_release, DEFAULT_RETIRE_DELAY_FRAMES};
use crate::ffi::d3d9::{
    com_add_ref, com_release, com_vtable, dev_create_index_buffer, dev_create_vertex_buffer,
    dev_create_vertex_declaration, dev_get_indices, dev_get_stream_source,
    dev_get_texture_stage_state, dev_get_vertex_declaration, dev_set_indices,
    dev_set_stream_source, dev_set_vertex_declaration, failed, ib_get_desc, ib_lock, ib_unlock,
    res_get_type, succeeded, vb_get_desc, vb_lock, vb_unlock, vdecl_get_declaration, ComRef,
    D3DFMT_INDEX16, D3DFMT_INDEX32, D3DFORMAT, D3DINDEXBUFFER_DESC, D3DLOCK_DISCARD,
    D3DLOCK_READONLY, D3DPOOL, D3DPOOL_DEFAULT, D3DPOOL_MANAGED, D3DPRIMITIVETYPE,
    D3DRTYPE_INDEXBUFFER, D3DTSS_TEXCOORDINDEX, D3DUSAGE_DYNAMIC, D3DUSAGE_WRITEONLY,
    D3DVERTEXBUFFER_DESC, D3DVERTEXELEMENT9, DWORD, HRESULT, IDirect3DBaseTexture9,
    IDirect3DDevice9, IDirect3DIndexBuffer9, IDirect3DVertexBuffer9, IDirect3DVertexDeclaration9,
    INT, MAXD3DDECLLENGTH, UINT,
};
use crate::ffi::minhook::{MH_CreateHook, MH_DisableHook, MH_EnableHook, MH_RemoveHook, MH_OK};
use crate::log_msg;
use crate::policy::buffer_mirror::BufferMirror;
use crate::policy::static_ffp_policy::{
    classify_decl_for_static_ffp, is_buffer_dynamic, StaticFfpDeclInfo,
};
use crate::policy::vertex_range_policy::{
    active_checked_stream_mask, check_remix_v2_vertex_range, clamp_indexed_primitives_to_ib,
    extract_decl_elements, max_valid_non_indexed_primitives, max_valid_vertex_index,
    primitive_index_count, required_stream_bytes_for_range, sanitize_declared_vertex_range,
    sanitize_indices_u16, sanitize_indices_u32, scan_indices_u16, scan_indices_u32,
    strip_color0_from_declaration, BoundStreamInfo, CheckedDeclElement, FastPassCache, FastPassKey,
    VertexRangeCheck,
};
use crate::sync::SrwLock;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::HANDLE;

const MAX_DECL_CACHE: usize = 128;
const MAX_VB_META: usize = 32_768;
const MAX_IB_META: usize = 16_384;
const MAX_SLICE_CACHE: usize = 4_096;
const MAX_DYNAMIC_IB_SINGLE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DYNAMIC_IB_TOTAL_BYTES: usize = 4 * 1024 * 1024;
const MAX_PADDED_VB_ENTRIES: usize = 64;
const MAX_PADDED_VB_TOTAL_BYTES: usize = 12 * 1024 * 1024;
const MAX_SANITIZED_IB_ENTRIES: usize = 256;
const MAX_SANITIZED_IB_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOGGED_SAMPLES: usize = 24;

type CreateVbFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    UINT,
    DWORD,
    DWORD,
    D3DPOOL,
    *mut *mut IDirect3DVertexBuffer9,
    *mut HANDLE,
) -> HRESULT;

type CreateIbFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    UINT,
    DWORD,
    D3DFORMAT,
    D3DPOOL,
    *mut *mut IDirect3DIndexBuffer9,
    *mut HANDLE,
) -> HRESULT;

type IbLockFn = unsafe extern "system" fn(
    *mut IDirect3DIndexBuffer9,
    UINT,
    UINT,
    *mut *mut c_void,
    DWORD,
) -> HRESULT;

type IbUnlockFn = unsafe extern "system" fn(*mut IDirect3DIndexBuffer9) -> HRESULT;
type SetDeclFn =
    unsafe extern "system" fn(*mut IDirect3DDevice9, *mut IDirect3DVertexDeclaration9) -> HRESULT;
type SetIndicesFn =
    unsafe extern "system" fn(*mut IDirect3DDevice9, *mut IDirect3DIndexBuffer9) -> HRESULT;
type SetStreamSourceFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    UINT,
    *mut IDirect3DVertexBuffer9,
    UINT,
    UINT,
) -> HRESULT;
type SetTssFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    DWORD,
    crate::ffi::d3d9::D3DTEXTURESTAGESTATETYPE,
    DWORD,
) -> HRESULT;

static ENABLED: AtomicBool = AtomicBool::new(true);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static WATCHED_DEVICE: AtomicPtr<IDirect3DDevice9> = AtomicPtr::new(std::ptr::null_mut());

static ORIG_CREATE_VB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_IB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CREATE_VB_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CREATE_IB_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static ORIG_SET_DECL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_INDICES: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_STREAM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_TSS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_DECL_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_INDICES_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_STREAM_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_TSS_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

// V59 Option A: Lock-free shadow tracking for decl, IB, streams 0..16, and TCI0.
static SHADOW_HOOKS_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHADOW_DECL_KNOWN: AtomicBool = AtomicBool::new(false);
static SHADOW_DECL_PTR: AtomicUsize = AtomicUsize::new(0);
static SHADOW_IB_KNOWN: AtomicBool = AtomicBool::new(false);
static SHADOW_IB_PTR: AtomicUsize = AtomicUsize::new(0);
static SHADOW_TCI0_KNOWN: AtomicBool = AtomicBool::new(false);
static SHADOW_TCI0_VAL: AtomicU32 = AtomicU32::new(0);
static SHADOW_STREAM_KNOWN: [AtomicBool; 16] = [const { AtomicBool::new(false) }; 16];
static SHADOW_STREAM_VB: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];
static SHADOW_STREAM_OFF: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
static SHADOW_STREAM_STRIDE: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
static FAST_PASS_GEN: AtomicU32 = AtomicU32::new(1);

pub fn invalidate_vertex_range_shadow_state() {
    SHADOW_DECL_KNOWN.store(false, Ordering::Release);
    SHADOW_IB_KNOWN.store(false, Ordering::Release);
    SHADOW_TCI0_KNOWN.store(false, Ordering::Release);
    for s in 0..16 {
        SHADOW_STREAM_KNOWN[s].store(false, Ordering::Release);
    }
}

pub fn bump_fast_pass_generation() {
    let prev = FAST_PASS_GEN.fetch_add(1, Ordering::AcqRel);
    if prev == u32::MAX - 1 {
        FAST_PASS_GEN.store(1, Ordering::Release);
    }
}

static ORIG_IB_LOCK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_IB_UNLOCK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static IB_LOCK_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static IB_UNLOCK_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OWNS_IB_LOCK_HOOK: AtomicBool = AtomicBool::new(false);
static OWNS_IB_UNLOCK_HOOK: AtomicBool = AtomicBool::new(false);

static NEXT_VERSION: AtomicU32 = AtomicU32::new(1);
static FRAMES: AtomicU32 = AtomicU32::new(0);

// Hot-path lock-free counters (reported every 300 frames).
static STAT_CHECKED: AtomicU64 = AtomicU64::new(0);
static STAT_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static STAT_FAST_PASS: AtomicU64 = AtomicU64::new(0);
static STAT_SLICE_PASS: AtomicU64 = AtomicU64::new(0);
static STAT_FIXED_COLOR_DECL: AtomicU64 = AtomicU64::new(0);
static STAT_FIXED_SHORT_STREAM: AtomicU64 = AtomicU64::new(0);
static STAT_FIXED_INDEX_BUF: AtomicU64 = AtomicU64::new(0);
static STAT_FIXED_NON_INDEXED: AtomicU64 = AtomicU64::new(0);
static STAT_SKIPPED_EMPTY: AtomicU64 = AtomicU64::new(0);
static STAT_UNFIXABLE: AtomicU64 = AtomicU64::new(0);

static LAST_REPORTED_STATS: SrwLock<VertexRangeStats> = SrwLock::new(VertexRangeStats {
    checked: 0,
    cache_hits: 0,
    fast_pass: 0,
    slice_pass: 0,
    fixed_color_decl: 0,
    fixed_short_stream: 0,
    fixed_index_buf: 0,
    fixed_non_indexed: 0,
    skipped_empty: 0,
    unfixable: 0,
});

thread_local! {
    static IN_GUARD: Cell<bool> = const { Cell::new(false) };
    static FAST_PASS_CACHE: RefCell<FastPassCache> = RefCell::new(FastPassCache::new());
}

struct InGuardScope;
impl InGuardScope {
    #[inline]
    fn enter() -> Self {
        IN_GUARD.with(|c| c.set(true));
        Self
    }
}
impl Drop for InGuardScope {
    #[inline]
    fn drop(&mut self) {
        IN_GUARD.with(|c| c.set(false));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VertexRangeStats {
    pub checked: u64,
    pub cache_hits: u64,
    pub fast_pass: u64,
    pub slice_pass: u64,
    pub fixed_color_decl: u64,
    pub fixed_short_stream: u64,
    pub fixed_index_buf: u64,
    pub fixed_non_indexed: u64,
    pub skipped_empty: u64,
    pub unfixable: u64,
}

pub fn get_vertex_range_stats() -> VertexRangeStats {
    VertexRangeStats {
        checked: STAT_CHECKED.load(Ordering::Relaxed),
        cache_hits: STAT_CACHE_HITS.load(Ordering::Relaxed),
        fast_pass: STAT_FAST_PASS.load(Ordering::Relaxed),
        slice_pass: STAT_SLICE_PASS.load(Ordering::Relaxed),
        fixed_color_decl: STAT_FIXED_COLOR_DECL.load(Ordering::Relaxed),
        fixed_short_stream: STAT_FIXED_SHORT_STREAM.load(Ordering::Relaxed),
        fixed_index_buf: STAT_FIXED_INDEX_BUF.load(Ordering::Relaxed),
        fixed_non_indexed: STAT_FIXED_NON_INDEXED.load(Ordering::Relaxed),
        skipped_empty: STAT_SKIPPED_EMPTY.load(Ordering::Relaxed),
        unfixable: STAT_UNFIXABLE.load(Ordering::Relaxed),
    }
}

pub fn last_reported_vertex_range_stats() -> VertexRangeStats {
    let last = *LAST_REPORTED_STATS.read();
    if last.checked > 0 {
        last
    } else {
        get_vertex_range_stats()
    }
}

pub fn reset_vertex_range_stats_for_test() {
    STAT_CHECKED.store(0, Ordering::Relaxed);
    STAT_CACHE_HITS.store(0, Ordering::Relaxed);
    STAT_FAST_PASS.store(0, Ordering::Relaxed);
    STAT_SLICE_PASS.store(0, Ordering::Relaxed);
    STAT_FIXED_COLOR_DECL.store(0, Ordering::Relaxed);
    STAT_FIXED_SHORT_STREAM.store(0, Ordering::Relaxed);
    STAT_FIXED_INDEX_BUF.store(0, Ordering::Relaxed);
    STAT_FIXED_NON_INDEXED.store(0, Ordering::Relaxed);
    STAT_SKIPPED_EMPTY.store(0, Ordering::Relaxed);
    STAT_UNFIXABLE.store(0, Ordering::Relaxed);
}

#[inline]
pub fn set_vertex_range_guard_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
}

#[inline]
pub fn vertex_range_guard_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[derive(Clone, Copy)]
struct VbMeta {
    size: u32,
    usage: DWORD,
    pool: D3DPOOL,
    version: u32,
    write_count: u32,
    last_write_frame: u32,
}

struct IbMeta {
    size: u32,
    format: D3DFORMAT,
    usage: DWORD,
    pool: D3DPOOL,
    version: u32,
    write_count: u32,
    last_write_frame: u32,
    global_min: u32,
    global_max: u32,
    has_minmax: bool,
    dynamic_bytes: Option<BufferMirror>,
}

impl IbMeta {
    fn update_global_minmax(&mut self, range: Option<(u32, u32)>, lock: ActiveIbLock) {
        let index_size = match self.format {
            D3DFMT_INDEX16 => 2,
            D3DFMT_INDEX32 => 4,
            _ => { self.has_minmax = false; return; }
        };
        if lock.offset % index_size != 0 || lock.size % index_size != 0 {
            self.has_minmax = false;
            return;
        }
        let Some((min, max)) = range else { self.has_minmax = false; return; };
        if lock.offset == 0 && lock.size == self.size as usize {
            self.global_min = min;
            self.global_max = max;
            self.has_minmax = true;
        } else if lock.flags & D3DLOCK_DISCARD != 0 {
            self.has_minmax = false;
        } else if self.has_minmax {
            self.global_min = self.global_min.min(min);
            self.global_max = self.global_max.max(max);
        }
    }
}

#[derive(Clone, Copy)]
struct ActiveIbLock {
    ib: usize,
    mapped: usize,
    offset: usize,
    size: usize,
    flags: DWORD,
}

impl ActiveIbLock {
    const EMPTY: Self = Self {
        ib: 0,
        mapped: 0,
        offset: 0,
        size: 0,
        flags: 0,
    };
}

struct DeclEntry {
    decl: *mut IDirect3DVertexDeclaration9,
    elements: Vec<CheckedDeclElement>,
    raw: Vec<D3DVERTEXELEMENT9>,
    static_ffp: StaticFfpDeclInfo,
    stripped_no_color0: Option<*mut IDirect3DVertexDeclaration9>,
    strip_attempted: bool,
}

unsafe impl Send for DeclEntry {}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct SanitizedIbKey {
    ib: usize,
    version: u32,
    prim_type: u32,
    start_index: u32,
    prim_count: u32,
    min_allowed: i64,
    max_allowed: i64,
}

struct SanitizedIbEntry {
    ib: *mut IDirect3DIndexBuffer9,
    prim_type: D3DPRIMITIVETYPE,
    prim_count: UINT,
    min_index: UINT,
    max_index: UINT,
    bytes: usize,
    last_used_frame: u32,
}

unsafe impl Send for SanitizedIbEntry {}

struct PaddedVbEntry {
    vb: *mut IDirect3DVertexBuffer9,
    bytes: usize,
    last_used_frame: u32,
}

unsafe impl Send for PaddedVbEntry {}

struct GuardState {
    decls: Vec<DeclEntry>,
    vb_meta: HashMap<usize, VbMeta>,
    ib_meta: HashMap<usize, IbMeta>,
    dynamic_ib_bytes_total: usize,
    active_locks: [ActiveIbLock; 32],
    slice_minmax: HashMap<(usize, u32, u32, u32), (u32, u32)>,
    padded_vbs: HashMap<(usize, u32, u32), PaddedVbEntry>,
    padded_vb_bytes_total: usize,
    sanitized_ibs: HashMap<SanitizedIbKey, SanitizedIbEntry>,
    sanitized_ib_bytes_total: usize,
    logged_samples: HashSet<(u64, u64, u32, u16)>,
}

impl GuardState {
    fn new() -> Self {
        Self {
            decls: Vec::new(),
            vb_meta: HashMap::new(),
            ib_meta: HashMap::new(),
            dynamic_ib_bytes_total: 0,
            active_locks: [ActiveIbLock::EMPTY; 32],
            slice_minmax: HashMap::new(),
            padded_vbs: HashMap::new(),
            padded_vb_bytes_total: 0,
            sanitized_ibs: HashMap::new(),
            sanitized_ib_bytes_total: 0,
            logged_samples: HashSet::new(),
        }
    }

    unsafe fn clear_all(&mut self) {
        for d in self.decls.drain(..) {
            if let Some(s) = d.stripped_no_color0 {
                com_release(s);
            }
            com_release(d.decl);
        }
        for (_, v) in self.padded_vbs.drain() {
            com_release(v.vb);
        }
        self.padded_vb_bytes_total = 0;
        for (_, s) in self.sanitized_ibs.drain() {
            com_release(s.ib);
        }
        self.sanitized_ib_bytes_total = 0;
        self.vb_meta.clear();
        self.ib_meta.clear();
        self.dynamic_ib_bytes_total = 0;
        self.active_locks = [ActiveIbLock::EMPTY; 32];
        self.slice_minmax.clear();
        self.logged_samples.clear();
    }
}

static STATE: SrwLock<Option<GuardState>> = SrwLock::new(None);

fn with_state_mut<R>(f: impl FnOnce(&mut GuardState) -> R) -> R {
    let mut guard = STATE.write();
    let st = guard.get_or_insert_with(GuardState::new);
    f(st)
}

#[inline]
fn next_version() -> u32 {
    NEXT_VERSION.fetch_add(1, Ordering::Relaxed).max(1)
}

fn record_ib_lock_internal(
    ib: *mut IDirect3DIndexBuffer9,
    offset: UINT,
    size: UINT,
    mapped: *mut c_void,
    flags: DWORD,
) {
    if ib.is_null() || mapped.is_null() || (flags & D3DLOCK_READONLY) != 0 || IN_GUARD.with(|c| c.get())
    {
        return;
    }
    let key = ib as usize;
    let is_ib = {
        let guard = STATE.read();
        match guard.as_ref() {
            Some(st) if st.ib_meta.contains_key(&key) => Some(true),
            Some(st) if st.vb_meta.contains_key(&key) => Some(false),
            _ => None,
        }
    };
    let confirmed_ib = match is_ib {
        Some(v) => v,
        None => unsafe { res_get_type(ib as *mut IDirect3DBaseTexture9) == D3DRTYPE_INDEXBUFFER },
    };
    if !confirmed_ib {
        // V59/V60: Non-readonly VB write lock observed via shared particle_probe hook — bump
        // `vb_meta.version` and track `write_count` / `last_write_frame` so `FAST_PASS_CACHE`
        // invalidates immediately and `StaticFfpBypass` distinguishes one-time stream uploads
        // from repeatedly rewritten dynamic VBs.
        let now_frame = FRAMES.load(Ordering::Relaxed);
        with_state_mut(|st| {
            if let Some(vb_m) = st.vb_meta.get_mut(&key) {
                vb_m.version = next_version();
                vb_m.write_count = vb_m.write_count.saturating_add(1);
                vb_m.last_write_frame = now_frame;
            }
        });
        return;
    }
    let now_frame = FRAMES.load(Ordering::Relaxed);
    with_state_mut(|st| {
        if !st.ib_meta.contains_key(&key) {
            let mut desc = D3DINDEXBUFFER_DESC::default();
            if failed(unsafe { ib_get_desc(ib, &mut desc) }) || desc.size == 0 {
                return;
            }
            if st.ib_meta.len() >= MAX_IB_META {
                st.ib_meta.clear();
                st.dynamic_ib_bytes_total = 0;
            }
            st.ib_meta.insert(
                key,
                IbMeta {
                    size: desc.size,
                    format: desc.format,
                    usage: desc.usage,
                    pool: desc.pool,
                    version: next_version(),
                    write_count: 1,
                    last_write_frame: now_frame,
                    global_min: u32::MAX,
                    global_max: 0,
                    has_minmax: false,
                    dynamic_bytes: None,
                },
            );
        }
        let Some(meta) = st.ib_meta.get(&key) else {
            return;
        };
        let off = offset as usize;
        let total = meta.size as usize;
        if off >= total {
            return;
        }
        let len = if size == 0 {
            total - off
        } else {
            (size as usize).min(total - off)
        };
        if len == 0 {
            return;
        }
        let slot_index = st.active_locks.iter().position(|slot| slot.ib == key)
            .or_else(|| st.active_locks.iter().position(|slot| slot.ib == 0));
        if let Some(index) = slot_index {
            let slot = &mut st.active_locks[index];
            *slot = ActiveIbLock { ib: key, mapped: mapped as usize, offset: off, size: len, flags };
            return;
        }
        let dropped = st.active_locks[0].ib;
        if let Some(meta) = st.ib_meta.get_mut(&dropped) {
            meta.version = next_version();
            meta.has_minmax = false;
            if let Some(mirror) = meta.dynamic_bytes.as_mut() { mirror.invalidate(); }
        }
        st.active_locks[0] = ActiveIbLock {
            ib: key,
            mapped: mapped as usize,
            offset: off,
            size: len,
            flags,
        };
    });
}

#[cfg(test)]
mod ib_observation_tests {
    use super::*;

    #[test]
    fn only_observed_bytes_survive_discard() {
        let mut mirror = BufferMirror::new(8);
        let mut out = [0; 8];
        mirror.write(0, Some(&[1, 2]), 2, false);
        assert!(!mirror.read(0, 4, &mut out));
        mirror.write(2, Some(&[3, 4]), 2, false);
        assert!(mirror.read(0, 4, &mut out));
        assert_eq!(&out[..4], &[1, 2, 3, 4]);
        mirror.write(4, Some(&[5, 6]), 2, true);
        assert!(!mirror.read(0, 2, &mut out));
        assert!(!mirror.read(2, 4, &mut out));
        assert!(mirror.read(4, 2, &mut out));
        assert_eq!(&out[..2], &[5, 6]);
    }

    #[test]
    fn global_minmax_needs_a_full_initial_write() {
        let mut meta = IbMeta {
            size: 8, format: D3DFMT_INDEX16, usage: D3DUSAGE_DYNAMIC,
            pool: D3DPOOL_DEFAULT, version: 0, write_count: 0, last_write_frame: 0,
            global_min: 0, global_max: 0, has_minmax: false, dynamic_bytes: None,
        };
        let mut lock = ActiveIbLock { size: 4, ..ActiveIbLock::EMPTY };
        meta.update_global_minmax(Some((2, 4)), lock);
        assert!(!meta.has_minmax);
        lock.size = 8;
        meta.update_global_minmax(Some((0, 6)), lock);
        assert!(meta.has_minmax);
        lock.offset = 4; lock.size = 4;
        meta.update_global_minmax(Some((2, 9)), lock);
        assert_eq!((meta.global_min, meta.global_max), (0, 9));
        lock.flags = D3DLOCK_DISCARD;
        meta.update_global_minmax(Some((2, 4)), lock);
        assert!(!meta.has_minmax);
        lock.offset = 0; lock.size = 8;
        meta.update_global_minmax(Some((1, 3)), lock);
        assert!(meta.has_minmax);
        lock.offset = 1; lock.size = 2; lock.flags = 0;
        meta.update_global_minmax(Some((2, 4)), lock);
        assert!(!meta.has_minmax);
    }
}

fn record_ib_unlock_internal(ib: *mut IDirect3DIndexBuffer9) {
    if ib.is_null() || IN_GUARD.with(|c| c.get()) {
        return;
    }
    let key = ib as usize;
    let active = {
        let guard = STATE.read();
        let Some(st) = guard.as_ref() else {
            return;
        };
        if !st.active_locks.iter().any(|s| s.ib == key) {
            return;
        }
        true
    };
    if !active {
        return;
    }
    with_state_mut(|st| {
        let mut lock = ActiveIbLock::EMPTY;
        for slot in &mut st.active_locks {
            if slot.ib == key {
                lock = *slot;
                *slot = ActiveIbLock::EMPTY;
                break;
            }
        }
        if lock.ib == 0 || lock.mapped == 0 || lock.size == 0 {
            return;
        }
        let Some(meta) = st.ib_meta.get_mut(&key) else {
            return;
        };
        meta.version = next_version();
        meta.write_count = meta.write_count.saturating_add(1);
        meta.last_write_frame = FRAMES.load(Ordering::Relaxed);
        let src_bytes = unsafe { std::slice::from_raw_parts(lock.mapped as *const u8, lock.size) };
        let range = if meta.format == D3DFMT_INDEX16 {
            let count = lock.size / 2;
            if count > 0 && (lock.mapped % 2) == 0 {
                let u16s = unsafe { std::slice::from_raw_parts(lock.mapped as *const u16, count) };
                scan_indices_u16(u16s)
            } else if count > 0 {
                let mut mn = u16::MAX;
                let mut mx = 0u16;
                for chunk in src_bytes.chunks_exact(2) {
                    let v = u16::from_le_bytes([chunk[0], chunk[1]]);
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
                Some((mn as u32, mx as u32))
            } else {
                None
            }
        } else if meta.format == D3DFMT_INDEX32 {
            let count = lock.size / 4;
            if count > 0 && (lock.mapped % 4) == 0 {
                let u32s = unsafe { std::slice::from_raw_parts(lock.mapped as *const u32, count) };
                scan_indices_u32(u32s)
            } else if count > 0 {
                let mut mn = u32::MAX;
                let mut mx = 0u32;
                for chunk in src_bytes.chunks_exact(4) {
                    let v = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
                Some((mn, mx))
            } else {
                None
            }
        } else {
            None
        };

        meta.update_global_minmax(range, lock);

        // Maintain bounded CPU mirror for DYNAMIC IBs so we never lock dynamic buffers for reading.
        if (meta.usage & D3DUSAGE_DYNAMIC) != 0 && (meta.size as usize) <= MAX_DYNAMIC_IB_SINGLE_BYTES
        {
            let total = meta.size as usize;
            let mirror_bytes = total * 2;
            if meta.dynamic_bytes.is_none()
                && st.dynamic_ib_bytes_total.saturating_add(mirror_bytes) <= MAX_DYNAMIC_IB_TOTAL_BYTES
            {
                meta.dynamic_bytes = Some(BufferMirror::new(total));
                st.dynamic_ib_bytes_total += mirror_bytes;
            }
            if let Some(buf) = meta.dynamic_bytes.as_mut() {
                buf.write(lock.offset, Some(src_bytes), lock.size, lock.flags & D3DLOCK_DISCARD != 0);
            }
        }
    });
}

fn on_shared_raw_lock(
    obj: *mut c_void,
    offset: UINT,
    size: UINT,
    mapped: *mut c_void,
    flags: DWORD,
) {
    record_ib_lock_internal(obj.cast(), offset, size, mapped, flags);
}

fn on_shared_raw_unlock(obj: *mut c_void) {
    record_ib_unlock_internal(obj.cast());
}

fn on_replay_ib_lock(
    ib: *mut IDirect3DIndexBuffer9,
    offset: UINT,
    size: UINT,
    mapped: *mut c_void,
    flags: DWORD,
) {
    record_ib_lock_internal(ib, offset, size, mapped, flags);
}

unsafe extern "system" fn hooked_create_vb(
    dev: *mut IDirect3DDevice9,
    length: UINT,
    usage: DWORD,
    fvf: DWORD,
    pool: D3DPOOL,
    out: *mut *mut IDirect3DVertexBuffer9,
    shared: *mut HANDLE,
) -> HRESULT {
    let orig: CreateVbFn = std::mem::transmute(ORIG_CREATE_VB.load(Ordering::Acquire));
    if crate::bridge::hooks::DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, length, usage, fvf, pool, out, shared);
    }
    let watched = WATCHED_DEVICE.load(Ordering::Acquire);
    let internal = IN_GUARD.with(|c| c.get());
    let effective_usage = if !internal
        && dev == watched
        && ENABLED.load(Ordering::Relaxed)
        && pool == D3DPOOL_MANAGED
        && (usage & D3DUSAGE_WRITEONLY) != 0
    {
        usage & !D3DUSAGE_WRITEONLY
    } else {
        usage
    };
    let hr = orig(dev, length, effective_usage, fvf, pool, out, shared);
    if !internal && dev == watched && succeeded(hr) && !out.is_null() && !(*out).is_null() {
        let key = (*out) as usize;
        let mut need_bump = false;
        with_state_mut(|st| {
            if st.vb_meta.len() >= MAX_VB_META && !st.vb_meta.contains_key(&key) {
                st.vb_meta.clear();
                need_bump = true;
            }
            let replaced = st
                .vb_meta
                .insert(
                    key,
                    VbMeta {
                        size: length,
                        usage: effective_usage,
                        pool,
                        version: next_version(),
                        write_count: 0,
                        last_write_frame: 0,
                    },
                )
                .is_some();
            if replaced {
                need_bump = true;
            }
        });
        if need_bump {
            bump_fast_pass_generation();
        }
    }
    hr
}

unsafe extern "system" fn hooked_create_ib(
    dev: *mut IDirect3DDevice9,
    length: UINT,
    usage: DWORD,
    format: D3DFORMAT,
    pool: D3DPOOL,
    out: *mut *mut IDirect3DIndexBuffer9,
    shared: *mut HANDLE,
) -> HRESULT {
    let orig: CreateIbFn = std::mem::transmute(ORIG_CREATE_IB.load(Ordering::Acquire));
    if crate::bridge::hooks::DEVICE_SUSPENDED.load(Ordering::Acquire) {
        return orig(dev, length, usage, format, pool, out, shared);
    }
    let watched = WATCHED_DEVICE.load(Ordering::Acquire);
    let internal = IN_GUARD.with(|c| c.get());
    let effective_usage = if !internal
        && dev == watched
        && ENABLED.load(Ordering::Relaxed)
        && pool == D3DPOOL_MANAGED
        && (usage & D3DUSAGE_WRITEONLY) != 0
    {
        usage & !D3DUSAGE_WRITEONLY
    } else {
        usage
    };
    let hr = orig(dev, length, effective_usage, format, pool, out, shared);
    if !internal && dev == watched && succeeded(hr) && !out.is_null() && !(*out).is_null() {
        let key = (*out) as usize;
        let mut need_bump = false;
        with_state_mut(|st| {
            for slot in &mut st.active_locks {
                if slot.ib == key {
                    *slot = ActiveIbLock::EMPTY;
                }
            }
            if let Some(old) = st.ib_meta.remove(&key) {
                need_bump = true;
                if let Some(b) = old.dynamic_bytes {
                    st.dynamic_ib_bytes_total = st.dynamic_ib_bytes_total.saturating_sub(b.bytes.len() + b.valid.len());
                }
            }
            if st.ib_meta.len() >= MAX_IB_META {
                st.ib_meta.clear();
                st.dynamic_ib_bytes_total = 0;
                need_bump = true;
            }
            st.ib_meta.insert(
                key,
                IbMeta {
                    size: length,
                    format,
                    usage: effective_usage,
                    pool,
                    version: next_version(),
                    write_count: 0,
                    last_write_frame: 0,
                    global_min: u32::MAX,
                    global_max: 0,
                    has_minmax: false,
                    dynamic_bytes: None,
                },
            );
        });
        if need_bump {
            bump_fast_pass_generation();
        }
    }
    hr
}

unsafe extern "system" fn hooked_ib_lock(
    ib: *mut IDirect3DIndexBuffer9,
    offset: UINT,
    size: UINT,
    data: *mut *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let orig: IbLockFn = std::mem::transmute(ORIG_IB_LOCK.load(Ordering::Acquire));
    let hr = orig(ib, offset, size, data, flags);
    if !crate::bridge::hooks::DEVICE_SUSPENDED.load(Ordering::Acquire)
        && succeeded(hr) && (flags & D3DLOCK_READONLY) == 0 && !data.is_null() && !(*data).is_null() {
        record_ib_lock_internal(ib, offset, size, *data, flags);
    }
    hr
}

unsafe extern "system" fn hooked_ib_unlock(ib: *mut IDirect3DIndexBuffer9) -> HRESULT {
    if !crate::bridge::hooks::DEVICE_SUSPENDED.load(Ordering::Acquire) {
        record_ib_unlock_internal(ib);
    }
    let orig: IbUnlockFn = std::mem::transmute(ORIG_IB_UNLOCK.load(Ordering::Acquire));
    orig(ib)
}

unsafe extern "system" fn hooked_set_vertex_declaration(
    dev: *mut IDirect3DDevice9,
    decl: *mut IDirect3DVertexDeclaration9,
) -> HRESULT {
    let orig: SetDeclFn = std::mem::transmute(ORIG_SET_DECL.load(Ordering::Acquire));
    let hr = orig(dev, decl);
    if dev == WATCHED_DEVICE.load(Ordering::Relaxed) && succeeded(hr) {
        SHADOW_DECL_PTR.store(decl as usize, Ordering::Relaxed);
        SHADOW_DECL_KNOWN.store(true, Ordering::Release);
    }
    hr
}

unsafe extern "system" fn hooked_set_indices(
    dev: *mut IDirect3DDevice9,
    ib: *mut IDirect3DIndexBuffer9,
) -> HRESULT {
    let orig: SetIndicesFn = std::mem::transmute(ORIG_SET_INDICES.load(Ordering::Acquire));
    let hr = orig(dev, ib);
    if dev == WATCHED_DEVICE.load(Ordering::Relaxed) && succeeded(hr) {
        SHADOW_IB_PTR.store(ib as usize, Ordering::Relaxed);
        SHADOW_IB_KNOWN.store(true, Ordering::Release);
    }
    hr
}

unsafe extern "system" fn hooked_set_stream_source(
    dev: *mut IDirect3DDevice9,
    stream: UINT,
    vb: *mut IDirect3DVertexBuffer9,
    offset: UINT,
    stride: UINT,
) -> HRESULT {
    let orig: SetStreamSourceFn = std::mem::transmute(ORIG_SET_STREAM.load(Ordering::Acquire));
    let hr = orig(dev, stream, vb, offset, stride);
    if dev == WATCHED_DEVICE.load(Ordering::Relaxed) && succeeded(hr) && (stream as usize) < 16 {
        let s = stream as usize;
        SHADOW_STREAM_VB[s].store(vb as usize, Ordering::Relaxed);
        SHADOW_STREAM_OFF[s].store(offset, Ordering::Relaxed);
        SHADOW_STREAM_STRIDE[s].store(stride, Ordering::Relaxed);
        SHADOW_STREAM_KNOWN[s].store(true, Ordering::Release);
    }
    hr
}

unsafe extern "system" fn hooked_set_tss(
    dev: *mut IDirect3DDevice9,
    stage: DWORD,
    ts_type: crate::ffi::d3d9::D3DTEXTURESTAGESTATETYPE,
    value: DWORD,
) -> HRESULT {
    let orig: SetTssFn = std::mem::transmute(ORIG_SET_TSS.load(Ordering::Acquire));
    let hr = orig(dev, stage, ts_type, value);
    if dev == WATCHED_DEVICE.load(Ordering::Relaxed)
        && succeeded(hr)
        && stage == 0
        && ts_type == D3DTSS_TEXCOORDINDEX
    {
        SHADOW_TCI0_VAL.store(value & 7, Ordering::Relaxed);
        SHADOW_TCI0_KNOWN.store(true, Ordering::Release);
    }
    hr
}

unsafe fn install_guard_hook(
    addr: *mut c_void,
    detour: *mut c_void,
    orig_store: &AtomicPtr<c_void>,
    addr_store: &AtomicPtr<c_void>,
) -> bool {
    let installed = addr_store.load(Ordering::Acquire);
    if !installed.is_null() {
        return installed == addr;
    }

    let mut original = std::ptr::null_mut();
    if MH_CreateHook(addr, detour, &mut original) != MH_OK {
        return false;
    }
    // As soon as MinHook enables the patch, any device sharing this target can enter.
    orig_store.store(original, Ordering::Release);
    if MH_EnableHook(addr) != MH_OK {
        MH_RemoveHook(addr);
        orig_store.store(std::ptr::null_mut(), Ordering::Release);
        return false;
    }
    addr_store.store(addr, Ordering::Release);
    true
}

pub unsafe fn initialize_vertex_range_guard(device: *mut IDirect3DDevice9) -> bool {
    if INITIALIZED.load(Ordering::Acquire) {
        return WATCHED_DEVICE.load(Ordering::Acquire) == device;
    }
    if device.is_null() {
        return false;
    }
    WATCHED_DEVICE.store(device, Ordering::Release);

    let table = com_vtable(device.cast());

    let hook_slot = |slot: usize,
                     detour: *mut c_void,
                     orig_store: &AtomicPtr<c_void>,
                     addr_store: &AtomicPtr<c_void>|
     -> bool {
        install_guard_hook(*table.add(slot), detour, orig_store, addr_store)
    };
    let ok_vb = hook_slot(
        26,
        hooked_create_vb as *mut c_void,
        &ORIG_CREATE_VB,
        &CREATE_VB_ADDR,
    );
    let ok_ib = hook_slot(
        27,
        hooked_create_ib as *mut c_void,
        &ORIG_CREATE_IB,
        &CREATE_IB_ADDR,
    );
    // V59 Option A: Hook SetVertexDeclaration (87), SetIndices (104), SetStreamSource (100),
    // and SetTextureStageState (67) for zero-Get* shadow tracking.
    let ok_decl = hook_slot(
        87,
        hooked_set_vertex_declaration as *mut c_void,
        &ORIG_SET_DECL,
        &SET_DECL_ADDR,
    );
    let ok_set_ib = hook_slot(
        104,
        hooked_set_indices as *mut c_void,
        &ORIG_SET_INDICES,
        &SET_INDICES_ADDR,
    );
    let ok_stream = hook_slot(
        100,
        hooked_set_stream_source as *mut c_void,
        &ORIG_SET_STREAM,
        &SET_STREAM_ADDR,
    );
    let ok_tss = hook_slot(
        67,
        hooked_set_tss as *mut c_void,
        &ORIG_SET_TSS,
        &SET_TSS_ADDR,
    );
    // Raw shadow pointers are non-owning: a concurrent Set* can drop the
    // last device reference while a draw is inspecting them. StateBlock::Apply
    // may also change bindings without passing through these setter hooks.
    // Resolve through Get* and hold the returned COM references for the draw.
    SHADOW_HOOKS_ACTIVE.store(false, Ordering::Release);
    if ok_decl && ok_set_ib && ok_stream && ok_tss {
        log_msg!("[V57-VERTEX-RANGE] raw binding shadow disabled; using owned Get* references\n");
    }
    invalidate_vertex_range_shadow_state();

    // Hook or subscribe to IDirect3DIndexBuffer9::Lock (slot 11) and Unlock (slot 12)
    // without colliding with particle_probe or particle_query_replay hooks.
    let mut ib_lock_ready = false;
    let mut ib_unlock_ready = false;
    {
        let _in = InGuardScope::enter();
        let mut temp_ib: *mut IDirect3DIndexBuffer9 = std::ptr::null_mut();
        if succeeded(dev_create_index_buffer(
            device,
            64,
            D3DUSAGE_WRITEONLY,
            D3DFMT_INDEX16,
            D3DPOOL_MANAGED,
            &mut temp_ib,
            std::ptr::null_mut(),
        )) && !temp_ib.is_null()
        {
            let ib_table = com_vtable(temp_ib.cast());
            let lock_addr = *ib_table.add(11);
            let unlock_addr = *ib_table.add(12);
            com_release(temp_ib);

            let probe_lock = particle_probe_lock_address();
            let probe_unlock = particle_probe_unlock_address();
            let replay_lock = index_lock_hook_address();

            let mut need_probe_lock = false;
            let mut need_probe_unlock = false;

            if !probe_lock.is_null() && lock_addr == probe_lock {
                need_probe_lock = true;
                ib_lock_ready = true;
            } else if !replay_lock.is_null() && lock_addr == replay_lock {
                set_index_buffer_lock_observer(Some(on_replay_ib_lock));
                ib_lock_ready = true;
            } else if install_guard_hook(
                lock_addr,
                hooked_ib_lock as *mut c_void,
                &ORIG_IB_LOCK,
                &IB_LOCK_ADDR,
            ) {
                OWNS_IB_LOCK_HOOK.store(true, Ordering::Release);
                ib_lock_ready = true;
            }

            if !probe_unlock.is_null() && unlock_addr == probe_unlock {
                need_probe_unlock = true;
                ib_unlock_ready = true;
            } else if install_guard_hook(
                unlock_addr,
                hooked_ib_unlock as *mut c_void,
                &ORIG_IB_UNLOCK,
                &IB_UNLOCK_ADDR,
            ) {
                OWNS_IB_UNLOCK_HOOK.store(true, Ordering::Release);
                ib_unlock_ready = true;
            }

            if need_probe_lock || need_probe_unlock {
                set_raw_buffer_lock_observers(
                    if need_probe_lock {
                        Some(on_shared_raw_lock)
                    } else {
                        None
                    },
                    if need_probe_unlock {
                        Some(on_shared_raw_unlock)
                    } else {
                        None
                    },
                );
            }
        }
    }

    INITIALIZED.store(true, Ordering::Release);
    log_msg!(
        "[V57-VERTEX-RANGE] initialized enabled={} createVb={} createIb={} ibLock={} ibUnlock={} shadowHooks={}\n",
        ENABLED.load(Ordering::Relaxed) as i32,
        ok_vb as i32,
        ok_ib as i32,
        ib_lock_ready as i32,
        ib_unlock_ready as i32,
        SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed) as i32
    );
    true
}

pub unsafe fn trim_stale_vertex_range_buffers(current_frame: u32, max_idle_frames: u32) -> u32 {
    let mut guard = STATE.write();
    let Some(st) = guard.as_mut() else {
        return 0;
    };
    let mut freed = 0u32;
    let stale_ibs: Vec<SanitizedIbKey> = st
        .sanitized_ibs
        .iter()
        .filter(|(_, e)| {
            crate::bridge::vram_guard::is_frame_age_stale(current_frame, e.last_used_frame, max_idle_frames)
        })
        .map(|(k, _)| *k)
        .collect();
    for k in stale_ibs {
        if let Some(e) = st.sanitized_ibs.remove(&k) {
            st.sanitized_ib_bytes_total = st.sanitized_ib_bytes_total.saturating_sub(e.bytes);
            defer_com_release(e.ib, current_frame, DEFAULT_RETIRE_DELAY_FRAMES);
            freed += 1;
        }
    }
    let stale_vbs: Vec<(usize, u32, u32)> = st
        .padded_vbs
        .iter()
        .filter(|(_, e)| {
            crate::bridge::vram_guard::is_frame_age_stale(current_frame, e.last_used_frame, max_idle_frames)
        })
        .map(|(k, _)| *k)
        .collect();
    for k in stale_vbs {
        if let Some(e) = st.padded_vbs.remove(&k) {
            st.padded_vb_bytes_total = st.padded_vb_bytes_total.saturating_sub(e.bytes);
            defer_com_release(e.vb, current_frame, DEFAULT_RETIRE_DELAY_FRAMES);
            freed += 1;
        }
    }
    freed
}

pub fn vertex_range_vram_stats() -> (u32, u64, u32, u64) {
    let guard = STATE.read();
    match guard.as_ref() {
        Some(st) => (
            st.sanitized_ibs.len() as u32,
            st.sanitized_ib_bytes_total as u64,
            st.padded_vbs.len() as u32,
            st.padded_vb_bytes_total as u64,
        ),
        None => (0, 0, 0, 0),
    }
}

pub unsafe fn reset_vertex_range_guard() {
    invalidate_vertex_range_shadow_state();
    bump_fast_pass_generation();
    let mut guard = STATE.write();
    if let Some(st) = guard.as_mut() {
        st.clear_all();
    }
}

pub unsafe fn shutdown_vertex_range_guard() {
    set_index_buffer_lock_observer(None);
    set_raw_buffer_lock_observers(None, None);
    reset_vertex_range_guard();

    let remove_slot = |addr_store: &AtomicPtr<c_void>, orig_store: &AtomicPtr<c_void>| {
        let addr = addr_store.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !addr.is_null() {
            MH_DisableHook(addr);
            MH_RemoveHook(addr);
        }
        orig_store.store(std::ptr::null_mut(), Ordering::Release);
    };
    remove_slot(&CREATE_VB_ADDR, &ORIG_CREATE_VB);
    remove_slot(&CREATE_IB_ADDR, &ORIG_CREATE_IB);
    remove_slot(&SET_DECL_ADDR, &ORIG_SET_DECL);
    remove_slot(&SET_INDICES_ADDR, &ORIG_SET_INDICES);
    remove_slot(&SET_STREAM_ADDR, &ORIG_SET_STREAM);
    remove_slot(&SET_TSS_ADDR, &ORIG_SET_TSS);
    SHADOW_HOOKS_ACTIVE.store(false, Ordering::Release);

    let l_addr = IB_LOCK_ADDR.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !l_addr.is_null() && OWNS_IB_LOCK_HOOK.swap(false, Ordering::AcqRel) {
        MH_DisableHook(l_addr);
        MH_RemoveHook(l_addr);
    }
    let u_addr = IB_UNLOCK_ADDR.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !u_addr.is_null() && OWNS_IB_UNLOCK_HOOK.swap(false, Ordering::AcqRel) {
        MH_DisableHook(u_addr);
        MH_RemoveHook(u_addr);
    }

    ORIG_IB_LOCK.store(std::ptr::null_mut(), Ordering::Release);
    ORIG_IB_UNLOCK.store(std::ptr::null_mut(), Ordering::Release);
    WATCHED_DEVICE.store(std::ptr::null_mut(), Ordering::Release);
    INITIALIZED.store(false, Ordering::Release);
}

pub fn vertex_range_guard_frame() {
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    if frame % 300 != 0 {
        return;
    }
    let checked = STAT_CHECKED.swap(0, Ordering::Relaxed);
    let cache_hits = STAT_CACHE_HITS.swap(0, Ordering::Relaxed);
    let fast_pass = STAT_FAST_PASS.swap(0, Ordering::Relaxed);
    let slice_pass = STAT_SLICE_PASS.swap(0, Ordering::Relaxed);
    let fixed_color = STAT_FIXED_COLOR_DECL.swap(0, Ordering::Relaxed);
    let fixed_stream = STAT_FIXED_SHORT_STREAM.swap(0, Ordering::Relaxed);
    let fixed_ib = STAT_FIXED_INDEX_BUF.swap(0, Ordering::Relaxed);
    let fixed_non_idx = STAT_FIXED_NON_INDEXED.swap(0, Ordering::Relaxed);
    let skipped_empty = STAT_SKIPPED_EMPTY.swap(0, Ordering::Relaxed);
    let unfixable = STAT_UNFIXABLE.swap(0, Ordering::Relaxed);
    *LAST_REPORTED_STATS.write() = VertexRangeStats {
        checked,
        cache_hits,
        fast_pass,
        slice_pass,
        fixed_color_decl: fixed_color,
        fixed_short_stream: fixed_stream,
        fixed_index_buf: fixed_ib,
        fixed_non_indexed: fixed_non_idx,
        skipped_empty,
        unfixable,
    };
    log_msg!(
        "[V57-VERTEX-RANGE] enabled={} checked={} cacheHits={} fastPass={} slicePass={} fixedColorDecl={} fixedShortStream={} fixedIndexBuf={} fixedNonIndexed={} skippedEmpty={} unfixable={}\n",
        ENABLED.load(Ordering::Relaxed) as i32,
        checked,
        cache_hits,
        fast_pass,
        slice_pass,
        fixed_color,
        fixed_stream,
        fixed_ib,
        fixed_non_idx,
        skipped_empty,
        unfixable
    );
}

unsafe fn lookup_or_cache_decl(
    decl: *mut IDirect3DVertexDeclaration9,
) -> Option<Vec<CheckedDeclElement>> {
    if decl.is_null() {
        return None;
    }
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(entry) = st.decls.iter().find(|e| e.decl == decl) {
                return Some(entry.elements.clone());
            }
        }
    }
    let mut raw = [D3DVERTEXELEMENT9::default(); MAXD3DDECLLENGTH + 1];
    let mut count = raw.len() as UINT;
    if failed(vdecl_get_declaration(decl, raw.as_mut_ptr(), &mut count)) || count == 0 {
        return None;
    }
    let slice = &raw[..(count as usize).min(raw.len())];
    let elements = extract_decl_elements(slice);
    let static_ffp = classify_decl_for_static_ffp(slice);
    with_state_mut(|st| {
        if !st.decls.iter().any(|e| e.decl == decl) && st.decls.len() < MAX_DECL_CACHE {
            com_add_ref(decl);
            st.decls.push(DeclEntry {
                decl,
                elements: elements.clone(),
                raw: slice.to_vec(),
                static_ffp,
                stripped_no_color0: None,
                strip_attempted: false,
            });
        }
    });
    Some(elements)
}

unsafe fn lookup_or_cache_static_ffp_decl(
    decl: *mut IDirect3DVertexDeclaration9,
) -> Option<StaticFfpDeclInfo> {
    if decl.is_null() {
        return None;
    }
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(entry) = st.decls.iter().find(|e| e.decl == decl) {
                return Some(entry.static_ffp);
            }
        }
    }
    let _ = lookup_or_cache_decl(decl)?;
    let guard = STATE.read();
    guard
        .as_ref()
        .and_then(|st| st.decls.iter().find(|e| e.decl == decl))
        .map(|e| e.static_ffp)
}

/// V60 Stage 0: Fast O(1) inspection of the currently bound `VertexDeclaration`, active VB streams,
/// and IB using V59 shadow-tracked state (zero D3D9 `Get*` bridge calls on steady draws).
/// Returns `(decl_info, any_buffer_dynamic)`.
pub unsafe fn inspect_bound_geometry_for_static_ffp(
    dev: *mut IDirect3DDevice9,
) -> (Option<StaticFfpDeclInfo>, bool) {
    let (decl_ptr, _decl_guard) = resolve_bound_decl(dev);
    let Some(decl_info) = lookup_or_cache_static_ffp_decl(decl_ptr) else {
        return (None, false);
    };
    if decl_info.is_skinned || decl_info.has_positiont || !decl_info.has_ffp_position {
        return (Some(decl_info), false);
    }

    let now_frame = FRAMES.load(Ordering::Relaxed);
    let (ib_ptr, _ib_guard) = resolve_bound_ib(dev);
    if ib_ptr.is_null() {
        return (Some(decl_info), true);
    }

    // Check IB + every active stream VB referenced by POSITION0 / NORMAL0 / TEXCOORD0..7.
    let mut active_vbs = [0usize; 16];
    let mut active_vb_ptrs = [std::ptr::null_mut::<IDirect3DVertexBuffer9>(); 16];
    let mut active_vb_offs = [0u32; 16];
    let mut vb_guards: [ComRef<IDirect3DVertexBuffer9>; 16] = Default::default();
    let mut vb_count = 0usize;
    let mut mask = decl_info.active_stream_mask;
    while mask != 0 {
        let s = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        let (vb_ptr, off, stride, guard) = resolve_bound_stream(dev, s);
        // Reject unbound or zero-stride streams: unsafe for D3D9 FFP BLAS submission.
        if vb_ptr.is_null() || stride == 0 {
            return (Some(decl_info), true);
        }
        active_vbs[vb_count] = vb_ptr as usize;
        active_vb_ptrs[vb_count] = vb_ptr;
        active_vb_offs[vb_count] = off;
        vb_guards[vb_count] = guard;
        vb_count += 1;
    }

    let mut missing_ib = false;
    let mut missing_vb_mask = 0u16;
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(ibm) = st.ib_meta.get(&(ib_ptr as usize)) {
                if ibm.pool == D3DPOOL_DEFAULT
                    || ibm.size == 0
                    || is_buffer_dynamic(ibm.usage, ibm.last_write_frame, ibm.write_count >= 2, now_frame)
                {
                    return (Some(decl_info), true);
                }
            } else {
                missing_ib = true;
            }
            for i in 0..vb_count {
                if let Some(vbm) = st.vb_meta.get(&active_vbs[i]) {
                    if vbm.pool == D3DPOOL_DEFAULT
                        || vbm.size == 0
                        || active_vb_offs[i] >= vbm.size
                        || is_buffer_dynamic(
                            vbm.usage,
                            vbm.last_write_frame,
                            vbm.write_count >= 2,
                            now_frame,
                        )
                    {
                        return (Some(decl_info), true);
                    }
                } else {
                    missing_vb_mask |= 1u16 << i;
                }
            }
        } else {
            missing_ib = true;
            missing_vb_mask = if vb_count >= 16 { u16::MAX } else { (1u16 << vb_count) - 1 };
        }
    }

    if missing_ib {
        let Some((ib_sz, _, usage, pool, _, _)) = lookup_ib_meta_copy(ib_ptr) else {
            return (Some(decl_info), true);
        };
        if pool == D3DPOOL_DEFAULT || ib_sz == 0 || (usage & D3DUSAGE_DYNAMIC) != 0 {
            return (Some(decl_info), true);
        }
    }
    let mut mm = missing_vb_mask;
    while mm != 0 {
        let i = mm.trailing_zeros() as usize;
        mm &= mm - 1;
        let Some(vbm) = lookup_vb_meta(active_vb_ptrs[i]) else {
            return (Some(decl_info), true);
        };
        if vbm.pool == D3DPOOL_DEFAULT
            || vbm.size == 0
            || active_vb_offs[i] >= vbm.size
            || is_buffer_dynamic(vbm.usage, vbm.last_write_frame, vbm.write_count >= 2, now_frame)
        {
            return (Some(decl_info), true);
        }
    }

    (Some(decl_info), false)
}

unsafe fn get_or_create_stripped_color0_decl(
    dev: *mut IDirect3DDevice9,
    decl: *mut IDirect3DVertexDeclaration9,
) -> Option<*mut IDirect3DVertexDeclaration9> {
    if decl.is_null() {
        return None;
    }
    let cached = {
        let guard = STATE.read();
        guard
            .as_ref()
            .and_then(|st| st.decls.iter().find(|e| e.decl == decl))
            .map(|e| (e.strip_attempted, e.stripped_no_color0, e.raw.clone()))
    };
    let raw = match cached {
        Some((true, existing, _)) => return existing,
        Some((false, _, raw)) => raw,
        None => {
            let _ = lookup_or_cache_decl(decl);
            let guard = STATE.read();
            guard
                .as_ref()
                .and_then(|st| st.decls.iter().find(|e| e.decl == decl))
                .map(|e| e.raw.clone())?
        }
    };
    let stripped_raw = strip_color0_from_declaration(&raw);
    let created = if let Some(elems) = stripped_raw {
        let _in = InGuardScope::enter();
        let mut out: *mut IDirect3DVertexDeclaration9 = std::ptr::null_mut();
        if succeeded(dev_create_vertex_declaration(dev, elems.as_ptr(), &mut out)) && !out.is_null()
        {
            Some(out)
        } else {
            None
        }
    } else {
        None
    };
    with_state_mut(|st| {
        if let Some(entry) = st.decls.iter_mut().find(|e| e.decl == decl) {
            if entry.strip_attempted {
                if let Some(c) = created {
                    com_release(c);
                }
                return entry.stripped_no_color0;
            }
            entry.strip_attempted = true;
            entry.stripped_no_color0 = created;
            return entry.stripped_no_color0;
        }
        if let Some(c) = created {
            com_release(c);
        }
        None
    })
}

unsafe fn lookup_vb_meta(vb: *mut IDirect3DVertexBuffer9) -> Option<VbMeta> {
    if vb.is_null() {
        return None;
    }
    let key = vb as usize;
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(&m) = st.vb_meta.get(&key) {
                return Some(m);
            }
        }
    }
    let mut desc = D3DVERTEXBUFFER_DESC::default();
    if failed(vb_get_desc(vb, &mut desc)) {
        return None;
    }
    let meta = VbMeta {
        size: desc.size,
        usage: desc.usage,
        pool: desc.pool,
        version: next_version(),
        write_count: 0,
        last_write_frame: 0,
    };
    with_state_mut(|st| {
        if st.vb_meta.len() >= MAX_VB_META && !st.vb_meta.contains_key(&key) {
            st.vb_meta.clear();
        }
        st.vb_meta.insert(key, meta);
    });
    Some(meta)
}

unsafe fn lookup_ib_meta_copy(
    ib: *mut IDirect3DIndexBuffer9,
) -> Option<(u32, D3DFORMAT, DWORD, D3DPOOL, u32, Option<(u32, u32)>)> {
    if ib.is_null() {
        return None;
    }
    let key = ib as usize;
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(m) = st.ib_meta.get(&key) {
                let mm = if m.has_minmax {
                    Some((m.global_min, m.global_max))
                } else {
                    None
                };
                return Some((m.size, m.format, m.usage, m.pool, m.version, mm));
            }
        }
    }
    let mut desc = D3DINDEXBUFFER_DESC::default();
    if failed(ib_get_desc(ib, &mut desc)) {
        return None;
    }
    let ver = next_version();
    with_state_mut(|st| {
        if st.ib_meta.len() >= MAX_IB_META {
            st.ib_meta.clear();
            st.dynamic_ib_bytes_total = 0;
        }
        st.ib_meta.insert(
            key,
            IbMeta {
                size: desc.size,
                format: desc.format,
                usage: desc.usage,
                pool: desc.pool,
                version: ver,
                global_min: u32::MAX,
                global_max: 0,
                has_minmax: false,
                write_count: 0,
                last_write_frame: 0,
                dynamic_bytes: None,
            },
        );
    });
    Some((desc.size, desc.format, desc.usage, desc.pool, ver, None))
}

/// Reads an exact slice of index bytes from either the dynamic CPU mirror or a `D3DLOCK_READONLY`
/// lock on a `D3DPOOL_MANAGED` (or non-dynamic) index buffer.
unsafe fn read_ib_slice_bytes(
    ib: *mut IDirect3DIndexBuffer9,
    ib_size: u32,
    ib_usage: DWORD,
    ib_pool: D3DPOOL,
    byte_offset: usize,
    byte_len: usize,
) -> Option<Vec<u8>> {
    if byte_len == 0 || byte_offset.checked_add(byte_len)? > ib_size as usize {
        return None;
    }
    // 1. Prefer observed CPU mirror for dynamic buffers (zero lock).
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(meta) = st.ib_meta.get(&(ib as usize)) {
                if let Some(buf) = meta.dynamic_bytes.as_ref() {
                    if let Some(bytes) = buf.observed_slice(byte_offset, byte_len) {
                        return Some(bytes.to_vec());
                    }
                }
            }
        }
    }
    // 2. For MANAGED / sysmem non-WRITEONLY buffers, read from CPU sysmem copy.
    // Never lock `D3DPOOL_DEFAULT` or `D3DUSAGE_WRITEONLY` buffers for CPU reading.
    if ib_pool == D3DPOOL_DEFAULT || (ib_usage & D3DUSAGE_WRITEONLY) != 0 {
        return None;
    }
    let _in = InGuardScope::enter();
    let mut ptr: *mut c_void = std::ptr::null_mut();
    if failed(ib_lock(
        ib,
        byte_offset as UINT,
        byte_len as UINT,
        &mut ptr,
        D3DLOCK_READONLY,
    )) {
        return None;
    }
    if ptr.is_null() {
        let _ = ib_unlock(ib);
        return None;
    }
    let out = std::slice::from_raw_parts(ptr as *const u8, byte_len).to_vec();
    if failed(ib_unlock(ib)) {
        return None;
    }
    Some(out)
}

unsafe fn scan_ib_slice_minmax(
    ib: *mut IDirect3DIndexBuffer9,
    ib_size: u32,
    ib_format: D3DFORMAT,
    ib_usage: DWORD,
    ib_pool: D3DPOOL,
    ib_version: u32,
    start_index: u32,
    index_count: u32,
) -> Option<(u32, u32)> {
    if index_count == 0 {
        return None;
    }
    let cache_key = (ib as usize, ib_version, start_index, index_count);
    {
        let guard = STATE.read();
        if let Some(st) = guard.as_ref() {
            if let Some(&mm) = st.slice_minmax.get(&cache_key) {
                return Some(mm);
            }
        }
    }
    let elem_bytes: usize = if ib_format == D3DFMT_INDEX16 {
        2
    } else if ib_format == D3DFMT_INDEX32 {
        4
    } else {
        return None;
    };
    let byte_offset = (start_index as usize).checked_mul(elem_bytes)?;
    let byte_len = (index_count as usize).checked_mul(elem_bytes)?;
    let bytes = read_ib_slice_bytes(ib, ib_size, ib_usage, ib_pool, byte_offset, byte_len)?;
    let mm = if ib_format == D3DFMT_INDEX16 {
        let mut mn = u16::MAX;
        let mut mx = 0u16;
        for c in bytes.chunks_exact(2) {
            let v = u16::from_le_bytes([c[0], c[1]]);
            mn = mn.min(v);
            mx = mx.max(v);
        }
        (mn as u32, mx as u32)
    } else {
        let mut mn = u32::MAX;
        let mut mx = 0u32;
        for c in bytes.chunks_exact(4) {
            let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            mn = mn.min(v);
            mx = mx.max(v);
        }
        (mn, mx)
    };
    with_state_mut(|st| {
        if st.slice_minmax.len() >= MAX_SLICE_CACHE {
            st.slice_minmax.clear();
        }
        st.slice_minmax.insert(cache_key, mm);
    });
    Some(mm)
}

unsafe fn get_or_create_padded_vb(
    dev: *mut IDirect3DDevice9,
    orig_vb: *mut IDirect3DVertexBuffer9,
    orig_meta: VbMeta,
    padded_size: u32,
) -> Option<*mut IDirect3DVertexBuffer9> {
    if orig_vb.is_null() || padded_size <= orig_meta.size {
        return None;
    }
    // Only clone CPU-readable static/managed secondary streams (never lock DEFAULT or WRITEONLY).
    if orig_meta.pool == D3DPOOL_DEFAULT || (orig_meta.usage & D3DUSAGE_WRITEONLY) != 0 {
        return None;
    }
    let key = (orig_vb as usize, orig_meta.version, padded_size);
    let now_frame = FRAMES.load(Ordering::Relaxed);
    {
        let mut guard = STATE.write();
        if let Some(st) = guard.as_mut() {
            if let Some(entry) = st.padded_vbs.get_mut(&key) {
                entry.last_used_frame = now_frame;
                return Some(entry.vb);
            }
        }
    }
    let _in = InGuardScope::enter();
    let mut src_ptr: *mut c_void = std::ptr::null_mut();
    let mut src_copy: Option<Vec<u8>> = None;
    if orig_meta.size > 0
        && succeeded(vb_lock(orig_vb, 0, orig_meta.size, &mut src_ptr, D3DLOCK_READONLY))
    {
        if !src_ptr.is_null() {
            src_copy = Some(std::slice::from_raw_parts(src_ptr as *const u8, orig_meta.size as usize).to_vec());
        }
        if failed(vb_unlock(orig_vb)) {
            return None;
        }
    }
    let src_bytes = src_copy?;
    let mut new_vb: *mut IDirect3DVertexBuffer9 = std::ptr::null_mut();
    if failed(dev_create_vertex_buffer(
        dev,
        padded_size,
        0,
        0,
        D3DPOOL_MANAGED,
        &mut new_vb,
        std::ptr::null_mut(),
    )) || new_vb.is_null()
    {
        return None;
    }
    let mut dst_ptr: *mut c_void = std::ptr::null_mut();
    if failed(vb_lock(new_vb, 0, padded_size, &mut dst_ptr, 0)) {
        com_release(new_vb);
        return None;
    }
    if dst_ptr.is_null() {
        let _ = vb_unlock(new_vb);
        com_release(new_vb);
        return None;
    }
    std::ptr::copy_nonoverlapping(src_bytes.as_ptr(), dst_ptr as *mut u8, src_bytes.len());
    if (padded_size as usize) > src_bytes.len() {
        std::ptr::write_bytes(
            (dst_ptr as *mut u8).add(src_bytes.len()),
            0,
            (padded_size as usize) - src_bytes.len(),
        );
    }
    if failed(vb_unlock(new_vb)) {
        com_release(new_vb);
        return None;
    }
    let bytes = padded_size as usize;
    with_state_mut(|st| {
        if let Some(existing) = st.padded_vbs.get_mut(&key) {
            existing.last_used_frame = now_frame;
            com_release(new_vb);
            return Some(existing.vb);
        }
        // V59: True LRU eviction + 5-frame deferred COM retirement (NEVER drain/release in-flight VBs!).
        while (st.padded_vbs.len() >= MAX_PADDED_VB_ENTRIES
            || st.padded_vb_bytes_total.saturating_add(bytes) > MAX_PADDED_VB_TOTAL_BYTES)
            && !st.padded_vbs.is_empty()
        {
            let oldest_key = st
                .padded_vbs
                .iter()
                .min_by_key(|(_, e)| e.last_used_frame)
                .map(|(k, _)| *k);
            let Some(ok) = oldest_key else {
                break;
            };
            if let Some(evicted) = st.padded_vbs.remove(&ok) {
                st.padded_vb_bytes_total = st.padded_vb_bytes_total.saturating_sub(evicted.bytes);
                defer_com_release(evicted.vb, now_frame, DEFAULT_RETIRE_DELAY_FRAMES);
            }
        }
        st.padded_vb_bytes_total += bytes;
        st.padded_vbs.insert(
            key,
            PaddedVbEntry {
                vb: new_vb,
                bytes,
                last_used_frame: now_frame,
            },
        );
        Some(new_vb)
    })
}

unsafe fn get_or_create_sanitized_ib(
    dev: *mut IDirect3DDevice9,
    ib: *mut IDirect3DIndexBuffer9,
    ib_size: u32,
    ib_format: D3DFORMAT,
    ib_usage: DWORD,
    ib_pool: D3DPOOL,
    ib_version: u32,
    prim_type: D3DPRIMITIVETYPE,
    start_index: UINT,
    prim_count: UINT,
    min_allowed: i64,
    max_allowed: i64,
) -> Option<(*mut IDirect3DIndexBuffer9, D3DPRIMITIVETYPE, UINT, UINT, UINT)> {
    let key = SanitizedIbKey {
        ib: ib as usize,
        version: ib_version,
        prim_type,
        start_index,
        prim_count,
        min_allowed,
        max_allowed,
    };
    let now_frame = FRAMES.load(Ordering::Relaxed);
    {
        let mut guard = STATE.write();
        if let Some(st) = guard.as_mut() {
            if let Some(entry) = st.sanitized_ibs.get_mut(&key) {
                entry.last_used_frame = now_frame;
                return Some((
                    entry.ib,
                    entry.prim_type,
                    entry.prim_count,
                    entry.min_index,
                    entry.max_index,
                ));
            }
        }
    }

    let index_count = primitive_index_count(prim_type, prim_count)?;
    let elem_bytes: usize = if ib_format == D3DFMT_INDEX16 {
        2
    } else if ib_format == D3DFMT_INDEX32 {
        4
    } else {
        return None;
    };
    let byte_offset = (start_index as usize).checked_mul(elem_bytes)?;
    let byte_len = (index_count as usize).checked_mul(elem_bytes)?;
    let raw = read_ib_slice_bytes(ib, ib_size, ib_usage, ib_pool, byte_offset, byte_len)?;

    let (out_prim_type, out_prim_count, out_min, out_max, out_bytes_vec): (
        D3DPRIMITIVETYPE,
        UINT,
        UINT,
        UINT,
        Vec<u8>,
    ) = if ib_format == D3DFMT_INDEX16 {
        let mut src_u16 = Vec::with_capacity(index_count as usize);
        for c in raw.chunks_exact(2) {
            src_u16.push(u16::from_le_bytes([c[0], c[1]]));
        }
        let san = sanitize_indices_u16(prim_type, &src_u16, min_allowed, max_allowed)?;
        if san.prim_count == 0 {
            return Some((std::ptr::null_mut(), san.prim_type, 0, 0, 0));
        }
        let mut bytes = Vec::with_capacity(san.indices.len() * 2);
        for v in san.indices {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        (san.prim_type, san.prim_count, san.min_index, san.max_index, bytes)
    } else {
        let mut src_u32 = Vec::with_capacity(index_count as usize);
        for c in raw.chunks_exact(4) {
            src_u32.push(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
        let san = sanitize_indices_u32(prim_type, &src_u32, min_allowed, max_allowed)?;
        if san.prim_count == 0 {
            return Some((std::ptr::null_mut(), san.prim_type, 0, 0, 0));
        }
        let mut bytes = Vec::with_capacity(san.indices.len() * 4);
        for v in san.indices {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        (san.prim_type, san.prim_count, san.min_index, san.max_index, bytes)
    };

    let _in = InGuardScope::enter();
    let mut new_ib: *mut IDirect3DIndexBuffer9 = std::ptr::null_mut();
    if failed(dev_create_index_buffer(
        dev,
        out_bytes_vec.len() as UINT,
        0,
        ib_format,
        D3DPOOL_MANAGED,
        &mut new_ib,
        std::ptr::null_mut(),
    )) || new_ib.is_null()
    {
        return None;
    }
    let mut dst_ptr: *mut c_void = std::ptr::null_mut();
    if failed(ib_lock(new_ib, 0, out_bytes_vec.len() as UINT, &mut dst_ptr, 0)) {
        com_release(new_ib);
        return None;
    }
    if dst_ptr.is_null() {
        let _ = ib_unlock(new_ib);
        com_release(new_ib);
        return None;
    }
    std::ptr::copy_nonoverlapping(out_bytes_vec.as_ptr(), dst_ptr as *mut u8, out_bytes_vec.len());
    if failed(ib_unlock(new_ib)) {
        com_release(new_ib);
        return None;
    }

    let bytes_len = out_bytes_vec.len();
    with_state_mut(|st| {
        if let Some(existing) = st.sanitized_ibs.get_mut(&key) {
            existing.last_used_frame = now_frame;
            com_release(new_ib);
            return Some((
                existing.ib,
                existing.prim_type,
                existing.prim_count,
                existing.min_index,
                existing.max_index,
            ));
        }
        // V59: True LRU eviction + 5-frame deferred COM retirement (fixes flickering roads/cars/horizon
        // caused by V57/V58 draining & releasing in-flight sanitized IBs on the same frame!).
        while (st.sanitized_ibs.len() >= MAX_SANITIZED_IB_ENTRIES
            || st.sanitized_ib_bytes_total.saturating_add(bytes_len) > MAX_SANITIZED_IB_TOTAL_BYTES)
            && !st.sanitized_ibs.is_empty()
        {
            let oldest_key = st
                .sanitized_ibs
                .iter()
                .min_by_key(|(_, e)| e.last_used_frame)
                .map(|(k, _)| *k);
            let Some(ok) = oldest_key else {
                break;
            };
            if let Some(evicted) = st.sanitized_ibs.remove(&ok) {
                st.sanitized_ib_bytes_total =
                    st.sanitized_ib_bytes_total.saturating_sub(evicted.bytes);
                defer_com_release(evicted.ib, now_frame, DEFAULT_RETIRE_DELAY_FRAMES);
            }
        }
        st.sanitized_ib_bytes_total += bytes_len;
        st.sanitized_ibs.insert(
            key,
            SanitizedIbEntry {
                ib: new_ib,
                prim_type: out_prim_type,
                prim_count: out_prim_count,
                min_index: out_min,
                max_index: out_max,
                bytes: bytes_len,
                last_used_frame: now_frame,
            },
        );
        Some((new_ib, out_prim_type, out_prim_count, out_min, out_max))
    })
}

#[derive(Clone, Copy, Debug)]
pub struct IndexedDrawPlan {
    pub skip: bool,
    pub prim_type: D3DPRIMITIVETYPE,
    pub base_vertex: INT,
    pub min_vertex: UINT,
    pub num_vertices: UINT,
    pub start_index: UINT,
    pub prim_count: UINT,
}

struct SavedStream {
    stream: UINT,
    vb: *mut IDirect3DVertexBuffer9,
    offset: UINT,
    stride: UINT,
}

#[inline]
unsafe fn resolve_bound_decl(
    dev: *mut IDirect3DDevice9,
) -> (*mut IDirect3DVertexDeclaration9, ComRef<IDirect3DVertexDeclaration9>) {
    if SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed) && SHADOW_DECL_KNOWN.load(Ordering::Acquire) {
        return (
            SHADOW_DECL_PTR.load(Ordering::Relaxed) as *mut IDirect3DVertexDeclaration9,
            ComRef::null(),
        );
    }
    let mut r: ComRef<IDirect3DVertexDeclaration9> = ComRef::null();
    if succeeded(dev_get_vertex_declaration(dev, r.out_ptr())) {
        let p = r.as_ptr();
        SHADOW_DECL_PTR.store(p as usize, Ordering::Relaxed);
        SHADOW_DECL_KNOWN.store(true, Ordering::Release);
        (p, r)
    } else {
        (std::ptr::null_mut(), ComRef::null())
    }
}

#[inline]
unsafe fn resolve_bound_ib(
    dev: *mut IDirect3DDevice9,
) -> (*mut IDirect3DIndexBuffer9, ComRef<IDirect3DIndexBuffer9>) {
    if SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed) && SHADOW_IB_KNOWN.load(Ordering::Acquire) {
        return (
            SHADOW_IB_PTR.load(Ordering::Relaxed) as *mut IDirect3DIndexBuffer9,
            ComRef::null(),
        );
    }
    let mut r: ComRef<IDirect3DIndexBuffer9> = ComRef::null();
    if succeeded(dev_get_indices(dev, r.out_ptr())) {
        let p = r.as_ptr();
        SHADOW_IB_PTR.store(p as usize, Ordering::Relaxed);
        SHADOW_IB_KNOWN.store(true, Ordering::Release);
        (p, r)
    } else {
        (std::ptr::null_mut(), ComRef::null())
    }
}

#[cfg(test)]
mod ib_ownership_tests {
    use super::*;

    #[test]
    fn index_read_unlocks_successful_lock_and_rejects_unlock_error() {
        #[repr(C)]
        struct FakeBuffer {
            vtable: *const *mut c_void,
            data: [u8; 4],
            null_data: bool,
            unlock_fails: bool,
            unlocks: u32,
        }
        extern "system" fn lock(this: *mut c_void, _: UINT, _: UINT, out: *mut *mut c_void, _: DWORD) -> HRESULT {
            let buffer = unsafe { &mut *this.cast::<FakeBuffer>() };
            unsafe { *out = if buffer.null_data { std::ptr::null_mut() } else { buffer.data.as_mut_ptr().cast() }; }
            0
        }
        extern "system" fn unlock(this: *mut c_void) -> HRESULT {
            let buffer = unsafe { &mut *this.cast::<FakeBuffer>() };
            buffer.unlocks += 1;
            if buffer.unlock_fails { -1 } else { 0 }
        }
        let mut vtable = [std::ptr::null_mut::<c_void>(); 13];
        vtable[11] = lock as *mut c_void;
        vtable[12] = unlock as *mut c_void;
        let mut buffer = FakeBuffer { vtable: vtable.as_ptr(), data: [1, 2, 3, 4], null_data: true, unlock_fails: false, unlocks: 0 };
        let ptr = (&raw mut buffer).cast::<IDirect3DIndexBuffer9>();
        assert!(unsafe { read_ib_slice_bytes(ptr, 4, 0, D3DPOOL_MANAGED, 0, 4) }.is_none());
        assert_eq!(buffer.unlocks, 1);
        buffer.null_data = false;
        buffer.unlock_fails = true;
        assert!(unsafe { read_ib_slice_bytes(ptr, 4, 0, D3DPOOL_MANAGED, 0, 4) }.is_none());
        assert_eq!(buffer.unlocks, 2);
        buffer.unlock_fails = false;
        assert_eq!(unsafe { read_ib_slice_bytes(ptr, 4, 0, D3DPOOL_MANAGED, 0, 4) }, Some(vec![1, 2, 3, 4]));
        assert_eq!(buffer.unlocks, 3);
    }

    #[test]
    fn resolves_current_binding_and_holds_a_com_reference() {
        #[repr(C)]
        struct Buffer { vtable: *const *mut c_void, refs: u32 }
        #[repr(C)]
        struct Device { vtable: *const *mut c_void, bound: *mut Buffer, gets: u32 }
        extern "system" fn release(this: *mut c_void) -> u32 {
            let buffer = unsafe { &mut *this.cast::<Buffer>() };
            buffer.refs -= 1;
            buffer.refs
        }
        extern "system" fn get_indices(this: *mut c_void, out: *mut *mut IDirect3DIndexBuffer9) -> HRESULT {
            unsafe {
                let device = &mut *this.cast::<Device>();
                device.gets += 1;
                (*device.bound).refs += 1;
                *out = device.bound.cast();
            }
            0
        }
        let mut buffer_vtable = [std::ptr::null_mut::<c_void>(); 3];
        buffer_vtable[2] = release as *mut c_void;
        let mut device_vtable = [std::ptr::null_mut::<c_void>(); 106];
        device_vtable[105] = get_indices as *mut c_void;
        let mut first = Buffer { vtable: buffer_vtable.as_ptr(), refs: 1 };
        let mut second = Buffer { vtable: buffer_vtable.as_ptr(), refs: 1 };
        let second_ptr = &raw mut second;
        let mut device = Device { vtable: device_vtable.as_ptr(), bound: &raw mut first, gets: 0 };
        let dev = (&raw mut device).cast::<IDirect3DDevice9>();
        let (bound, hold) = unsafe { resolve_bound_ib(dev) };
        assert_eq!(bound, (&raw mut first).cast::<IDirect3DIndexBuffer9>());
        drop(hold);
        assert_eq!(first.refs, 1);
        device.bound = second_ptr;
        let (bound, hold) = unsafe { resolve_bound_ib(dev) };
        assert_eq!(device.gets, 2);
        assert_eq!(bound, second_ptr.cast::<IDirect3DIndexBuffer9>());
        assert_eq!(second.refs, 2);
        unsafe { com_release(second_ptr) };
        assert_eq!(second.refs, 1);
        drop(hold);
        assert_eq!(second.refs, 0);
    }
}

#[inline]
unsafe fn resolve_bound_tci0(dev: *mut IDirect3DDevice9) -> u8 {
    if SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed) && SHADOW_TCI0_KNOWN.load(Ordering::Acquire) {
        return (SHADOW_TCI0_VAL.load(Ordering::Relaxed) & 7) as u8;
    }
    let mut tci_raw = 0u32;
    if succeeded(dev_get_texture_stage_state(
        dev,
        0,
        D3DTSS_TEXCOORDINDEX,
        &mut tci_raw,
    )) {
        let v = tci_raw & 7;
        SHADOW_TCI0_VAL.store(v, Ordering::Relaxed);
        SHADOW_TCI0_KNOWN.store(true, Ordering::Release);
        v as u8
    } else {
        0
    }
}

#[inline]
unsafe fn resolve_bound_stream(
    dev: *mut IDirect3DDevice9,
    s: usize,
) -> (*mut IDirect3DVertexBuffer9, u32, u32, ComRef<IDirect3DVertexBuffer9>) {
    if s < 16
        && SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed)
        && SHADOW_STREAM_KNOWN[s].load(Ordering::Acquire)
    {
        return (
            SHADOW_STREAM_VB[s].load(Ordering::Relaxed) as *mut IDirect3DVertexBuffer9,
            SHADOW_STREAM_OFF[s].load(Ordering::Relaxed),
            SHADOW_STREAM_STRIDE[s].load(Ordering::Relaxed),
            ComRef::null(),
        );
    }
    let mut r: ComRef<IDirect3DVertexBuffer9> = ComRef::null();
    let (mut off, mut stride) = (0u32, 0u32);
    if succeeded(dev_get_stream_source(dev, s as UINT, r.out_ptr(), &mut off, &mut stride)) {
        let p = r.as_ptr();
        if s < 16 {
            SHADOW_STREAM_VB[s].store(p as usize, Ordering::Relaxed);
            SHADOW_STREAM_OFF[s].store(off, Ordering::Relaxed);
            SHADOW_STREAM_STRIDE[s].store(stride, Ordering::Relaxed);
            SHADOW_STREAM_KNOWN[s].store(true, Ordering::Release);
        }
        (p, off, stride, r)
    } else {
        (std::ptr::null_mut(), 0, 0, ComRef::null())
    }
}

/// RAII scope that restores any temporarily swapped `VertexDeclaration`, `StreamSource`,
/// or `Indices` immediately after the draw call returns.
pub struct VertexRangeGuard {
    dev: *mut IDirect3DDevice9,
    saved_decl: *mut IDirect3DVertexDeclaration9,
    saved_ib: *mut IDirect3DIndexBuffer9,
    saved_streams: [Option<SavedStream>; 4],
    saved_stream_count: usize,
}

impl VertexRangeGuard {
    #[inline]
    fn noop() -> Self {
        Self {
            dev: std::ptr::null_mut(),
            saved_decl: std::ptr::null_mut(),
            saved_ib: std::ptr::null_mut(),
            saved_streams: [None, None, None, None],
            saved_stream_count: 0,
        }
    }

    unsafe fn push_saved_stream(
        &mut self,
        stream: UINT,
        vb: *mut IDirect3DVertexBuffer9,
        offset: UINT,
        stride: UINT,
    ) {
        if self.saved_stream_count < self.saved_streams.len() {
            com_add_ref(vb);
            self.saved_streams[self.saved_stream_count] = Some(SavedStream {
                stream,
                vb,
                offset,
                stride,
            });
            self.saved_stream_count += 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn prepare_indexed(
        dev: *mut IDirect3DDevice9,
        active_world: bool,
        ps: u64,
        vs: u64,
        prim_type: D3DPRIMITIVETYPE,
        base_vertex: INT,
        min_vertex: UINT,
        num_vertices: UINT,
        start_index: UINT,
        prim_count: UINT,
    ) -> (Self, IndexedDrawPlan) {
        let mut plan = IndexedDrawPlan {
            skip: false,
            prim_type,
            base_vertex,
            min_vertex,
            num_vertices,
            start_index,
            prim_count,
        };
        if !active_world || !ENABLED.load(Ordering::Relaxed) || prim_count == 0 {
            return (Self::noop(), plan);
        }
        let Some(index_count) = primitive_index_count(prim_type, prim_count) else {
            return (Self::noop(), plan);
        };
        if index_count == 0 {
            return (Self::noop(), plan);
        }

        let (decl_ptr, _decl_guard) = resolve_bound_decl(dev);
        if decl_ptr.is_null() {
            return (Self::noop(), plan);
        }
        let texcoord_index = resolve_bound_tci0(dev);
        let (ib_ptr, _ib_guard) = resolve_bound_ib(dev);
        if ib_ptr.is_null() {
            return (Self::noop(), plan);
        }

        // V59 Option A: Ultra-fast TLS `FAST_PASS_CACHE` probe (zero `Get*`, zero Vec clone!)
        let mut fast_key_opt: Option<FastPassKey> = None;
        let fast_gen = FAST_PASS_GEN.load(Ordering::Relaxed);
        if SHADOW_HOOKS_ACTIVE.load(Ordering::Relaxed)
            && SHADOW_STREAM_KNOWN[0].load(Ordering::Acquire)
        {
            let vb0_ptr = SHADOW_STREAM_VB[0].load(Ordering::Relaxed);
            let vb0_off = SHADOW_STREAM_OFF[0].load(Ordering::Relaxed);
            let vb0_stride = SHADOW_STREAM_STRIDE[0].load(Ordering::Relaxed);
            let s1_known = SHADOW_STREAM_KNOWN[1].load(Ordering::Acquire);
            let vb1_ptr = if s1_known {
                SHADOW_STREAM_VB[1].load(Ordering::Relaxed)
            } else {
                0
            };
            let vb1_off = if s1_known {
                SHADOW_STREAM_OFF[1].load(Ordering::Relaxed)
            } else {
                0
            };
            let vb1_stride = if s1_known {
                SHADOW_STREAM_STRIDE[1].load(Ordering::Relaxed)
            } else {
                0
            };
            let quick_versions = {
                let guard = STATE.read();
                guard.as_ref().and_then(|st| {
                    let decl_entry = st.decls.iter().find(|e| e.decl == decl_ptr)?;
                    let mask = active_checked_stream_mask(&decl_entry.elements, texcoord_index);
                    if mask == 0 || (mask & !0b11) != 0 {
                        return None;
                    }
                    if (mask & 2) != 0 && !s1_known {
                        return None;
                    }
                    let ib_ver = st.ib_meta.get(&(ib_ptr as usize))?.version;
                    let vb0_ver = if (mask & 1) != 0 {
                        st.vb_meta.get(&vb0_ptr)?.version
                    } else {
                        0
                    };
                    let vb1_ver = if (mask & 2) != 0 {
                        if vb1_ptr != 0 {
                            st.vb_meta.get(&vb1_ptr)?.version
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    Some((ib_ver, vb0_ver, vb1_ver))
                })
            };
            if let Some((ib_ver, vb0_ver, vb1_ver)) = quick_versions {
                let fp_key = FastPassKey {
                    decl: decl_ptr as usize,
                    tci0: texcoord_index,
                    ib: ib_ptr as usize,
                    ib_ver,
                    vb0: vb0_ptr,
                    vb0_off,
                    vb0_stride,
                    vb0_ver,
                    vb1: vb1_ptr,
                    vb1_off,
                    vb1_stride,
                    vb1_ver,
                    prim_type,
                    base_vertex,
                    min_vertex,
                    num_vertices,
                    start_index,
                    prim_count,
                };
                if FAST_PASS_CACHE.with(|c| c.borrow().lookup(&fp_key, fast_gen)) {
                    STAT_CHECKED.fetch_add(1, Ordering::Relaxed);
                    STAT_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                    STAT_FAST_PASS.fetch_add(1, Ordering::Relaxed);
                    return (Self::noop(), plan);
                }
                fast_key_opt = Some(fp_key);
            }
        }

        let Some(elements) = lookup_or_cache_decl(decl_ptr) else {
            return (Self::noop(), plan);
        };
        let stream_mask = active_checked_stream_mask(&elements, texcoord_index);
        if stream_mask == 0 {
            return (Self::noop(), plan);
        }

        let Some((ib_size, ib_format, ib_usage, ib_pool, ib_version, global_mm)) =
            lookup_ib_meta_copy(ib_ptr)
        else {
            return (Self::noop(), plan);
        };

        // V60.1: Enforce strict IB byte-size bounds so `DrawIndexedPrimitive` can never read
        // past the end of the bound index buffer (protects DXVK-Remix `buildBLAS` reads).
        let ib_elem_bytes: u32 = if ib_format == D3DFMT_INDEX16 {
            2
        } else if ib_format == D3DFMT_INDEX32 {
            4
        } else {
            0
        };
        let mut ib_clamped = false;
        let mut effective_index_count = index_count;
        if ib_elem_bytes != 0 {
            let safe_prims =
                clamp_indexed_primitives_to_ib(prim_type, start_index, prim_count, ib_size, ib_elem_bytes);
            if safe_prims == 0 {
                plan.skip = true;
                STAT_SKIPPED_EMPTY.fetch_add(1, Ordering::Relaxed);
                return (Self::noop(), plan);
            }
            if safe_prims < prim_count {
                plan.prim_count = safe_prims;
                ib_clamped = true;
                effective_index_count = primitive_index_count(prim_type, safe_prims).unwrap_or(0);
            }
        }

        let mut streams = [BoundStreamInfo::default(); 16];
        let mut stream_vb_ptrs: [*mut IDirect3DVertexBuffer9; 16] = [std::ptr::null_mut(); 16];
        let mut _stream_vb_guards: [ComRef<IDirect3DVertexBuffer9>; 16] = Default::default();
        let mut stream_metas: [Option<VbMeta>; 16] = [None; 16];
        for s in 0..16usize {
            if (stream_mask & (1u16 << s)) == 0 {
                continue;
            }
            let (vb_p, off, stride, vb_g) = resolve_bound_stream(dev, s);
            _stream_vb_guards[s] = vb_g;
            stream_vb_ptrs[s] = vb_p;
            if !vb_p.is_null() {
                if let Some(meta) = lookup_vb_meta(vb_p) {
                    streams[s] = BoundStreamInfo {
                        bound: true,
                        vb_size: meta.size,
                        offset: off,
                        stride,
                    };
                    stream_metas[s] = Some(meta);
                }
            }
        }

        if fast_key_opt.is_none() && (stream_mask & !0b11) == 0 {
            let vb0_ver = stream_metas[0].map_or(0, |m| m.version);
            let vb1_ver = stream_metas[1].map_or(0, |m| m.version);
            fast_key_opt = Some(FastPassKey {
                decl: decl_ptr as usize,
                tci0: texcoord_index,
                ib: ib_ptr as usize,
                ib_ver: ib_version,
                vb0: stream_vb_ptrs[0] as usize,
                vb0_off: streams[0].offset,
                vb0_stride: streams[0].stride,
                vb0_ver,
                vb1: stream_vb_ptrs[1] as usize,
                vb1_off: streams[1].offset,
                vb1_stride: streams[1].stride,
                vb1_ver,
                prim_type,
                base_vertex,
                min_vertex,
                num_vertices,
                start_index,
                prim_count,
            });
        }

        STAT_CHECKED.fetch_add(1, Ordering::Relaxed);

        let max_v_for_decl_range = max_valid_vertex_index(&elements, texcoord_index, &streams, false);

        // Fast path: if the whole IB's observed (global_min, global_max) passes, every slice passes!
        if let Some((g_min, g_max)) = global_mm {
            let first_v = (base_vertex as i64) + (g_min as i64);
            let vc = g_max.saturating_sub(g_min).saturating_add(1);
            if matches!(
                check_remix_v2_vertex_range(&elements, texcoord_index, &streams, first_v, vc),
                VertexRangeCheck::Pass
            ) {
                let mut decl_range_modified = false;
                if let Some(max_v) = max_v_for_decl_range {
                    let (smin, snum, mod_flag) = sanitize_declared_vertex_range(
                        base_vertex,
                        plan.min_vertex,
                        plan.num_vertices,
                        max_v,
                        Some((g_min, g_max)),
                    );
                    if mod_flag {
                        plan.min_vertex = smin;
                        plan.num_vertices = snum;
                        decl_range_modified = true;
                    }
                }
                if !ib_clamped && !decl_range_modified {
                    if let Some(fp_key) = fast_key_opt {
                        FAST_PASS_CACHE.with(|c| c.borrow_mut().insert(fp_key, fast_gen));
                    }
                }
                STAT_FAST_PASS.fetch_add(1, Ordering::Relaxed);
                return (Self::noop(), plan);
            }
        }

        // Slow path: scan exact draw slice [start_index .. start_index + effective_index_count).
        let exact_mm = scan_ib_slice_minmax(
            ib_ptr,
            ib_size,
            ib_format,
            ib_usage,
            ib_pool,
            ib_version,
            start_index,
            effective_index_count,
        );
        let (slice_min, slice_max, have_exact) = match exact_mm {
            Some((mn, mx)) => (mn, mx, true),
            None => {
                // Fallback estimate when IB is unreadable (e.g. dynamic IB before first observed lock).
                let est_max = min_vertex.saturating_add(num_vertices.saturating_sub(1));
                (min_vertex, est_max, false)
            }
        };
        let first_v = (base_vertex as i64) + (slice_min as i64);
        let vc = slice_max.saturating_sub(slice_min).saturating_add(1);
        let check = check_remix_v2_vertex_range(&elements, texcoord_index, &streams, first_v, vc);
        let VertexRangeCheck::Fail {
            failing_streams_mask,
            color0_only,
            secondary_only,
            negative_first,
            first_failing_stream,
        } = check
        else {
            let mut decl_range_modified = false;
            if let Some(max_v) = max_v_for_decl_range {
                let (smin, snum, mod_flag) = sanitize_declared_vertex_range(
                    base_vertex,
                    plan.min_vertex,
                    plan.num_vertices,
                    max_v,
                    if have_exact {
                        Some((slice_min, slice_max))
                    } else {
                        None
                    },
                );
                if mod_flag {
                    plan.min_vertex = smin;
                    plan.num_vertices = snum;
                    decl_range_modified = true;
                }
            }
            if !ib_clamped && !decl_range_modified {
                if let Some(fp_key) = fast_key_opt {
                    FAST_PASS_CACHE.with(|c| c.borrow_mut().insert(fp_key, fast_gen));
                }
            }
            STAT_SLICE_PASS.fetch_add(1, Ordering::Relaxed);
            return (Self::noop(), plan);
        };

        // Log first N distinct failure signatures for telemetry.
        with_state_mut(|st| {
            let sig = (ps, vs, prim_type, failing_streams_mask);
            if st.logged_samples.len() < MAX_LOGGED_SAMPLES && st.logged_samples.insert(sig) {
                log_msg!(
                    "[V57-VERTEX-RANGE-SAMPLE] ps={:016X} vs={:016X} pt={} base={} min={} verts={} start={} prim={} slice={}..{} exact={} failMask={:#06X} colorOnly={} secOnly={} neg={} s0=({}/{}/{}) s1=({}/{}/{}) s2=({}/{}/{})\n",
                    ps, vs, prim_type, base_vertex, min_vertex, num_vertices, start_index, prim_count,
                    slice_min, slice_max, have_exact as i32, failing_streams_mask,
                    color0_only as i32, secondary_only as i32, negative_first as i32,
                    streams[0].vb_size, streams[0].offset, streams[0].stride,
                    streams[1].vb_size, streams[1].offset, streams[1].stride,
                    streams[2].vb_size, streams[2].offset, streams[2].stride
                );
            }
        });

        let mut guard = Self::noop();
        guard.dev = dev;

        // Fix 1: Failing ONLY on COLOR0 (Remix ignores vertex color via ignoreAllVertexColorBakedLighting).
        if color0_only {
            if let Some(stripped) = get_or_create_stripped_color0_decl(dev, decl_ptr) {
                if succeeded(dev_set_vertex_declaration(dev, stripped)) {
                    com_add_ref(decl_ptr);
                    guard.saved_decl = decl_ptr;
                    STAT_FIXED_COLOR_DECL.fetch_add(1, Ordering::Relaxed);
                    return (guard, plan);
                }
            }
        }

        // Fix 2: Stream 0 passes and ONLY secondary stream(s) > 0 are short -> zero-pad shadow VB(s).
        if secondary_only && have_exact {
            let mut stripped_color = false;
            let mut all_secondary_fixed = true;
            // First strip COLOR0 if present on a failing secondary stream so we never clone a color-only stream.
            if let Some(stripped) = get_or_create_stripped_color0_decl(dev, decl_ptr) {
                let mut tmp_streams = streams;
                // Re-check whether stripping COLOR0 alone reduces failing streams.
                let color_stripped_elems: Vec<CheckedDeclElement> = elements
                    .iter()
                    .copied()
                    .filter(|e| !(e.usage == crate::ffi::d3d9::D3DDECLUSAGE_COLOR && e.usage_index == 0))
                    .collect();
                if matches!(
                    check_remix_v2_vertex_range(
                        &color_stripped_elems,
                        texcoord_index,
                        &tmp_streams,
                        first_v,
                        vc
                    ),
                    VertexRangeCheck::Pass
                ) {
                    if succeeded(dev_set_vertex_declaration(dev, stripped)) {
                        com_add_ref(decl_ptr);
                        guard.saved_decl = decl_ptr;
                        STAT_FIXED_COLOR_DECL.fetch_add(1, Ordering::Relaxed);
                        return (guard, plan);
                    }
                }
                let _ = &mut tmp_streams;
            }

            let mut patched_streams = streams;
            for s in 1..16usize {
                if (failing_streams_mask & (1u16 << s)) == 0 {
                    continue;
                }
                let Some(meta) = stream_metas[s] else {
                    all_secondary_fixed = false;
                    break;
                };
                let Some(req_bytes) = required_stream_bytes_for_range(
                    &elements,
                    texcoord_index,
                    s as u8,
                    streams[s],
                    first_v,
                    vc,
                    stripped_color,
                ) else {
                    all_secondary_fixed = false;
                    break;
                };
                if req_bytes <= streams[s].vb_size {
                    continue;
                }
                let Some(padded_vb) = get_or_create_padded_vb(dev, stream_vb_ptrs[s], meta, req_bytes)
                else {
                    all_secondary_fixed = false;
                    break;
                };
                if succeeded(dev_set_stream_source(
                    dev,
                    s as UINT,
                    padded_vb,
                    streams[s].offset,
                    streams[s].stride,
                )) {
                    guard.push_saved_stream(
                        s as UINT,
                        stream_vb_ptrs[s],
                        streams[s].offset,
                        streams[s].stride,
                    );
                    patched_streams[s].vb_size = req_bytes;
                } else {
                    all_secondary_fixed = false;
                    break;
                }
            }
            if all_secondary_fixed
                && matches!(
                    check_remix_v2_vertex_range(
                        &elements,
                        texcoord_index,
                        &patched_streams,
                        first_v,
                        vc
                    ),
                    VertexRangeCheck::Pass
                )
            {
                STAT_FIXED_SHORT_STREAM.fetch_add(1, Ordering::Relaxed);
                return (guard, plan);
            }
            // Roll back partial secondary swaps before trying Fix 3.
            drop(guard);
            guard = Self::noop();
            guard.dev = dev;
            let _ = &mut stripped_color;
        }

        // Fix 3: Out-of-range IB indices, negative BaseVertexIndex + minIndex, or short Stream 0.
        // Combine with COLOR0 stripping if COLOR0 is bound on an even shorter stream.
        let mut ignore_color0 = false;
        let max_v_with_color = max_valid_vertex_index(&elements, texcoord_index, &streams, false);
        let max_v_no_color = max_valid_vertex_index(&elements, texcoord_index, &streams, true);
        let effective_max_v = match (max_v_with_color, max_v_no_color) {
            (Some(a), Some(b)) if b > a => {
                if let Some(stripped) = get_or_create_stripped_color0_decl(dev, decl_ptr) {
                    if succeeded(dev_set_vertex_declaration(dev, stripped)) {
                        com_add_ref(decl_ptr);
                        guard.saved_decl = decl_ptr;
                        ignore_color0 = true;
                        Some(b)
                    } else {
                        Some(a)
                    }
                } else {
                    Some(a)
                }
            }
            (None, Some(b)) => {
                if let Some(stripped) = get_or_create_stripped_color0_decl(dev, decl_ptr) {
                    if succeeded(dev_set_vertex_declaration(dev, stripped)) {
                        com_add_ref(decl_ptr);
                        guard.saved_decl = decl_ptr;
                        ignore_color0 = true;
                        Some(b)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            (a, _) => a,
        };
        let _ = (ignore_color0, first_failing_stream);

        if let Some(max_v) = effective_max_v {
            let min_allowed_idx = (-(base_vertex as i64)).max(0);
            let max_allowed_idx = max_v.saturating_sub(base_vertex as i64);
            if let Some((san_ib, san_pt, san_prims, san_min, san_max)) = get_or_create_sanitized_ib(
                dev,
                ib_ptr,
                ib_size,
                ib_format,
                ib_usage,
                ib_pool,
                ib_version,
                prim_type,
                start_index,
                plan.prim_count,
                min_allowed_idx,
                max_allowed_idx,
            ) {
                if san_prims == 0 || san_ib.is_null() {
                    plan.skip = true;
                    STAT_SKIPPED_EMPTY.fetch_add(1, Ordering::Relaxed);
                    return (guard, plan);
                }
                if succeeded(dev_set_indices(dev, san_ib)) {
                    com_add_ref(ib_ptr);
                    guard.saved_ib = ib_ptr;
                    plan.prim_type = san_pt;
                    plan.min_vertex = san_min;
                    plan.num_vertices = san_max.saturating_sub(san_min).saturating_add(1);
                    plan.start_index = 0;
                    plan.prim_count = san_prims;
                    STAT_FIXED_INDEX_BUF.fetch_add(1, Ordering::Relaxed);
                    return (guard, plan);
                }
            }
        }

        STAT_UNFIXABLE.fetch_add(1, Ordering::Relaxed);
        (guard, plan)
    }

    pub unsafe fn prepare_non_indexed(
        dev: *mut IDirect3DDevice9,
        active_world: bool,
        ps: u64,
        vs: u64,
        prim_type: D3DPRIMITIVETYPE,
        start_vertex: UINT,
        prim_count: UINT,
    ) -> (Self, UINT) {
        if !active_world || !ENABLED.load(Ordering::Relaxed) || prim_count == 0 {
            return (Self::noop(), prim_count);
        }
        let Some(vertex_count) = primitive_index_count(prim_type, prim_count) else {
            return (Self::noop(), prim_count);
        };
        if vertex_count == 0 {
            return (Self::noop(), prim_count);
        }

        let (decl_ptr, _decl_guard) = resolve_bound_decl(dev);
        if decl_ptr.is_null() {
            return (Self::noop(), prim_count);
        }
        let Some(elements) = lookup_or_cache_decl(decl_ptr) else {
            return (Self::noop(), prim_count);
        };
        let texcoord_index = resolve_bound_tci0(dev);
        let stream_mask = active_checked_stream_mask(&elements, texcoord_index);
        if stream_mask == 0 {
            return (Self::noop(), prim_count);
        }

        let mut streams = [BoundStreamInfo::default(); 16];
        let mut stream_vb_ptrs: [*mut IDirect3DVertexBuffer9; 16] = [std::ptr::null_mut(); 16];
        let mut _stream_vb_guards: [ComRef<IDirect3DVertexBuffer9>; 16] = Default::default();
        let mut stream_metas: [Option<VbMeta>; 16] = [None; 16];
        for s in 0..16usize {
            if (stream_mask & (1u16 << s)) == 0 {
                continue;
            }
            let (vb_p, off, stride, vb_g) = resolve_bound_stream(dev, s);
            _stream_vb_guards[s] = vb_g;
            stream_vb_ptrs[s] = vb_p;
            if !vb_p.is_null() {
                if let Some(meta) = lookup_vb_meta(vb_p) {
                    streams[s] = BoundStreamInfo {
                        bound: true,
                        vb_size: meta.size,
                        offset: off,
                        stride,
                    };
                    stream_metas[s] = Some(meta);
                }
            }
        }

        STAT_CHECKED.fetch_add(1, Ordering::Relaxed);
        let check = check_remix_v2_vertex_range(
            &elements,
            texcoord_index,
            &streams,
            start_vertex as i64,
            vertex_count,
        );
        let VertexRangeCheck::Fail {
            failing_streams_mask,
            color0_only,
            secondary_only,
            ..
        } = check
        else {
            STAT_FAST_PASS.fetch_add(1, Ordering::Relaxed);
            return (Self::noop(), prim_count);
        };

        with_state_mut(|st| {
            let sig = (ps, vs, prim_type | 0x8000_0000, failing_streams_mask);
            if st.logged_samples.len() < MAX_LOGGED_SAMPLES && st.logged_samples.insert(sig) {
                log_msg!(
                    "[V57-VERTEX-RANGE-SAMPLE] nonIndexed ps={:016X} vs={:016X} pt={} start={} prim={} failMask={:#06X} colorOnly={} secOnly={} s0=({}/{}/{}) s1=({}/{}/{})\n",
                    ps, vs, prim_type, start_vertex, prim_count, failing_streams_mask,
                    color0_only as i32, secondary_only as i32,
                    streams[0].vb_size, streams[0].offset, streams[0].stride,
                    streams[1].vb_size, streams[1].offset, streams[1].stride
                );
            }
        });

        let mut guard = Self::noop();
        guard.dev = dev;

        if color0_only {
            if let Some(stripped) = get_or_create_stripped_color0_decl(dev, decl_ptr) {
                if succeeded(dev_set_vertex_declaration(dev, stripped)) {
                    com_add_ref(decl_ptr);
                    guard.saved_decl = decl_ptr;
                    STAT_FIXED_COLOR_DECL.fetch_add(1, Ordering::Relaxed);
                    return (guard, prim_count);
                }
            }
        }

        if secondary_only {
            let mut patched_streams = streams;
            let mut ok_all = true;
            for s in 1..16usize {
                if (failing_streams_mask & (1u16 << s)) == 0 {
                    continue;
                }
                let Some(meta) = stream_metas[s] else {
                    ok_all = false;
                    break;
                };
                let Some(req) = required_stream_bytes_for_range(
                    &elements,
                    texcoord_index,
                    s as u8,
                    streams[s],
                    start_vertex as i64,
                    vertex_count,
                    false,
                ) else {
                    ok_all = false;
                    break;
                };
                let Some(padded_vb) = get_or_create_padded_vb(dev, stream_vb_ptrs[s], meta, req)
                else {
                    ok_all = false;
                    break;
                };
                if succeeded(dev_set_stream_source(
                    dev,
                    s as UINT,
                    padded_vb,
                    streams[s].offset,
                    streams[s].stride,
                )) {
                    guard.push_saved_stream(
                        s as UINT,
                        stream_vb_ptrs[s],
                        streams[s].offset,
                        streams[s].stride,
                    );
                    patched_streams[s].vb_size = req;
                } else {
                    ok_all = false;
                    break;
                }
            }
            if ok_all
                && matches!(
                    check_remix_v2_vertex_range(
                        &elements,
                        texcoord_index,
                        &patched_streams,
                        start_vertex as i64,
                        vertex_count
                    ),
                    VertexRangeCheck::Pass
                )
            {
                STAT_FIXED_SHORT_STREAM.fetch_add(1, Ordering::Relaxed);
                return (guard, prim_count);
            }
            drop(guard);
            guard = Self::noop();
            guard.dev = dev;
        }

        let max_v = max_valid_vertex_index(&elements, texcoord_index, &streams, false);
        let safe_prims = max_v.map_or(0, |mv| {
            max_valid_non_indexed_primitives(prim_type, start_vertex, prim_count, mv)
        });
        if safe_prims == 0 {
            STAT_SKIPPED_EMPTY.fetch_add(1, Ordering::Relaxed);
        } else {
            STAT_FIXED_NON_INDEXED.fetch_add(1, Ordering::Relaxed);
        }
        (guard, safe_prims)
    }
}

impl Drop for VertexRangeGuard {
    fn drop(&mut self) {
        if self.dev.is_null() {
            return;
        }
        unsafe {
            if !self.saved_ib.is_null() {
                let _ = dev_set_indices(self.dev, self.saved_ib);
                com_release(self.saved_ib);
                self.saved_ib = std::ptr::null_mut();
            }
            for i in 0..self.saved_stream_count {
                if let Some(s) = self.saved_streams[i].take() {
                    let _ = dev_set_stream_source(self.dev, s.stream, s.vb, s.offset, s.stride);
                    com_release(s.vb);
                }
            }
            self.saved_stream_count = 0;
            if !self.saved_decl.is_null() {
                let _ = dev_set_vertex_declaration(self.dev, self.saved_decl);
                com_release(self.saved_decl);
                self.saved_decl = std::ptr::null_mut();
            }
        }
    }
}
