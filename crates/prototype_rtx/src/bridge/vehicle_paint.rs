use crate::bridge::vehicle_pbr::queue_vehicle_pbr;
use crate::bridge::vram_guard::{defer_com_release, DEFAULT_RETIRE_DELAY_FRAMES};
use crate::ffi::d3d9::{
    com_add_ref, com_release, dev_create_texture, dev_get_pixel_shader_constant_f,
    dev_get_render_state, dev_get_texture, failed, res_get_type, succeeded, tex_get_level_count,
    tex_get_level_desc, tex_lock_rect, tex_unlock_rect, ComRef, D3DBLENDOP_ADD,
    D3DBLEND_INVSRCALPHA, D3DBLEND_SRCALPHA, D3DFMT_A8R8G8B8, D3DFMT_DXT1, D3DFMT_DXT3,
    D3DFMT_DXT5, D3DLOCKED_RECT, D3DLOCK_READONLY, D3DPOOL_MANAGED, D3DRS_ALPHABLENDENABLE,
    D3DRS_BLENDOP, D3DRS_DESTBLEND, D3DRS_SRCBLEND, D3DRTYPE_TEXTURE, D3DSURFACE_DESC, DWORD,
    IDirect3DBaseTexture9, IDirect3DDevice9, IDirect3DTexture9,
};
use crate::log_msg;
use crate::math::bc_image::decode_bc_image;
use crate::math::paint_bake::{bake_vehicle_base, PaintImage};
use crate::math::paint_cache_policy::{choose_paint_slot, PaintResidency};
use crate::math::texture_hash::long_texture_hash;
use crate::sync::SrwLock;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

#[inline]
pub fn bus_paint_fade(
    ps: u64,
    vs: u64,
    src: DWORD,
    dst: DWORD,
    op: DWORD,
    lod: f32,
    factor: &mut DWORD,
) -> bool {
    if ps != 0xAD1D_07A9_D5D1_4821
        || vs != 0xC542_56E3_77F1_8198
        || src != D3DBLEND_SRCALPHA
        || dst != D3DBLEND_INVSRCALPHA
        || op != D3DBLENDOP_ADD
        || !lod.is_finite()
        || !(0.0..=1.0).contains(&lod)
    {
        return false;
    }
    *factor = 0x00ff_ffff | (((lod * 255.0 + 0.5) as DWORD) << 24);
    true
}

#[inline]
pub fn baked_vehicle_paint_register(ps: u64, vs: u64) -> i32 {
    if (ps == 0x2DA4_5388_621A_67BD && vs == 0x80FB_470E_19F6_F433)
        || (ps == 0xD4D7_A6DA_D9C5_BAE3 && vs == 0x386A_28AD_FD93_9EF3)
    {
        return 35;
    }
    if (ps == 0x0A3F_5D80_DDEE_8315 && vs == 0xFE11_DE5C_0A4E_2D25)
        || (ps == 0xAD1D_07A9_D5D1_4821 && vs == 0xC542_56E3_77F1_8198)
    {
        return 47;
    }
    -1
}

unsafe fn read_source(
    t: *mut IDirect3DTexture9,
    image: &mut PaintImage,
    hash: &mut u64,
    decode: bool,
) -> bool {
    let mut d = D3DSURFACE_DESC::default();
    if failed(tex_get_level_desc(t, 0, &mut d))
        || d.pool != D3DPOOL_MANAGED
        || d.usage != 0
        || d.width == 0
        || d.height == 0
        || d.width > 1024
        || d.height > 1024
    {
        return false;
    }
    let bc: u32 = if d.format == D3DFMT_DXT1 {
        1
    } else if d.format == D3DFMT_DXT3 {
        2
    } else if d.format == D3DFMT_DXT5 {
        3
    } else {
        0
    };
    if bc == 0 {
        return false;
    }
    image.w = d.width;
    image.h = d.height;
    if decode {
        image.pixels.resize((d.width as usize) * (d.height as usize), 0);
    }
    let mut lock = D3DLOCKED_RECT::default();
    if failed(tex_lock_rect(t, 0, &mut lock, std::ptr::null(), D3DLOCK_READONLY)) {
        return false;
    }
    let bytes = if bc == 1 { 8u32 } else { 16u32 };
    let blocks = (d.width + 3) / 4;
    let row_bytes = (blocks * bytes) as usize;
    if lock.p_bits.is_null() || lock.pitch < row_bytes as i32 {
        tex_unlock_rect(t, 0);
        return false;
    }
    let block_rows = ((d.height + 3) / 4) as usize;
    let base = lock.p_bits as *const u8;
    let pitch = lock.pitch as usize;
    for by in 0..block_rows {
        let row = std::slice::from_raw_parts(base.add(by * pitch), row_bytes);
        for &b in row {
            *hash ^= b as u64;
            *hash = hash.wrapping_mul(1099511628211u64);
        }
    }
    if decode {
        let total = (block_rows - 1) * pitch + row_bytes;
        let data = std::slice::from_raw_parts(base, total);
        decode_bc_image(data, pitch, bc, image.w, image.h, &mut image.pixels);
    }
    succeeded(tex_unlock_rect(t, 0))
}

#[derive(Clone, Copy)]
struct Entry {
    source: [*mut IDirect3DTexture9; 3],
    result: *mut IDirect3DTexture9,
    width: u32,
    height: u32,
    bytes: u64,
    parameters: [f32; 4],
    hash: u64,
    generated_hash: u64,
    used: u32,
    checked: DWORD,
}

unsafe impl Send for Entry {}

impl Entry {
    const fn new() -> Self {
        Self {
            source: [std::ptr::null_mut(); 3],
            result: std::ptr::null_mut(),
            width: 0,
            height: 0,
            bytes: 0,
            parameters: [0.0; 4],
            hash: 0,
            generated_hash: 0,
            used: 0,
            checked: 0,
        }
    }

    unsafe fn clear(&mut self) {
        for p in &mut self.source {
            com_release(*p);
            *p = std::ptr::null_mut();
        }
        com_release(self.result);
        self.result = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
        self.bytes = 0;
    }

    unsafe fn release_sources_deferred(&mut self, frame: u32) {
        for p in &mut self.source {
            if !p.is_null() {
                defer_com_release(*p, frame, DEFAULT_RETIRE_DELAY_FRAMES);
                *p = std::ptr::null_mut();
            }
        }
    }

    unsafe fn clear_deferred(&mut self, frame: u32) {
        self.release_sources_deferred(frame);
        if !self.result.is_null() {
            defer_com_release(self.result, frame, DEFAULT_RETIRE_DELAY_FRAMES);
            self.result = std::ptr::null_mut();
        }
        self.width = 0;
        self.height = 0;
        self.bytes = 0;
    }
}

struct VehiclePaintState {
    cache: [Entry; 32],
    built_frame: u32,
    logs: u32,
    status: &'static str,
    hits: u32,
    budget_misses: u32,
    capacity_misses: u32,
    failures: u32,
    builds: u32,
    rejected_blend: u32,
    fade_draws: u32,
}

unsafe impl Send for VehiclePaintState {}

impl VehiclePaintState {
    const fn new() -> Self {
        Self {
            cache: [Entry::new(); 32],
            built_frame: u32::MAX,
            logs: 0,
            status: "none",
            hits: 0,
            budget_misses: 0,
            capacity_misses: 0,
            failures: 0,
            builds: 0,
            rejected_blend: 0,
            fade_draws: 0,
        }
    }
}

static STATE: SrwLock<VehiclePaintState> = SrwLock::new(VehiclePaintState::new());

pub fn vehicle_paint_status() -> &'static str {
    STATE.read().status
}

pub fn vehicle_paint_hashes(texture: *mut IDirect3DTexture9) -> Option<(u64, u64)> {
    if texture.is_null() {
        return None;
    }
    let state = STATE.read();
    for e in &state.cache {
        if e.result == texture {
            return Some((e.hash, e.generated_hash));
        }
    }
    None
}

pub fn report_vehicle_paint() {
    let mut state = STATE.write();
    if state.hits != 0
        || state.budget_misses != 0
        || state.capacity_misses != 0
        || state.failures != 0
        || state.builds != 0
        || state.rejected_blend != 0
        || state.fade_draws != 0
    {
        log_msg!(
            "[V24-PAINT-CACHE] hits={} built={} budgetMiss={} activeCapacityMiss={} failures={} rejectedBlend={} fadeDraws={}\n",
            state.hits,
            state.builds,
            state.budget_misses,
            state.capacity_misses,
            state.failures,
            state.rejected_blend,
            state.fade_draws
        );
    }
    state.hits = 0;
    state.budget_misses = 0;
    state.capacity_misses = 0;
    state.failures = 0;
    state.builds = 0;
    state.rejected_blend = 0;
    state.fade_draws = 0;
}

pub unsafe fn trim_stale_vehicle_paint(current_frame: u32, max_idle_frames: u32) -> u32 {
    let mut state = STATE.write();
    let mut freed = 0u32;
    for e in &mut state.cache {
        if !e.result.is_null()
            && crate::bridge::vram_guard::is_frame_age_stale(current_frame, e.used, max_idle_frames)
        {
            e.clear_deferred(current_frame);
            freed += 1;
        }
    }
    freed
}

pub fn vehicle_paint_vram_stats() -> (u32, u64) {
    let state = STATE.read();
    let mut count = 0u32;
    let mut bytes = 0u64;
    for e in &state.cache {
        if !e.result.is_null() {
            count += 1;
            bytes = bytes.saturating_add(e.bytes);
        }
    }
    (count, bytes)
}

pub fn reset_vehicle_paint() {
    let mut state = STATE.write();
    unsafe {
        for e in &mut state.cache {
            e.clear();
        }
    }
    state.built_frame = u32::MAX;
}

#[inline]
fn params_bits_eq(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0].to_bits() == b[0].to_bits()
        && a[1].to_bits() == b[1].to_bits()
        && a[2].to_bits() == b[2].to_bits()
        && a[3].to_bits() == b[3].to_bits()
}

pub unsafe fn prepare_vehicle_paint(
    dev: *mut IDirect3DDevice9,
    ps: u64,
    vs: u64,
    frame: u32,
    opacity_factor: Option<&mut DWORD>,
) -> *mut IDirect3DTexture9 {
    let mut state = STATE.write();
    state.status = "ineligible";
    let mut opacity_factor = opacity_factor;
    if let Some(ref mut of) = opacity_factor {
        **of = 0xffff_ffff;
    }
    let reg = baked_vehicle_paint_register(ps, vs);
    if reg < 0 {
        return std::ptr::null_mut();
    }
    let mut blend: DWORD = 0;
    if failed(dev_get_render_state(dev, D3DRS_ALPHABLENDENABLE, &mut blend)) {
        return std::ptr::null_mut();
    }
    if blend != 0 {
        let mut src: DWORD = 0;
        let mut dst: DWORD = 0;
        let mut op: DWORD = 0;
        let mut factor: DWORD = 0;
        let mut lod = [0.0f32; 4];
        let Some(ref mut of) = opacity_factor else {
            state.rejected_blend += 1;
            state.status = "unsupported-blend";
            return std::ptr::null_mut();
        };
        if failed(dev_get_render_state(dev, D3DRS_SRCBLEND, &mut src))
            || failed(dev_get_render_state(dev, D3DRS_DESTBLEND, &mut dst))
            || failed(dev_get_render_state(dev, D3DRS_BLENDOP, &mut op))
            || failed(dev_get_pixel_shader_constant_f(dev, 4, lod.as_mut_ptr(), 1))
            || !bus_paint_fade(ps, vs, src, dst, op, lod[0], &mut factor)
        {
            state.rejected_blend += 1;
            state.status = "unsupported-blend";
            return std::ptr::null_mut();
        }
        **of = factor;
        state.fade_draws += 1;
    }

    let mut paint = [0.0f32; 4];
    let mut stripe = [0.0f32; 4];
    if failed(dev_get_pixel_shader_constant_f(
        dev,
        reg as u32,
        paint.as_mut_ptr(),
        1,
    )) || failed(dev_get_pixel_shader_constant_f(
        dev,
        (reg - 2) as u32,
        stripe.as_mut_ptr(),
        1,
    )) {
        return std::ptr::null_mut();
    }
    for i in 0..3 {
        if !paint[i].is_finite() || !(0.0..=1.0).contains(&paint[i]) {
            return std::ptr::null_mut();
        }
    }
    if !stripe[0].is_finite() || stripe[0] < 0.0 || stripe[0] >= 1.0 {
        return std::ptr::null_mut();
    }
    let params = [paint[0], paint[1], paint[2], stripe[0]];

    let mut src: [ComRef<IDirect3DBaseTexture9>; 3] = [ComRef::null(), ComRef::null(), ComRef::null()];
    const SLOTS: [u32; 3] = [1, 2, 5];
    for i in 0..3 {
        if failed(dev_get_texture(dev, SLOTS[i], src[i].out_ptr()))
            || src[i].is_null()
            || res_get_type(src[i].as_ptr()) != D3DRTYPE_TEXTURE
        {
            return std::ptr::null_mut();
        }
    }
    let src_ptrs = [
        src[0].as_ptr() as *mut IDirect3DTexture9,
        src[1].as_ptr() as *mut IDirect3DTexture9,
        src[2].as_ptr() as *mut IDirect3DTexture9,
    ];

    let now = GetTickCount();
    let built_frame = state.built_frame;
    let mut found: Option<usize> = None;
    for i in 0..state.cache.len() {
        let e = &mut state.cache[i];
        if !e.result.is_null()
            && e.source[0] == src_ptrs[0]
            && e.source[1] == src_ptrs[1]
            && e.source[2] == src_ptrs[2]
            && params_bits_eq(&params, &e.parameters)
        {
            e.used = frame;
            found = Some(i);
            if now.wrapping_sub(e.checked) < 2000 || built_frame == frame {
                let res = e.result;
                state.hits += 1;
                state.status = "cached";
                return res;
            }
            break;
        }
    }

    let target_idx = if let Some(idx) = found {
        idx
    } else {
        let mut residency = [PaintResidency::default(); 32];
        for i in 0..state.cache.len() {
            residency[i] = PaintResidency {
                occupied: !state.cache[i].result.is_null(),
                last_use: state.cache[i].used,
            };
        }
        let slot = choose_paint_slot(&residency, frame);
        if slot < 0 {
            state.capacity_misses += 1;
            state.status = "active-capacity";
            return std::ptr::null_mut();
        }
        slot as usize
    };

    let on_failure = |state: &mut VehiclePaintState| -> *mut IDirect3DTexture9 {
        state.failures += 1;
        state.status = if found.is_some() {
            "retained-after-failure"
        } else {
            "read-or-upload-failed"
        };
        // A failed revalidation must not replace an existing painted material
        // with the raw mask/base for one frame. Retry after the next interval.
        if let Some(idx) = found {
            state.cache[idx].checked = now;
            return state.cache[idx].result;
        }
        std::ptr::null_mut()
    };

    // Bounded to one managed-memory decode/bake (or validation) per frame.
    // Never lock DEFAULT resources or a render target. No GetRenderTargetData.
    if state.built_frame == frame {
        state.budget_misses += 1;
        state.status = "frame-budget";
        return std::ptr::null_mut();
    }
    state.built_frame = frame;

    let mut inputs: [PaintImage; 3] = Default::default();
    let mut hash: u64 = 14695981039346656037u64;
    let read_sources =
        |inputs: &mut [PaintImage; 3], hash: &mut u64, decode: bool| -> bool {
            *hash = 14695981039346656037u64;
            for i in 0..3 {
                if !read_source(src_ptrs[i], &mut inputs[i], hash, decode) {
                    return false;
                }
            }
            true
        };
    if !read_sources(&mut inputs, &mut hash, found.is_none()) {
        return on_failure(&mut state);
    }
    if let Some(idx) = found {
        if state.cache[idx].hash == hash {
            state.cache[idx].checked = now;
            let res = state.cache[idx].result;
            state.hits += 1;
            state.status = "validated";
            return res;
        }
        if !read_sources(&mut inputs, &mut hash, true) {
            return on_failure(&mut state);
        }
    }

    let w = inputs[0].w.min(512);
    let h = inputs[0].h.min(512);
    // V59: Reuse existing slot texture in-place when dimensions match & slot is idle >= 5 frames,
    // eliminating `dev_create_texture` churn and mid-frame flickering of vehicle bodies.
    let existing = state.cache[target_idx];
    let reusing = !existing.result.is_null()
        && existing.width == w
        && existing.height == h
        && frame.wrapping_sub(existing.used) >= DEFAULT_RETIRE_DELAY_FRAMES;
    let mut created_result: ComRef<IDirect3DTexture9> = ComRef::null();
    let tex_ptr = if reusing {
        existing.result
    } else {
        if failed(dev_create_texture(
            dev,
            w,
            h,
            0,
            0,
            D3DFMT_A8R8G8B8,
            D3DPOOL_MANAGED,
            created_result.out_ptr(),
            std::ptr::null_mut(),
        )) || created_result.is_null()
        {
            return on_failure(&mut state);
        }
        created_result.as_ptr()
    };

    let on_upload_failure = |state: &mut VehiclePaintState| {
        if reusing {
            // Some mip levels may already have been overwritten.
            state.cache[target_idx].clear_deferred(frame);
        }
        on_failure(state)
    };

    let mut mip = Vec::new();
    let paint_rgb = [paint[0], paint[1], paint[2]];
    bake_vehicle_base(&inputs, w, h, &paint_rgb, stripe[0], &mut mip);
    let mip_bytes = std::slice::from_raw_parts(mip.as_ptr() as *const u8, mip.len() * 4);
    let generated_hash = long_texture_hash(mip_bytes);

    let mut mw = w;
    let mut mh = h;
    let levels = tex_get_level_count(tex_ptr);
    for level in 0..levels {
        let mut lock = D3DLOCKED_RECT::default();
        if failed(tex_lock_rect(
            tex_ptr,
            level,
            &mut lock,
            std::ptr::null(),
            0,
        )) {
            return on_upload_failure(&mut state);
        }
        if lock.p_bits.is_null() || lock.pitch < (mw * 4) as i32 {
            let _ = tex_unlock_rect(tex_ptr, level);
            return on_upload_failure(&mut state);
        }
        let dst_base = lock.p_bits as *mut u8;
        let pitch = lock.pitch as usize;
        for y in 0..mh {
            std::ptr::copy_nonoverlapping(
                mip.as_ptr().add((y as usize) * (mw as usize)) as *const u8,
                dst_base.add((y as usize) * pitch),
                (mw as usize) * 4,
            );
        }
        if failed(tex_unlock_rect(tex_ptr, level)) {
            return on_upload_failure(&mut state);
        }
        if mw == 1 && mh == 1 {
            break;
        }
        let nw = (mw / 2).max(1);
        let nh = (mh / 2).max(1);
        let mut next = vec![0u32; (nw as usize) * (nh as usize)];
        for y in 0..nh {
            for x in 0..nw {
                let mut pixel = 0xff00_0000u32;
                for shift in [0u32, 8, 16] {
                    let mut sum = 0u32;
                    for dy in 0..2u32 {
                        for dx in 0..2u32 {
                            let sy = (2 * y + dy).min(mh - 1);
                            let sx = (2 * x + dx).min(mw - 1);
                            sum += (mip[(sy * mw + sx) as usize] >> shift) & 255;
                        }
                    }
                    pixel |= ((sum + 2) / 4) << shift;
                }
                next[(y * nw + x) as usize] = pixel;
            }
        }
        mip = next;
        mw = nw;
        mh = nh;
    }

    queue_vehicle_pbr(generated_hash);
    let target = &mut state.cache[target_idx];
    if reusing {
        target.release_sources_deferred(frame);
    } else {
        target.clear_deferred(frame);
        target.result = tex_ptr;
        com_add_ref(target.result);
    }
    for i in 0..3 {
        target.source[i] = src_ptrs[i];
        com_add_ref(target.source[i]);
    }
    target.width = w;
    target.height = h;
    target.bytes = ((w as u64) * (h as u64) * 4 * 4) / 3;
    target.parameters = params;
    target.hash = hash;
    target.used = frame;
    target.checked = now;
    target.generated_hash = generated_hash;
    let out = target.result;
    state.builds += 1;
    state.status = "built";
    let logs = state.logs;
    state.logs += 1;
    if logs < 12 {
        log_msg!(
            "[V22-PAINT] baked ps={:016X} size={}x{} color={:.3},{:.3},{:.3}\n",
            ps,
            w,
            h,
            paint[0],
            paint[1],
            paint[2]
        );
    }
    out
}
