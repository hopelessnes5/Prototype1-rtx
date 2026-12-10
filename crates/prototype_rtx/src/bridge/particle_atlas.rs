use crate::bridge::vram_guard::{defer_com_release, DEFAULT_RETIRE_DELAY_FRAMES};
use crate::ffi::d3d9::{
    com_add_ref, com_release, dev_create_texture, failed, res_get_type, tex_get_level_count,
    tex_get_level_desc, tex_lock_rect, tex_unlock_rect, D3DFMT_DXT3, D3DFMT_DXT5,
    D3DLOCKED_RECT, D3DLOCK_READONLY, D3DPOOL_MANAGED, D3DRTYPE_TEXTURE, D3DSURFACE_DESC, E_FAIL,
    IDirect3DBaseTexture9, IDirect3DDevice9, IDirect3DTexture9,
};
use crate::log_msg;
use crate::math::particle_math::premultiply_particle_block;
use crate::sync::SrwLock;
use windows_sys::Win32::Foundation::RECT;

const MAX_BYTES: u32 = 48 * 1024 * 1024;
const MAX_ATLAS_ENTRIES: usize = 2;

#[derive(Clone, Copy)]
struct Entry {
    source: *mut IDirect3DTexture9,
    result: *mut IDirect3DTexture9,
    level: u32,
    row: u32,
    last_use: u32,
    bytes: u32,
    srgb: bool,
    failed: bool,
    ready: bool,
}

unsafe impl Send for Entry {}

impl Entry {
    const fn empty() -> Self {
        Self {
            source: std::ptr::null_mut(),
            result: std::ptr::null_mut(),
            level: 0,
            row: 0,
            last_use: 0,
            bytes: 0,
            srgb: false,
            failed: false,
            ready: false,
        }
    }

    unsafe fn clear(&mut self) {
        com_release(self.source);
        com_release(self.result);
        *self = Self::empty();
    }

    unsafe fn clear_deferred(&mut self, frame: u32) {
        if !self.source.is_null() {
            defer_com_release(self.source, frame, DEFAULT_RETIRE_DELAY_FRAMES);
        }
        if !self.result.is_null() {
            defer_com_release(self.result, frame, DEFAULT_RETIRE_DELAY_FRAMES);
        }
        *self = Self::empty();
    }
}

struct AtlasState {
    entries: [Entry; MAX_ATLAS_ENTRIES],
    worked_frame: u32,
}

impl AtlasState {
    const fn new() -> Self {
        Self {
            entries: [Entry::empty(); MAX_ATLAS_ENTRIES],
            worked_frame: u32::MAX,
        }
    }
}

static STATE: SrwLock<AtlasState> = SrwLock::new(AtlasState::new());

pub unsafe fn trim_stale_particle_atlases(current_frame: u32, max_idle_frames: u32) -> u32 {
    let mut state = STATE.write();
    let mut freed = 0u32;
    for e in &mut state.entries {
        if !e.source.is_null()
            && crate::bridge::vram_guard::is_frame_age_stale(current_frame, e.last_use, max_idle_frames)
        {
            e.clear_deferred(current_frame);
            freed += 1;
        }
    }
    freed
}

pub fn particle_atlas_vram_stats() -> (u32, u64) {
    let state = STATE.read();
    let mut count = 0u32;
    let mut bytes = 0u64;
    for e in &state.entries {
        if !e.result.is_null() {
            count += 1;
            bytes = bytes.saturating_add(e.bytes as u64);
        }
    }
    (count, bytes)
}

pub fn reset_particle_atlases() {
    let mut state = STATE.write();
    unsafe {
        for e in &mut state.entries {
            e.clear();
        }
    }
    state.worked_frame = u32::MAX;
}

pub unsafe fn prepare_premultiplied_atlas(
    dev: *mut IDirect3DDevice9,
    source: *mut IDirect3DBaseTexture9,
    frame: u32,
    srgb: bool,
) -> *mut IDirect3DTexture9 {
    if source.is_null() || res_get_type(source) != D3DRTYPE_TEXTURE {
        return std::ptr::null_mut();
    }
    let tex = source as *mut IDirect3DTexture9;
    let mut state = STATE.write();

    let mut found_idx: Option<usize> = None;
    for (i, e) in state.entries.iter().enumerate() {
        if e.source == tex && e.srgb == srgb {
            found_idx = Some(i);
            break;
        }
    }

    if found_idx.is_none() {
        let mut desc = D3DSURFACE_DESC::default();
        if failed(tex_get_level_desc(tex, 0, &mut desc))
            || desc.pool != D3DPOOL_MANAGED
            || desc.usage != 0
            || desc.width == 0
            || desc.height == 0
            || desc.width > 4096
            || desc.height > 4096
            || (desc.format != D3DFMT_DXT3 && desc.format != D3DFMT_DXT5)
        {
            return std::ptr::null_mut();
        }
        let mut bytes: u32 = 0;
        let levels = tex_get_level_count(tex);
        for i in 0..levels {
            let mut d = D3DSURFACE_DESC::default();
            if failed(tex_get_level_desc(tex, i, &mut d)) {
                return std::ptr::null_mut();
            }
            bytes += ((d.width + 3) / 4) * ((d.height + 3) / 4) * 16;
        }
        for e in &mut state.entries {
            if !e.source.is_null()
                && crate::bridge::vram_guard::is_frame_age_stale(frame, e.last_use, 601)
            {
                e.clear_deferred(frame);
            }
        }
        let mut used: u32 = 0;
        for (i, e) in state.entries.iter().enumerate() {
            used += e.bytes;
            if e.source.is_null() && found_idx.is_none() {
                found_idx = Some(i);
            }
        }
        let Some(idx) = found_idx else {
            return std::ptr::null_mut();
        };
        if bytes > MAX_BYTES.saturating_sub(used) {
            return std::ptr::null_mut();
        }
        let e = &mut state.entries[idx];
        e.source = tex;
        com_add_ref(tex);
        e.srgb = srgb;
        e.last_use = frame;
        let hr = dev_create_texture(
            dev,
            desc.width,
            desc.height,
            levels,
            0,
            desc.format,
            D3DPOOL_MANAGED,
            &mut e.result,
            std::ptr::null_mut(),
        );
        e.failed = failed(hr);
        if !e.failed {
            e.bytes = bytes;
        }
        log_msg!(
            "[V28-ATLAS] begin {}x{} levels={} bytes={} srgb={} hr={:08X}\n",
            desc.width,
            desc.height,
            levels,
            bytes,
            srgb as i32,
            hr as u32
        );
    }

    let idx = found_idx.unwrap();
    state.entries[idx].last_use = frame;
    if state.entries[idx].failed {
        return std::ptr::null_mut();
    }
    if state.entries[idx].ready {
        return state.entries[idx].result;
    }
    if state.worked_frame == frame {
        return std::ptr::null_mut();
    }
    state.worked_frame = frame;

    let e = &mut state.entries[idx];
    // One bounded chunk per frame across all atlas draws: <= 8K BC blocks (fast warmup, <0.4ms).
    // Only managed CPU memory is locked. No DEFAULT buffer or GPU readback.
    let mut d = D3DSURFACE_DESC::default();
    if failed(tex_get_level_desc(tex, e.level, &mut d)) {
        e.failed = true;
        return std::ptr::null_mut();
    }
    let cols = (d.width + 3) / 4;
    let rows = (d.height + 3) / 4;
    let end = rows.min(e.row + (8192u32 / cols).max(1));

    let mut locked_in = D3DLOCKED_RECT::default();
    let mut locked_out = D3DLOCKED_RECT::default();
    let mut hr = tex_lock_rect(tex, e.level, &mut locked_in, std::ptr::null(), D3DLOCK_READONLY);
    if failed(hr) {
        e.failed = true;
        return std::ptr::null_mut();
    }
    let rect = RECT {
        left: 0,
        top: (e.row * 4) as i32,
        right: d.width as i32,
        bottom: d.height.min(end * 4) as i32,
    };
    hr = tex_lock_rect(e.result, e.level, &mut locked_out, &rect, 0);
    if failed(hr) {
        tex_unlock_rect(tex, e.level);
        e.failed = true;
        return std::ptr::null_mut();
    }
    let min_pitch = (cols * 16) as i32;
    if locked_in.p_bits.is_null()
        || locked_out.p_bits.is_null()
        || locked_in.pitch < min_pitch
        || locked_out.pitch < min_pitch
    {
        hr = E_FAIL;
    } else {
        let bc = if d.format == D3DFMT_DXT3 { 2 } else { 3 };
        let in_base = locked_in.p_bits as *const u8;
        let out_base = locked_out.p_bits as *mut u8;
        let in_pitch = locked_in.pitch as usize;
        let out_pitch = locked_out.pitch as usize;
        for y in e.row..end {
            for x in 0..cols {
                let src_ptr = in_base.add((y as usize) * in_pitch + (x as usize) * 16);
                let dst_ptr = out_base.add(((y - e.row) as usize) * out_pitch + (x as usize) * 16);
                let src_slice = std::slice::from_raw_parts(src_ptr, 16);
                let dst_slice = std::slice::from_raw_parts_mut(dst_ptr, 16);
                premultiply_particle_block(src_slice, dst_slice, bc, srgb);
            }
        }
    }
    let a = tex_unlock_rect(tex, e.level);
    let b = tex_unlock_rect(e.result, e.level);
    if failed(hr) || failed(a) || failed(b) {
        e.failed = true;
        return std::ptr::null_mut();
    }
    e.row = end;
    if e.row == rows {
        e.row = 0;
        e.level += 1;
    }
    if e.level == tex_get_level_count(tex) {
        e.ready = true;
        log_msg!(
            "[V28-ATLAS] ready source={:p} premultiplied={:p} bytes={}\n",
            tex,
            e.result,
            e.bytes
        );
        return e.result;
    }
    std::ptr::null_mut()
}
