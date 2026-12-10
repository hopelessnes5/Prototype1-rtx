use crate::bridge::vram_guard::{
    defer_com_release, select_lru_evict_slot, DEFAULT_RETIRE_DELAY_FRAMES,
};
use crate::ffi::d3d9::{
    com_add_ref, com_release, dev_create_texture, dev_create_vertex_declaration,
    dev_create_vertex_shader, dev_get_pixel_shader, dev_get_pixel_shader_constant_f,
    dev_get_render_state, dev_get_sampler_state, dev_get_scissor_rect, dev_get_texture,
    dev_get_texture_stage_state, dev_get_transform, dev_get_vertex_declaration,
    dev_get_vertex_shader, dev_get_vertex_shader_constant_f, dev_set_pixel_shader,
    dev_set_render_state, dev_set_sampler_state, dev_set_scissor_rect, dev_set_texture,
    dev_set_texture_stage_state, dev_set_transform, dev_set_vertex_declaration,
    dev_set_vertex_shader, dev_set_vertex_shader_constant_f, failed, res_get_type, succeeded,
    tex_get_level_count, tex_get_level_desc, tex_lock_rect, tex_unlock_rect, vdecl_get_declaration,
    D3DBLENDOP_ADD, D3DBLEND_ONE, D3DBLEND_SRCALPHA, D3DDECLTYPE_FLOAT1, D3DDECLTYPE_FLOAT2,
    D3DDECLTYPE_FLOAT3, D3DDECLTYPE_FLOAT4, D3DDECLTYPE_UBYTE4N, D3DDECLUSAGE_COLOR,
    D3DDECLUSAGE_NORMAL, D3DDECLUSAGE_POSITION, D3DDECLUSAGE_TEXCOORD, D3DDECL_END, D3DFMT_A8,
    D3DFMT_A8B8G8R8, D3DFMT_A8R8G8B8, D3DFMT_DXT1, D3DFMT_DXT3, D3DFMT_DXT5, D3DFMT_X8R8G8B8,
    D3DLOCKED_RECT, D3DLOCK_READONLY, D3DMATRIX, D3DMCS_COLOR1, D3DPOOL_MANAGED,
    D3DRENDERSTATETYPE, D3DRS_ALPHABLENDENABLE, D3DRS_ALPHATESTENABLE, D3DRS_BLENDOP,
    D3DRS_COLORVERTEX, D3DRS_DEPTHBIAS, D3DRS_DESTBLEND, D3DRS_DIFFUSEMATERIALSOURCE,
    D3DRS_LIGHTING, D3DRS_SCISSORTESTENABLE, D3DRS_SRCBLEND, D3DRS_ZWRITEENABLE, D3DRTYPE_TEXTURE,
    D3DSAMPLERSTATETYPE, D3DSAMP_ADDRESSU, D3DSAMP_ADDRESSV, D3DSAMP_ADDRESSW, D3DSAMP_BORDERCOLOR,
    D3DSAMP_MAGFILTER, D3DSAMP_MAXANISOTROPY, D3DSAMP_MAXMIPLEVEL, D3DSAMP_MINFILTER,
    D3DSAMP_MIPFILTER, D3DSAMP_MIPMAPLODBIAS, D3DSAMP_SRGBTEXTURE, D3DSURFACE_DESC,
    D3DTADDRESS_WRAP, D3DTA_DIFFUSE, D3DTA_TEXTURE, D3DTEXF_LINEAR, D3DTEXTURESTAGESTATETYPE,
    D3DTOP_DISABLE, D3DTOP_MODULATE, D3DTOP_SELECTARG2, D3DTS_TEXTURE0, D3DTSS_ALPHAARG1,
    D3DTSS_ALPHAARG2, D3DTSS_ALPHAOP, D3DTSS_COLORARG1, D3DTSS_COLORARG2, D3DTSS_COLOROP,
    D3DTSS_TEXCOORDINDEX, D3DTSS_TEXTURETRANSFORMFLAGS, D3DTTFF_COUNT2, D3DVERTEXELEMENT9, DWORD,
    IDirect3DBaseTexture9, IDirect3DDevice9, IDirect3DPixelShader9, IDirect3DTexture9,
    IDirect3DVertexDeclaration9, IDirect3DVertexShader9, MAXD3DDECLLENGTH,
};
use crate::ffi::d3dx9::{
    d3dx_buffer_ptr, D3DXCompileShader, D3DXMACRO, D3DXSHADER_OPTIMIZATION_LEVEL3, ID3DXBuffer,
};
use crate::log_msg;
use crate::math::bc_image::decode_bc_image;
use crate::scopes::ffp_texture_scope::SingleTextureScope;
use crate::sync::SrwLock;
use std::ffi::CStr;
use std::io::Write;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

// Bounded approximation: the game's room pattern spans 1024x128 UV cells.
// Repeat an 8x8 sample here, with 64 texels per mask tile (about 85 MiB for
// all 64 mipmapped entries). No mesh readback or per-frame texture bake.
const SIDE: u32 = 512;
const TILES: u32 = 8;
const LOCAL_SIDE: u32 = SIDE / TILES;

const RS: [D3DRENDERSTATETYPE; 11] = [
    D3DRS_LIGHTING,
    D3DRS_ALPHATESTENABLE,
    D3DRS_ALPHABLENDENABLE,
    D3DRS_SRCBLEND,
    D3DRS_DESTBLEND,
    D3DRS_BLENDOP,
    D3DRS_COLORVERTEX,
    D3DRS_DIFFUSEMATERIALSOURCE,
    D3DRS_ZWRITEENABLE,
    D3DRS_SCISSORTESTENABLE,
    D3DRS_DEPTHBIAS,
];

const TS: [D3DTEXTURESTAGESTATETYPE; 8] = [
    D3DTSS_COLOROP,
    D3DTSS_COLORARG1,
    D3DTSS_COLORARG2,
    D3DTSS_ALPHAOP,
    D3DTSS_ALPHAARG1,
    D3DTSS_ALPHAARG2,
    D3DTSS_TEXCOORDINDEX,
    D3DTSS_TEXTURETRANSFORMFLAGS,
];

const SS: [D3DSAMPLERSTATETYPE; 11] = [
    D3DSAMP_ADDRESSU,
    D3DSAMP_ADDRESSV,
    D3DSAMP_ADDRESSW,
    D3DSAMP_BORDERCOLOR,
    D3DSAMP_MAGFILTER,
    D3DSAMP_MINFILTER,
    D3DSAMP_MIPFILTER,
    D3DSAMP_MIPMAPLODBIAS,
    D3DSAMP_MAXMIPLEVEL,
    D3DSAMP_MAXANISOTROPY,
    D3DSAMP_SRGBTEXTURE,
];

const FACADE_SHADER_SOURCE: &str = r#"
#ifdef LOD
float4 wm[4]:register(c4); float4 wvp[4]:register(c0);
#else
float4 wm[4]:register(c0); float4 wvp[4]:register(c4);
float4 decay[6]:register(c13);
#endif
float4 tint:register(c250);
struct Input {float4 p:POSITION0;float2 uv:TEXCOORD0;float3 n:NORMAL0;float4 color:COLOR0;};
struct Output {float4 p:POSITION0;float2 uv:TEXCOORD0;float4 color:COLOR0;};
Output main(Input v){
    float3 wn=v.n.x*wm[0].xyz+v.n.y*wm[1].xyz+v.n.z*wm[2].xyz;
    float3 p=v.p.xyz+v.n*(.01/max(length(wn),.0001));
    Output o;o.p=p.x*wvp[0]+p.y*wvp[1]+p.z*wvp[2]+wvp[3];
    float3 world=(v.p.x*wm[0]+v.p.y*wm[1]+v.p.z*wm[2]+wm[3]).xyz;
    float damage=0;
#ifndef LOD
    for(int i=0;i<6;++i)damage+=saturate(1-length(world.xz-decay[i].xy)*decay[i].z);
#endif
    o.uv=v.uv;
    o.color=float4(tint.rgb,tint.a*(1-saturate(damage)));return o;
}"#;

#[derive(Default)]
struct Image {
    w: u32,
    h: u32,
    hash: u64,
    pixels: Vec<u32>,
}

impl Image {
    #[inline]
    fn at(&self, x: u32, y: u32) -> u32 {
        self.pixels[((y % self.h) * self.w + (x % self.w)) as usize]
    }

    fn channel(&self, u: f32, v: f32, shift: u32) -> f32 {
        let x = (u - u.floor()) * (self.w as f32) - 0.5;
        let y = (v - v.floor()) * (self.h as f32) - 0.5;
        let ix = x.floor() as i32;
        let iy = y.floor() as i32;
        let wi = self.w as i32;
        let hi = self.h as i32;
        let sample = |dx: i32, dy: i32| -> f32 {
            let sx = ((ix + dx + wi) % wi) as u32;
            let sy = ((iy + dy + hi) % hi) as u32;
            ((self.at(sx, sy) >> shift) & 255) as f32 / 255.0
        };
        let fx = x - (ix as f32);
        let fy = y - (iy as f32);
        (sample(0, 0) * (1.0 - fx) + sample(1, 0) * fx) * (1.0 - fy)
            + (sample(0, 1) * (1.0 - fx) + sample(1, 1) * fx) * fy
    }

    #[inline]
    fn alpha(&self, u: f32, v: f32) -> f32 {
        self.channel(u, v, 24)
    }
}

unsafe fn read_managed(t: *mut IDirect3DTexture9, im: &mut Image, decode: bool) -> bool {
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
    if bc == 0
        && d.format != D3DFMT_A8
        && d.format != D3DFMT_A8R8G8B8
        && d.format != D3DFMT_A8B8G8R8
        && d.format != D3DFMT_X8R8G8B8
    {
        return false;
    }
    im.w = d.width;
    im.h = d.height;
    im.hash = 14695981039346656037u64;
    if decode {
        im.pixels.resize((im.w as usize) * (im.h as usize), 0);
    }
    let mut lock = D3DLOCKED_RECT::default();
    if failed(tex_lock_rect(t, 0, &mut lock, std::ptr::null(), D3DLOCK_READONLY)) {
        return false;
    }
    let row_bytes = if bc != 0 {
        ((d.width + 3) / 4) * (if bc == 1 { 8 } else { 16 })
    } else {
        d.width * (if d.format == D3DFMT_A8 { 1 } else { 4 })
    };
    if lock.p_bits.is_null() || lock.pitch < row_bytes as i32 {
        tex_unlock_rect(t, 0);
        return false;
    }
    let rows = if bc != 0 { (im.h + 3) / 4 } else { im.h };
    let base = lock.p_bits as *const u8;
    let pitch = lock.pitch as usize;
    for y in 0..rows {
        let row = std::slice::from_raw_parts(base.add((y as usize) * pitch), row_bytes as usize);
        for &b in row {
            im.hash ^= b as u64;
            im.hash = im.hash.wrapping_mul(1099511628211u64);
        }
    }
    if !decode {
        return succeeded(tex_unlock_rect(t, 0));
    }
    if bc != 0 {
        let total_bytes = (rows as usize - 1) * pitch + row_bytes as usize;
        let data = std::slice::from_raw_parts(base, total_bytes);
        decode_bc_image(data, pitch, bc, im.w, im.h, &mut im.pixels);
        return succeeded(tex_unlock_rect(t, 0));
    }
    for y in 0..im.h {
        let row_ptr = base.add((y as usize) * pitch);
        for x in 0..im.w {
            let value = if d.format == D3DFMT_A8 {
                ((*row_ptr.add(x as usize) as u32) << 24) | 0x00ff_ffff
            } else {
                let mut v = 0u32;
                std::ptr::copy_nonoverlapping(
                    row_ptr.add((x as usize) * 4),
                    (&mut v as *mut u32) as *mut u8,
                    4,
                );
                if d.format == D3DFMT_A8B8G8R8 {
                    v = (v & 0xff00_ff00) | ((v & 255) << 16) | ((v >> 16) & 255);
                }
                if d.format == D3DFMT_X8R8G8B8 {
                    v |= 0xff00_0000;
                }
                v
            };
            im.pixels[(y as usize) * (im.w as usize) + (x as usize)] = value;
        }
    }
    succeeded(tex_unlock_rect(t, 0))
}

#[derive(Clone, Copy)]
struct Entry {
    normal: *mut IDirect3DTexture9,
    noise: *mut IDirect3DTexture9,
    light_map: *mut IDirect3DTexture9,
    result: *mut IDirect3DTexture9,
    next: Option<usize>,
    bucket: usize,
    empty: bool,
    controls: [f32; 3],
    used: u32,
    checked: DWORD,
    normal_hash: u64,
    noise_hash: u64,
    light_hash: u64,
}

unsafe impl Send for Entry {}

impl Entry {
    const fn new() -> Self {
        Self {
            normal: std::ptr::null_mut(),
            noise: std::ptr::null_mut(),
            light_map: std::ptr::null_mut(),
            result: std::ptr::null_mut(),
            next: None,
            bucket: 0,
            empty: false,
            controls: [0.0; 3],
            used: 0,
            checked: 0,
            normal_hash: 0,
            noise_hash: 0,
            light_hash: 0,
        }
    }

    unsafe fn clear_immediate(&mut self) {
        com_release(self.normal);
        com_release(self.noise);
        com_release(self.light_map);
        com_release(self.result);
        self.normal = std::ptr::null_mut();
        self.noise = std::ptr::null_mut();
        self.light_map = std::ptr::null_mut();
        self.result = std::ptr::null_mut();
        self.next = None;
    }

    unsafe fn release_sources_deferred(&mut self, frame: u32) {
        if !self.normal.is_null() {
            defer_com_release(self.normal, frame, DEFAULT_RETIRE_DELAY_FRAMES);
            self.normal = std::ptr::null_mut();
        }
        if !self.noise.is_null() {
            defer_com_release(self.noise, frame, DEFAULT_RETIRE_DELAY_FRAMES);
            self.noise = std::ptr::null_mut();
        }
        if !self.light_map.is_null() {
            defer_com_release(self.light_map, frame, DEFAULT_RETIRE_DELAY_FRAMES);
            self.light_map = std::ptr::null_mut();
        }
    }

    unsafe fn clear_deferred(&mut self, frame: u32) {
        self.release_sources_deferred(frame);
        if !self.result.is_null() {
            defer_com_release(self.result, frame, DEFAULT_RETIRE_DELAY_FRAMES);
            self.result = std::ptr::null_mut();
        }
        self.next = None;
    }
}

#[derive(Clone, Copy)]
struct DeclCacheEntry {
    decl: *mut IDirect3DVertexDeclaration9,
    kind: u8, // 0 = invalid, 1 = near valid, 2 = lod valid
}

unsafe impl Send for DeclCacheEntry {}

impl DeclCacheEntry {
    const fn empty() -> Self {
        Self {
            decl: std::ptr::null_mut(),
            kind: 0,
        }
    }
}

// V59: Strict bounded LRU facade texture pool (64 slots <= ~85 MiB) + in-place texture reuse
// + camera-invariant control quantization. Eliminates V58's 6,689 texture creations (5.95 GiB leak)
// and 13 ms CPU baking spikes.
pub const FACADE_CACHE_SIZE: usize = 64;
const FACADE_BUCKETS: usize = 256;
const MAX_BUILDS_PER_FRAME: u32 = 2;
const MIN_EVICT_AGE_FRAMES: u32 = DEFAULT_RETIRE_DELAY_FRAMES;
const RECHECK_INTERVAL_MS: DWORD = 60_000;
const FACADE_ENTRY_EST_BYTES: u64 = ((SIDE as u64) * (SIDE as u64) * 4 * 4) / 3;

/// Pure camera-invariant quantization of facade window shader controls (`lights`, `intensity`, `offset`).
/// - Eliminates per-view / per-building raw float churn (`offset` in `0..10000`) that previously
///   caused 6,689 redundant 512x512 texture allocations.
/// - Preserves full visual variety across buildings (16x16x16 near, 16x16x8 LOD) while ensuring
///   high cache hit rate regardless of camera position or viewing angle.
pub fn quantize_facade_controls(lights: f32, intensity: f32, offset: f32, lod: bool) -> [f32; 3] {
    let q_lights = (lights.clamp(0.0, 8.0) * 16.0).round() / 16.0;
    let q_intensity = (intensity.clamp(0.0, 8.0) * 16.0).round() / 16.0;
    let q_offset = if lod {
        if offset <= 0.001 {
            0.0
        } else {
            // LOD `60F8...` uses `frac(3.0 * offset * noise)` solely as a room pattern seed.
            // Wrap into 8 stable non-zero seed buckets [0.5 .. 4.0] so distant city blocks share
            // cached masks instead of allocating thousands of unique textures.
            let wrapped = offset.rem_euclid(4.0);
            let bucket = (wrapped * 2.0).round() / 2.0;
            if bucket <= 0.0 {
                0.5
            } else {
                bucket
            }
        }
    } else {
        (offset.clamp(0.0, 8.0) * 16.0).round() / 16.0
    };
    [q_lights, q_intensity, q_offset]
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FacadeTelemetrySnapshot {
    pub seen: u32,
    pub ready: u32,
    pub drawn: u32,
    pub built: u32,
    pub budget_miss: u32,
    pub failed: u32,
    pub lod_seen: u32,
    pub lod_drawn: u32,
    pub empty_skipped: u32,
    pub active_slots: u32,
    pub total_builds: u64,
    pub total_reused: u64,
}

struct FacadeState {
    cache: [Entry; FACADE_CACHE_SIZE],
    mask_buckets: [Option<usize>; FACADE_BUCKETS],
    decl_cache: [DeclCacheEntry; 16],
    decl_cache_count: usize,
    cache_full: bool,
    full_frame: u32,
    shaders: [*mut IDirect3DVertexShader9; 2],
    lod_color_declaration: *mut IDirect3DVertexDeclaration9,
    attempted: [bool; 2],
    worked_frame: u32,
    builds_this_frame: u32,
    seen: u32,
    ready: u32,
    drawn: u32,
    miss: u32,
    failed: u32,
    built: u32,
    lod_seen: u32,
    lod_drawn: u32,
    empty_passes: u32,
    faded_passes: u32,
    rear_lod_culled: u32,
    total_builds: u64,
    total_reused: u64,
    fail_logs: u32,
    last_snapshot: FacadeTelemetrySnapshot,
}

unsafe impl Send for FacadeState {}

impl FacadeState {
    const fn new() -> Self {
        Self {
            cache: [Entry::new(); FACADE_CACHE_SIZE],
            mask_buckets: [None; FACADE_BUCKETS],
            decl_cache: [DeclCacheEntry::empty(); 16],
            decl_cache_count: 0,
            cache_full: false,
            full_frame: 0,
            shaders: [std::ptr::null_mut(); 2],
            lod_color_declaration: std::ptr::null_mut(),
            attempted: [false; 2],
            worked_frame: u32::MAX,
            builds_this_frame: 0,
            seen: 0,
            ready: 0,
            drawn: 0,
            miss: 0,
            failed: 0,
            built: 0,
            lod_seen: 0,
            lod_drawn: 0,
            empty_passes: 0,
            faded_passes: 0,
            rear_lod_culled: 0,
            total_builds: 0,
            total_reused: 0,
            fail_logs: 0,
            last_snapshot: FacadeTelemetrySnapshot {
                seen: 0,
                ready: 0,
                drawn: 0,
                built: 0,
                budget_miss: 0,
                failed: 0,
                lod_seen: 0,
                lod_drawn: 0,
                empty_skipped: 0,
                active_slots: 0,
                total_builds: 0,
                total_reused: 0,
            },
        }
    }

    fn unlink(&mut self, idx: usize) {
        let bucket = self.cache[idx].bucket;
        if self.mask_buckets[bucket] == Some(idx) {
            self.mask_buckets[bucket] = self.cache[idx].next;
            return;
        }
        let mut cur = self.mask_buckets[bucket];
        while let Some(c) = cur {
            if self.cache[c].next == Some(idx) {
                self.cache[c].next = self.cache[idx].next;
                return;
            }
            cur = self.cache[c].next;
        }
    }
}

static STATE: SrwLock<FacadeState> = SrwLock::new(FacadeState::new());

fn mask_bucket(normal: *mut IDirect3DTexture9, controls: &[f32; 3]) -> usize {
    let mut h = ((normal as usize) >> 4) as u32;
    for &c in controls {
        h = (h ^ c.to_bits()).wrapping_mul(16777619u32);
    }
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352du32);
    h ^= h >> 15;
    (h as usize) % FACADE_BUCKETS
}

#[inline]
fn controls_bits_eq(a: &[f32; 3], b: &[f32; 3]) -> bool {
    a[0].to_bits() == b[0].to_bits()
        && a[1].to_bits() == b[1].to_bits()
        && a[2].to_bits() == b[2].to_bits()
}

unsafe fn ensure_shader(state: &mut FacadeState, d: *mut IDirect3DDevice9, lod: bool) -> bool {
    let slot = lod as usize;
    if state.attempted[slot] {
        return !state.shaders[slot].is_null();
    }
    state.attempted[slot] = true;
    let mut code: *mut ID3DXBuffer = std::ptr::null_mut();
    let mut errors: *mut ID3DXBuffer = std::ptr::null_mut();
    let macros = [
        D3DXMACRO {
            name: b"LOD\0".as_ptr() as *const i8,
            definition: b"1\0".as_ptr() as *const i8,
        },
        D3DXMACRO {
            name: std::ptr::null(),
            definition: std::ptr::null(),
        },
    ];
    let mut hr = D3DXCompileShader(
        FACADE_SHADER_SOURCE.as_ptr() as *const i8,
        FACADE_SHADER_SOURCE.len() as u32,
        if lod { macros.as_ptr() } else { std::ptr::null() },
        std::ptr::null_mut(),
        b"main\0".as_ptr() as *const i8,
        b"vs_3_0\0".as_ptr() as *const i8,
        D3DXSHADER_OPTIMIZATION_LEVEL3,
        &mut code,
        &mut errors,
        std::ptr::null_mut(),
    );
    if succeeded(hr) && !code.is_null() {
        hr = dev_create_vertex_shader(
            d,
            d3dx_buffer_ptr(code) as *const DWORD,
            &mut state.shaders[slot],
        );
    }
    if succeeded(hr) && lod {
        // The source LOD declaration has no COLOR0, so Remix would ignore even
        // the captured VS color when choosing a material source. Alias position.w
        // as an unused input color. Capture then supplies the actual output color;
        // no buffer rewrite, extra stride, or geometry/UV changes are needed.
        let elements = [
            D3DVERTEXELEMENT9 {
                stream: 0,
                offset: 0,
                type_: D3DDECLTYPE_FLOAT4,
                method: 0,
                usage: D3DDECLUSAGE_POSITION,
                usage_index: 0,
            },
            D3DVERTEXELEMENT9 {
                stream: 0,
                offset: 12,
                type_: D3DDECLTYPE_FLOAT1,
                method: 0,
                usage: D3DDECLUSAGE_COLOR,
                usage_index: 0,
            },
            D3DVERTEXELEMENT9 {
                stream: 0,
                offset: 16,
                type_: D3DDECLTYPE_FLOAT2,
                method: 0,
                usage: D3DDECLUSAGE_TEXCOORD,
                usage_index: 0,
            },
            D3DVERTEXELEMENT9 {
                stream: 0,
                offset: 24,
                type_: D3DDECLTYPE_FLOAT3,
                method: 0,
                usage: D3DDECLUSAGE_NORMAL,
                usage_index: 0,
            },
            D3DDECL_END,
        ];
        hr = dev_create_vertex_declaration(d, elements.as_ptr(), &mut state.lod_color_declaration);
    }
    if failed(hr) {
        let err_msg = if !errors.is_null() {
            let p = d3dx_buffer_ptr(errors) as *const i8;
            if !p.is_null() {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        log_msg!("[V36-FACADE] shader failed hr={:08X} {}\n", hr as u32, err_msg);
        com_release(state.shaders[slot]);
        state.shaders[slot] = std::ptr::null_mut();
    }
    com_release(code);
    com_release(errors);
    !state.shaders[slot].is_null()
}

unsafe fn find_or_build_mask(
    state: &mut FacadeState,
    d: *mut IDirect3DDevice9,
    normal: *mut IDirect3DTexture9,
    noise: *mut IDirect3DTexture9,
    light_map: *mut IDirect3DTexture9,
    controls: &[f32; 3],
    frame: u32,
) -> Option<usize> {
    let bucket = mask_bucket(normal, controls);
    let mut same = state.mask_buckets[bucket];
    while let Some(idx) = same {
        let e = &state.cache[idx];
        if e.normal == normal
            && e.noise == noise
            && e.light_map == light_map
            && controls_bits_eq(controls, &e.controls)
        {
            break;
        }
        same = e.next;
    }
    let now = GetTickCount();
    if let Some(idx) = same {
        state.cache[idx].used = frame;
        if now.wrapping_sub(state.cache[idx].checked) < RECHECK_INTERVAL_MS {
            return Some(idx);
        }
    }
    if state.worked_frame != frame {
        state.worked_frame = frame;
        state.builds_this_frame = 0;
    }
    if same.is_none() && state.builds_this_frame >= MAX_BUILDS_PER_FRAME {
        state.miss += 1;
        return None;
    }
    let slot_idx = if let Some(idx) = same {
        idx
    } else {
        // A protected entry cannot become evictable later in the same frame.
        if state.cache_full && state.full_frame == frame {
            state.miss += 1;
            return None;
        }
        let mut occupied = [false; FACADE_CACHE_SIZE];
        let mut last_used = [0u32; FACADE_CACHE_SIZE];
        for i in 0..FACADE_CACHE_SIZE {
            occupied[i] = !state.cache[i].result.is_null();
            last_used[i] = state.cache[i].used;
        }
        match select_lru_evict_slot(&occupied, &last_used, frame, MIN_EVICT_AGE_FRAMES) {
            Some(i) => i,
            None => {
                state.cache_full = true;
                state.full_frame = frame;
                state.miss += 1;
                return None;
            }
        }
    };

    let mut normal_image = Image::default();
    let mut noise_image = Image::default();
    let mut light_image = Image::default();
    let read_sources = |ni: &mut Image, noi: &mut Image, li: &mut Image, decode: bool| -> bool {
        read_managed(normal, ni, decode)
            && read_managed(noise, noi, decode)
            && (light_map.is_null() || read_managed(light_map, li, decode))
    };
    if !read_sources(&mut normal_image, &mut noise_image, &mut light_image, same.is_none()) {
        state.failed += 1;
        if let Some(idx) = same {
            state.cache[idx].checked = now;
            state.cache[idx].used = frame;
        }
        return same;
    }
    if let Some(idx) = same {
        let e = &mut state.cache[idx];
        if e.normal_hash == normal_image.hash
            && e.noise_hash == noise_image.hash
            && e.light_hash == light_image.hash
        {
            e.checked = now;
            e.used = frame;
            return Some(idx);
        }
        if state.builds_this_frame >= MAX_BUILDS_PER_FRAME {
            state.miss += 1;
            return Some(idx);
        }
        if !read_sources(&mut normal_image, &mut noise_image, &mut light_image, true) {
            state.failed += 1;
            state.cache[idx].checked = now;
            state.cache[idx].used = frame;
            return Some(idx);
        }
    }
    state.builds_this_frame += 1;

    let mut local = [0.0f32; (LOCAL_SIDE * LOCAL_SIDE) as usize];
    // Preserve the two independent mask channels: B selects windows; A holds
    // their interior brightness. Average in mask space when reducing resolution.
    for y in 0..LOCAL_SIDE {
        for x in 0..LOCAL_SIDE {
            let x0 = x * normal_image.w / LOCAL_SIDE;
            let x1 = (x0 + 1).max((x + 1) * normal_image.w / LOCAL_SIDE);
            let y0 = y * normal_image.h / LOCAL_SIDE;
            let y1 = (y0 + 1).max((y + 1) * normal_image.h / LOCAL_SIDE);
            let mut sum = 0.0f32;
            let mut count = 0u32;
            for iy in y0..y1 {
                for ix in x0..x1 {
                    let pixel = normal_image.at(ix, iy);
                    sum += if !light_map.is_null() {
                        1.0 - ((pixel >> 24) as f32 / 255.0)
                    } else {
                        (1.0 - 4.0 * ((pixel & 255) as f32 / 255.0)).clamp(0.0, 1.0)
                            * ((pixel >> 24) as f32 / 255.0)
                    };
                    count += 1;
                }
            }
            local[(y * LOCAL_SIDE + x) as usize] = sum / (count as f32);
        }
    }

    let mut rooms = [0.0f32; (TILES * TILES) as usize];
    for y in 0..TILES {
        for x in 0..TILES {
            rooms[(y * TILES + x) as usize] = if !light_map.is_null() {
                // 60F8...: inverse color alpha is the window mask, NOT coverage.
                // Reproduce the two Perlin room tests (G brightness / R selection).
                let frac = |v: f32| v - v.floor();
                let glass = frac(
                    3.0 * controls[2] * noise_image.channel(x as f32 / 128.0, y as f32 / 128.0, 8),
                );
                let select = frac(
                    3.0 * controls[2]
                        * noise_image.channel(x as f32 / 64000.0, y as f32 / 128.0, 16),
                );
                if controls[0] >= select {
                    (glass * controls[1] * ((select - 0.2) * 4.0).clamp(0.0, 1.0)).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            } else {
                let glass =
                    (noise_image.alpha(x as f32 / 128.0, y as f32 / 128.0) + controls[2])
                        .clamp(0.0, 1.0);
                let lit = if controls[0] >= noise_image.alpha(x as f32 / 1024.0, y as f32 / 128.0) {
                    1.0f32
                } else {
                    0.0f32
                };
                ((controls[2] - 0.4) * 2.5 + lit * controls[1] * glass).clamp(0.0, 1.0)
            };
        }
    }

    let mut rgb = 0x00ff_ffffu32;
    if !light_map.is_null() {
        // The native LOD samples this RGB by world XZ. Use its spatial mean for
        // the added layer; no world-sized lightmap bake, readback or mesh copy.
        // The inverse-alpha window shape and global night controls remain exact.
        let mut r = 0u64;
        let mut g = 0u64;
        let mut b = 0u64;
        for &p in &light_image.pixels {
            r += ((p >> 16) & 255) as u64;
            g += ((p >> 8) & 255) as u64;
            b += (p & 255) as u64;
        }
        let n = light_image.pixels.len() as u64;
        rgb = (((r / n) as u32) << 16) | (((g / n) as u32) << 8) | ((b / n) as u32);
    }

    let mut any_alpha = 0u32;
    let mut pixels = vec![0u32; (SIDE * SIDE) as usize];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let value = local[((y % LOCAL_SIDE) * LOCAL_SIDE + (x % LOCAL_SIDE)) as usize]
                * rooms[((y / LOCAL_SIDE) * TILES + (x / LOCAL_SIDE)) as usize];
            let alpha = (value * 255.0 + 0.5) as u32;
            any_alpha |= alpha;
            pixels[(y * SIDE + x) as usize] = (alpha << 24) | rgb;
        }
    }

    // V59: Reuse the slot's existing 512x512 managed texture in-place when evicting an idle LRU
    // entry (`age >= MIN_EVICT_AGE_FRAMES`). Eliminates `dev_create_texture` churn & VRAM leaks!
    let existing_tex = state.cache[slot_idx].result;
    let reusing_tex = !existing_tex.is_null()
        && frame.wrapping_sub(state.cache[slot_idx].used) >= MIN_EVICT_AGE_FRAMES;
    let mut result: *mut IDirect3DTexture9 = if reusing_tex {
        existing_tex
    } else {
        std::ptr::null_mut()
    };
    if !reusing_tex {
        if failed(dev_create_texture(
            d,
            SIDE,
            SIDE,
            0,
            0,
            D3DFMT_A8R8G8B8,
            D3DPOOL_MANAGED,
            &mut result,
            std::ptr::null_mut(),
        )) || result.is_null()
        {
            state.failed += 1;
            return same;
        }
    }

    let mut valid = true;
    let mut w = SIDE;
    let mut h = SIDE;
    let levels = tex_get_level_count(result);
    for level in 0..levels {
        if !valid {
            break;
        }
        let mut lock = D3DLOCKED_RECT::default();
        if failed(tex_lock_rect(result, level, &mut lock, std::ptr::null(), 0)) {
            valid = false;
            break;
        }
        if lock.p_bits.is_null() || lock.pitch < (w * 4) as i32 {
            valid = false;
        } else {
            let dst_base = lock.p_bits as *mut u8;
            let pitch = lock.pitch as usize;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr().add((y as usize) * (w as usize)) as *const u8,
                    dst_base.add((y as usize) * pitch),
                    (w as usize) * 4,
                );
            }
        }
        if failed(tex_unlock_rect(result, level)) {
            valid = false;
        }
        if w == 1 && h == 1 {
            break;
        }
        let nw = (w / 2).max(1);
        let nh = (h / 2).max(1);
        let mut next = vec![0u32; (nw as usize) * (nh as usize)];
        for y in 0..nh {
            for x in 0..nw {
                let mut a = 0u32;
                for dy in 0..2u32 {
                    for dx in 0..2u32 {
                        let sy = (2 * y + dy).min(h - 1);
                        let sx = (2 * x + dx).min(w - 1);
                        a += pixels[(sy * w + sx) as usize] >> 24;
                    }
                }
                next[(y * nw + x) as usize] = (((a + 2) / 4) << 24) | rgb;
            }
        }
        pixels = next;
        w = nw;
        h = nh;
    }

    if !valid {
        if reusing_tex {
            // A failed upload can leave earlier mip levels overwritten. Never
            // publish this texture under the evicted entry's old identity.
            state.unlink(slot_idx);
            state.cache[slot_idx].clear_deferred(frame);
            state.failed += 1;
            return None;
        } else {
            com_release(result);
        }
        state.failed += 1;
        return same;
    }

    if !state.cache[slot_idx].result.is_null() {
        state.unlink(slot_idx);
    }
    let e = &mut state.cache[slot_idx];
    if reusing_tex {
        e.release_sources_deferred(frame);
        e.next = None;
        state.total_reused += 1;
    } else {
        e.clear_deferred(frame);
    }
    e.normal = normal;
    e.noise = noise;
    com_add_ref(normal);
    com_add_ref(noise);
    e.light_map = light_map;
    if !light_map.is_null() {
        com_add_ref(light_map);
    }
    e.empty = any_alpha == 0;
    e.result = result;
    e.used = frame;
    e.checked = now;
    e.normal_hash = normal_image.hash;
    e.noise_hash = noise_image.hash;
    e.light_hash = light_image.hash;
    e.controls = *controls;
    e.bucket = bucket;
    e.next = state.mask_buckets[bucket];
    state.mask_buckets[bucket] = Some(slot_idx);
    state.built += 1;
    state.total_builds += 1;
    Some(slot_idx)
}

#[inline]
pub fn is_facade_glow_pair(ps: u64, vs: u64) -> bool {
    (ps == 0x6E33_9077_94B4_44CB && vs == 0x1CE4_9004_AAD8_1EB8)
        || (ps == 0x3E71_63F3_9B71_9930 && vs == 0xEC2F_8D24_F7CC_9D53)
        || (ps == 0xA318_96FC_69E6_5E46 && vs == 0x6071_7531_41EA_4784)
        || (ps == 0x60F8_D280_1374_E3BB && vs == 0x04BF_8D05_C322_A0D6)
}

pub unsafe fn warmup_facade_glow(dev: *mut IDirect3DDevice9) {
    if dev.is_null() {
        return;
    }
    let mut state = STATE.write();
    let near_ok = ensure_shader(&mut state, dev, false);
    let lod_ok = ensure_shader(&mut state, dev, true);
    log_msg!(
        "[V57-WARMUP] facade_glow shaders precompiled near={} lod={}\n",
        near_ok as i32,
        lod_ok as i32
    );
}

pub fn record_rear_lod_culled(lod: bool) {
    let mut state = STATE.write();
    state.seen += 1;
    if lod {
        state.lod_seen += 1;
    }
    state.rear_lod_culled += 1;
}

pub unsafe fn trim_stale_facade_glow(current_frame: u32, max_idle_frames: u32) -> u32 {
    let mut state = STATE.write();
    let mut freed = 0u32;
    for idx in 0..FACADE_CACHE_SIZE {
        if !state.cache[idx].result.is_null()
            && crate::bridge::vram_guard::is_frame_age_stale(
                current_frame, state.cache[idx].used, max_idle_frames,
            )
        {
            state.unlink(idx);
            state.cache[idx].clear_deferred(current_frame);
            freed += 1;
        }
    }
    if freed > 0 {
        state.cache_full = false;
    }
    freed
}

pub fn facade_glow_vram_stats() -> (u32, u64, u64, u64) {
    let state = STATE.read();
    let mut active = 0u32;
    for e in &state.cache {
        if !e.result.is_null() {
            active += 1;
        }
    }
    (
        active,
        (active as u64) * FACADE_ENTRY_EST_BYTES,
        state.total_builds,
        state.total_reused,
    )
}

pub fn facade_glow_telemetry_snapshot() -> FacadeTelemetrySnapshot {
    let state = STATE.read();
    let mut snap = state.last_snapshot;
    let mut active = 0u32;
    for e in &state.cache {
        if !e.result.is_null() {
            active += 1;
        }
    }
    snap.active_slots = active;
    snap.total_builds = state.total_builds;
    snap.total_reused = state.total_reused;
    snap
}

pub fn reset_facade_glow() {
    let mut state = STATE.write();
    state.mask_buckets = [None; FACADE_BUCKETS];
    state.cache_full = false;
    unsafe {
        for e in &mut state.cache {
            e.clear_immediate();
        }
        for i in 0..state.decl_cache_count {
            com_release(state.decl_cache[i].decl);
            state.decl_cache[i] = DeclCacheEntry::empty();
        }
        state.decl_cache_count = 0;
        for s in &mut state.shaders {
            com_release(*s);
            *s = std::ptr::null_mut();
        }
        com_release(state.lod_color_declaration);
        state.lod_color_declaration = std::ptr::null_mut();
    }
    state.attempted = [false; 2];
    state.worked_frame = u32::MAX;
    state.builds_this_frame = 0;
    state.seen = 0;
    state.ready = 0;
    state.drawn = 0;
    state.miss = 0;
    state.failed = 0;
    state.built = 0;
    state.lod_seen = 0;
    state.lod_drawn = 0;
    state.empty_passes = 0;
    state.faded_passes = 0;
    state.rear_lod_culled = 0;
}

pub fn report_facade_glow() {
    let mut state = STATE.write();
    let mut active = 0u32;
    for e in &state.cache {
        if !e.result.is_null() {
            active += 1;
        }
    }
    state.last_snapshot = FacadeTelemetrySnapshot {
        seen: state.seen,
        ready: state.ready,
        drawn: state.drawn,
        built: state.built,
        budget_miss: state.miss,
        failed: state.failed,
        lod_seen: state.lod_seen,
        lod_drawn: state.lod_drawn,
        empty_skipped: state.empty_passes,
        active_slots: active,
        total_builds: state.total_builds,
        total_reused: state.total_reused,
    };
    if state.seen != 0 || state.drawn != 0 {
        log_msg!(
            "[V36-FACADE] seen={} ready={} drawn={} built={} budgetMiss={} failed={} lodSeen={} lodDrawn={} emptySkipped={} zeroFadeSkipped={} rearLodCulled={} activeSlots={}/{} reused={}\n",
            state.seen,
            state.ready,
            state.drawn,
            state.built,
            state.miss,
            state.failed,
            state.lod_seen,
            state.lod_drawn,
            state.empty_passes,
            state.faded_passes,
            state.rear_lod_culled,
            active,
            FACADE_CACHE_SIZE,
            state.total_reused
        );
    }
    state.seen = 0;
    state.ready = 0;
    state.drawn = 0;
    state.miss = 0;
    state.failed = 0;
    state.built = 0;
    state.lod_seen = 0;
    state.lod_drawn = 0;
    state.empty_passes = 0;
    state.faded_passes = 0;
    state.rear_lod_culled = 0;
}

pub struct FacadeGlowDraw {
    device: *mut IDirect3DDevice9,
    textures: SingleTextureScope<*mut IDirect3DDevice9>,
    mask: *mut IDirect3DTexture9,
    texture: *mut IDirect3DBaseTexture9,
    vertex: *mut IDirect3DVertexShader9,
    pixel: *mut IDirect3DPixelShader9,
    declaration: *mut IDirect3DVertexDeclaration9,
    render: [DWORD; 11],
    stages: [[DWORD; 8]; 2],
    sampler: [DWORD; 11],
    changed_render: u32,
    changed_sampler: u32,
    changed_stages: [u32; 2],
    scissor: RECT,
    texture_matrix: D3DMATRIX,
    constants: [f32; 4],
    tint: [f32; 4],
    lod: bool,
    changed: bool,
}

impl FacadeGlowDraw {
    pub fn new(device: *mut IDirect3DDevice9) -> Self {
        Self {
            device,
            textures: SingleTextureScope::new(device),
            mask: std::ptr::null_mut(),
            texture: std::ptr::null_mut(),
            vertex: std::ptr::null_mut(),
            pixel: std::ptr::null_mut(),
            declaration: std::ptr::null_mut(),
            render: [0; 11],
            stages: [[0; 8]; 2],
            sampler: [0; 11],
            changed_render: 0,
            changed_sampler: 0,
            changed_stages: [0; 2],
            scissor: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            texture_matrix: D3DMATRIX::default(),
            constants: [0.0; 4],
            tint: [0.0; 4],
            lod: false,
            changed: false,
        }
    }

    pub unsafe fn prepare(
        &mut self,
        ps: u64,
        vs: u64,
        frame: u32,
        diagnostic: Option<&mut dyn Write>,
        skip_empty: bool,
    ) -> bool {
        if !is_facade_glow_pair(ps, vs) {
            return false;
        }
        let mut state = STATE.write();
        state.seen += 1;
        self.lod = ps == 0x60F8_D280_1374_E3BB;
        if self.lod {
            state.lod_seen += 1;
        }

        let mut blend: DWORD = 0;
        let mut decl: *mut IDirect3DVertexDeclaration9 = std::ptr::null_mut();
        let decl_ok = if succeeded(dev_get_vertex_declaration(self.device, &mut decl)) && !decl.is_null() {
            let mut cached_kind: Option<u8> = None;
            for i in 0..state.decl_cache_count {
                if state.decl_cache[i].decl == decl {
                    cached_kind = Some(state.decl_cache[i].kind);
                    break;
                }
            }
            let kind = match cached_kind {
                Some(k) => k,
                None => {
                    let mut elements = [D3DVERTEXELEMENT9::default(); MAXD3DDECLLENGTH + 1];
                    let mut count = (MAXD3DDECLLENGTH + 1) as u32;
                    let expected = [
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 0,
                            type_: D3DDECLTYPE_FLOAT4,
                            method: 0,
                            usage: D3DDECLUSAGE_POSITION,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 16,
                            type_: D3DDECLTYPE_UBYTE4N,
                            method: 0,
                            usage: D3DDECLUSAGE_COLOR,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 20,
                            type_: D3DDECLTYPE_UBYTE4N,
                            method: 0,
                            usage: D3DDECLUSAGE_COLOR,
                            usage_index: 1,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 24,
                            type_: D3DDECLTYPE_FLOAT2,
                            method: 0,
                            usage: D3DDECLUSAGE_TEXCOORD,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 32,
                            type_: D3DDECLTYPE_FLOAT2,
                            method: 0,
                            usage: D3DDECLUSAGE_TEXCOORD,
                            usage_index: 1,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 40,
                            type_: D3DDECLTYPE_FLOAT3,
                            method: 0,
                            usage: D3DDECLUSAGE_NORMAL,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 52,
                            type_: D3DDECLTYPE_FLOAT4,
                            method: 0,
                            usage: D3DDECLUSAGE_TEXCOORD,
                            usage_index: 7,
                        },
                        D3DDECL_END,
                    ];
                    let lod_expected = [
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 0,
                            type_: D3DDECLTYPE_FLOAT4,
                            method: 0,
                            usage: D3DDECLUSAGE_POSITION,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 16,
                            type_: D3DDECLTYPE_FLOAT2,
                            method: 0,
                            usage: D3DDECLUSAGE_TEXCOORD,
                            usage_index: 0,
                        },
                        D3DVERTEXELEMENT9 {
                            stream: 0,
                            offset: 24,
                            type_: D3DDECLTYPE_FLOAT3,
                            method: 0,
                            usage: D3DDECLUSAGE_NORMAL,
                            usage_index: 0,
                        },
                        D3DDECL_END,
                    ];
                    let k = if succeeded(vdecl_get_declaration(decl, elements.as_mut_ptr(), &mut count)) {
                        if count == 4 && elements[..4] == lod_expected {
                            2u8
                        } else if count == 8 && elements[..8] == expected {
                            1u8
                        } else {
                            0u8
                        }
                    } else {
                        0u8
                    };
                    if state.decl_cache_count < state.decl_cache.len() {
                        com_add_ref(decl);
                        let idx = state.decl_cache_count;
                        state.decl_cache[idx] = DeclCacheEntry { decl, kind: k };
                        state.decl_cache_count += 1;
                    }
                    k
                }
            };
            if self.lod { kind == 2 } else { kind == 1 }
        } else {
            false
        };
        let mut valid = decl_ok
            && succeeded(dev_get_render_state(
                self.device,
                D3DRS_ALPHABLENDENABLE,
                &mut blend,
            ))
            && (blend == 0 || self.lod);
        com_release(decl);
        if !valid {
            state.failed += 1;
            return false;
        }

        let mut lights = [0.0f32; 4];
        let mut intensity = [0.0f32; 4];
        let mut offset = [0.0f32; 4];
        if failed(dev_get_pixel_shader_constant_f(
            self.device,
            if self.lod { 14 } else { 16 },
            lights.as_mut_ptr(),
            1,
        )) || failed(dev_get_pixel_shader_constant_f(
            self.device,
            if self.lod { 15 } else { 17 },
            intensity.as_mut_ptr(),
            1,
        )) || failed(dev_get_pixel_shader_constant_f(
            self.device,
            if self.lod { 17 } else { 32 },
            offset.as_mut_ptr(),
            1,
        )) {
            state.failed += 1;
            return false;
        }

        if self.lod {
            let mut fade = [0.0f32; 4];
            if failed(dev_get_pixel_shader_constant_f(
                self.device,
                13,
                fade.as_mut_ptr(),
                1,
            )) || !fade[0].is_finite()
            {
                state.failed += 1;
                return false;
            }
            self.tint = [1.0, 1.0, 1.0, fade[0].clamp(0.0, 1.0)];
            if skip_empty && self.tint[3] == 0.0 {
                state.faded_passes += 1;
                return false;
            }
        } else {
            let tint_reg = if ps == 0xA318_96FC_69E6_5E46 { 35 } else { 34 };
            if failed(dev_get_pixel_shader_constant_f(
                self.device,
                tint_reg,
                self.tint.as_mut_ptr(),
                1,
            )) {
                state.failed += 1;
                return false;
            }
            self.tint[3] = 1.0; // windowTint alpha was not used by the original PS.
        }

        for v in [
            lights[0],
            intensity[0],
            self.tint[0],
            self.tint[1],
            self.tint[2],
        ] {
            if !v.is_finite() || v < -0.05 || v > 64.0 {
                if state.fail_logs < 4 {
                    state.fail_logs += 1;
                    log_msg!(
                        "[V36-FACADE] constant out of range ps={:016X} lod={} lights={:.4} intensity={:.4} offset={:.4} tint=({:.3},{:.3},{:.3})\n",
                        ps,
                        self.lod as i32,
                        lights[0],
                        intensity[0],
                        offset[0],
                        self.tint[0],
                        self.tint[1],
                        self.tint[2]
                    );
                }
                state.failed += 1;
                return false;
            }
        }
        if !offset[0].is_finite() || offset[0] < -0.05 || offset[0] > 1_000_000.0 {
            if state.fail_logs < 4 {
                state.fail_logs += 1;
                log_msg!(
                    "[V36-FACADE] offset out of range ps={:016X} lod={} offset={:.4}\n",
                    ps,
                    self.lod as i32,
                    offset[0]
                );
            }
            state.failed += 1;
            return false;
        }
        self.tint[0] = self.tint[0].clamp(0.0, 8.0);
        self.tint[1] = self.tint[1].clamp(0.0, 8.0);
        self.tint[2] = self.tint[2].clamp(0.0, 8.0);
        let controls = quantize_facade_controls(
            lights[0].max(0.0),
            intensity[0].max(0.0),
            offset[0].max(0.0),
            self.lod,
        );

        if skip_empty && diagnostic.is_none() {
            // Bounds from the two native room formulas in Mask. The near path
            // still includes the independent positive offset term above 0.4.
            let dark = if self.lod {
                controls[0] <= 0.2 || controls[1] == 0.0 || controls[2] == 0.0
            } else {
                controls[1] == 0.0 && controls[2] <= 0.4
            };
            if dark {
                state.empty_passes += 1;
                return false;
            }
        }

        let mut normal: *mut IDirect3DBaseTexture9 = std::ptr::null_mut();
        let mut noise: *mut IDirect3DBaseTexture9 = std::ptr::null_mut();
        let mut light_map: *mut IDirect3DBaseTexture9 = std::ptr::null_mut();
        valid = succeeded(dev_get_texture(
            self.device,
            if self.lod { 3 } else { 7 },
            &mut normal,
        )) && !normal.is_null()
            && res_get_type(normal) == D3DRTYPE_TEXTURE
            && succeeded(dev_get_texture(self.device, 1, &mut noise))
            && !noise.is_null()
            && res_get_type(noise) == D3DRTYPE_TEXTURE
            && ensure_shader(&mut state, self.device, self.lod);
        if self.lod {
            valid = valid
                && succeeded(dev_get_texture(self.device, 4, &mut light_map))
                && !light_map.is_null()
                && res_get_type(light_map) == D3DRTYPE_TEXTURE;
        }

        let entry_idx = if valid {
            find_or_build_mask(
                &mut state,
                self.device,
                normal as *mut IDirect3DTexture9,
                noise as *mut IDirect3DTexture9,
                light_map as *mut IDirect3DTexture9,
                &controls,
                frame,
            )
        } else {
            None
        };
        if let Some(idx) = entry_idx {
            if skip_empty && state.cache[idx].empty {
                state.empty_passes += 1;
            } else {
                self.mask = state.cache[idx].result;
            }
        }
        if let Some(diag) = diagnostic {
            let _ = writeln!(
                diag,
                "FACADE_MASK frame={} ps={:016X} source={:p} noise={:p} lightMap={:p} controls={:.7},{:.7},{:.7} ready={} lod={} tint={:.7},{:.7},{:.7} fade={:.7}",
                frame,
                ps,
                normal,
                noise,
                light_map,
                controls[0],
                controls[1],
                controls[2],
                (!self.mask.is_null()) as i32,
                self.lod as i32,
                self.tint[0],
                self.tint[1],
                self.tint[2],
                self.tint[3]
            );
        }
        if !self.mask.is_null() {
            com_add_ref(self.mask);
        }
        com_release(normal);
        com_release(noise);
        com_release(light_map);
        if !self.mask.is_null() {
            state.ready += 1;
            return true;
        }
        false
    }

    pub unsafe fn begin(&mut self) -> bool {
        if self.mask.is_null() || self.changed {
            return false;
        }
        let mut valid = succeeded(dev_get_vertex_shader(self.device, &mut self.vertex))
            && succeeded(dev_get_pixel_shader(self.device, &mut self.pixel))
            && succeeded(dev_get_texture(self.device, 0, &mut self.texture))
            && succeeded(dev_get_vertex_shader_constant_f(
                self.device,
                250,
                self.constants.as_mut_ptr(),
                1,
            ))
            && succeeded(dev_get_scissor_rect(self.device, &mut self.scissor))
            && succeeded(dev_get_transform(
                self.device,
                D3DTS_TEXTURE0,
                &mut self.texture_matrix,
            ));
        if self.lod {
            valid = valid
                && succeeded(dev_get_vertex_declaration(
                    self.device,
                    &mut self.declaration,
                ));
        }
        for i in 0..11 {
            if !valid {
                break;
            }
            valid = succeeded(dev_get_render_state(self.device, RS[i], &mut self.render[i]))
                && succeeded(dev_get_sampler_state(
                    self.device,
                    0,
                    SS[i],
                    &mut self.sampler[i],
                ));
        }
        for i in 0..8 {
            if !valid {
                break;
            }
            valid = succeeded(dev_get_texture_stage_state(
                self.device,
                0,
                TS[i],
                &mut self.stages[0][i],
            ));
        }
        for i in [0usize, 3usize] {
            if valid {
                valid = succeeded(dev_get_texture_stage_state(
                    self.device,
                    1,
                    TS[i],
                    &mut self.stages[1][i],
                ));
            }
        }
        if !valid {
            STATE.write().failed += 1;
            return false;
        }

        let (shader, lod_decl) = {
            let state = STATE.read();
            (state.shaders[self.lod as usize], state.lod_color_declaration)
        };

        self.changed = true;
        if self.lod {
            valid = succeeded(dev_set_vertex_declaration(self.device, lod_decl));
        }
        let uv_matrix = D3DMATRIX {
            m: [
                [1.0 / TILES as f32, 0.0, 0.0, 0.0],
                [0.0, 1.0 / TILES as f32, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        };
        let empty = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let bias_bits: DWORD = (-0.00001f32).to_bits();
        let render: [DWORD; 11] = [
            0,
            0,
            1,
            D3DBLEND_SRCALPHA,
            D3DBLEND_ONE,
            D3DBLENDOP_ADD,
            1,
            D3DMCS_COLOR1,
            0,
            1,
            bias_bits,
        ];
        let stages: [DWORD; 8] = [
            if self.lod {
                D3DTOP_MODULATE
            } else {
                D3DTOP_SELECTARG2
            },
            D3DTA_TEXTURE,
            D3DTA_DIFFUSE,
            D3DTOP_MODULATE,
            D3DTA_TEXTURE,
            D3DTA_DIFFUSE,
            0,
            D3DTTFF_COUNT2,
        ];
        let sampler: [DWORD; 11] = [
            D3DTADDRESS_WRAP,
            D3DTADDRESS_WRAP,
            D3DTADDRESS_WRAP,
            0,
            D3DTEXF_LINEAR,
            D3DTEXF_LINEAR,
            D3DTEXF_LINEAR,
            0,
            0,
            1,
            0,
        ];
        for i in 0..11 {
            if !valid {
                break;
            }
            if self.render[i] != render[i] {
                self.changed_render |= 1u32 << i;
                valid = succeeded(dev_set_render_state(self.device, RS[i], render[i]));
            }
            if valid && self.sampler[i] != sampler[i] {
                self.changed_sampler |= 1u32 << i;
                valid = succeeded(dev_set_sampler_state(self.device, 0, SS[i], sampler[i]));
            }
        }
        for i in 0..8 {
            if valid && self.stages[0][i] != stages[i] {
                self.changed_stages[0] |= 1u32 << i;
                valid = succeeded(dev_set_texture_stage_state(self.device, 0, TS[i], stages[i]));
            }
        }
        for i in [0usize, 3usize] {
            if valid && self.stages[1][i] != D3DTOP_DISABLE {
                self.changed_stages[1] |= 1u32 << i;
                valid = succeeded(dev_set_texture_stage_state(
                    self.device,
                    1,
                    TS[i],
                    D3DTOP_DISABLE,
                ));
            }
        }
        valid = valid
            && succeeded(dev_set_scissor_rect(self.device, &empty))
            && succeeded(dev_set_texture(
                self.device,
                0,
                self.mask as *mut IDirect3DBaseTexture9,
            ))
            && succeeded(dev_set_transform(self.device, D3DTS_TEXTURE0, &uv_matrix))
            && succeeded(dev_set_vertex_shader(self.device, shader))
            && succeeded(dev_set_pixel_shader(self.device, std::ptr::null_mut()))
            && succeeded(dev_set_vertex_shader_constant_f(
                self.device,
                250,
                self.tint.as_ptr(),
                1,
            ))
            && self.textures.apply();
        if !valid {
            STATE.write().failed += 1;
            self.restore();
            return false;
        }
        let mut state = STATE.write();
        state.drawn += 1;
        if self.lod {
            state.lod_drawn += 1;
        }
        true
    }

    pub unsafe fn restore(&mut self) {
        if !self.changed {
            return;
        }
        self.textures.restore();
        dev_set_texture(self.device, 0, self.texture);
        dev_set_vertex_shader(self.device, self.vertex);
        dev_set_pixel_shader(self.device, self.pixel);
        dev_set_vertex_shader_constant_f(self.device, 250, self.constants.as_ptr(), 1);
        dev_set_scissor_rect(self.device, &self.scissor);
        dev_set_transform(self.device, D3DTS_TEXTURE0, &self.texture_matrix);
        if self.lod {
            dev_set_vertex_declaration(self.device, self.declaration);
        }
        for i in 0..11 {
            if (self.changed_render & (1u32 << i)) != 0 {
                dev_set_render_state(self.device, RS[i], self.render[i]);
            }
            if (self.changed_sampler & (1u32 << i)) != 0 {
                dev_set_sampler_state(self.device, 0, SS[i], self.sampler[i]);
            }
        }
        for s in 0..2 {
            for i in 0..8 {
                if (self.changed_stages[s] & (1u32 << i)) != 0 {
                    dev_set_texture_stage_state(self.device, s as u32, TS[i], self.stages[s][i]);
                }
            }
        }
        self.changed_render = 0;
        self.changed_sampler = 0;
        self.changed_stages = [0; 2];
        self.changed = false;
    }
}

impl Drop for FacadeGlowDraw {
    fn drop(&mut self) {
        unsafe {
            self.restore();
            com_release(self.mask);
            com_release(self.texture);
            com_release(self.vertex);
            com_release(self.pixel);
            com_release(self.declaration);
        }
    }
}
