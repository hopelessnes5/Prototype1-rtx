// V60 In-Game Immediate-Mode ImGui-Style D3D9 Overlay (`Insert` / `F10`).
//
// Architectural guarantees:
// - Closed = 0 D3D9 draws, 0 StateBlock captures, 0 WndProc interception, 0 input blocking.
// - Rendered at end of frame inside `hooked_present`, inside `enter_internal_draw()` so it
//   bypasses `MaterialDrawScope`, `CameraDrawScope`, `VertexRangeGuard`, and Remix world routing.
// - Wrapped in `IDirect3DStateBlock9` (`Capture` -> 2 batched `XYZRHW` FFP draw calls -> `Apply`).
// - Uses a crisp antialiased system TrueType font (`Segoe UI`, fallback `Arial`, 18 px,
//   Latin + Cyrillic) baked into a `512x512` `D3DPOOL_MANAGED` texture with automatic fallback
//   to the built-in 5x7 bitmap font if GDI or texture creation fails.
// - While open, blocks DirectInput8 mouse, RawInput mouse, `SetCursorPos`, `ClipCursor`, and
//   `ShowCursor` hiding so moving/clicking/scrolling never rotates the game camera, and displays
//   a single responsive Win32 hardware arrow cursor (`IDC_ARROW`).
// - Cleanly yields `Alt+X` to Remix UI (auto-closing this overlay so both menus never fight).
// - Full `invalidate_overlay_device_objects()` releases the StateBlock and font texture on `Reset`.

use crate::bridge::facade_glow::facade_glow_telemetry_snapshot;
use crate::bridge::hooks::{
    enter_internal_draw, invalidate_shadow_render_targets, main_target_dimensions,
};
use crate::bridge::remix_api_client::{
    remix_api_config, remix_api_live_stats, set_remix_api_config,
};
use crate::bridge::render_performance::live_perf_snapshot;
use crate::bridge::submission_diagnostics::{
    query_throttle_counters, query_throttle_enabled, set_query_throttle_enabled,
};
use crate::bridge::texture_bridge::{
    particle_telemetry_snapshot, particles_config, reload_all_ini_settings,
    request_static_ffp_sky_dump, route_facade_glow_enabled, route_window_glow_enabled,
    set_particles_config, set_route_facade_glow_enabled, set_route_window_glow_enabled,
    static_ffp_telemetry_snapshot, texture_bridge_ini_path,
};
use crate::bridge::vertex_range_guard::{
    invalidate_vertex_range_shadow_state, last_reported_vertex_range_stats,
    set_vertex_range_guard_enabled, vertex_range_guard_enabled,
};
use crate::bridge::vram_guard::plugin_vram_snapshot;
use crate::engine::lights::engine_lights_fault_counts;
use crate::engine::visibility::{
    configure_smart360, current_visibility_mode, set_visibility_mode, smart360_config_snapshot,
};
use crate::ffi::d3d9::{
    com_release, d3dcolor_argb, dev_begin_scene, dev_create_state_block, dev_draw_primitive_up,
    dev_end_scene, dev_get_creation_parameters, dev_set_fvf, dev_set_pixel_shader,
    dev_set_render_state, dev_set_sampler_state, dev_set_texture, dev_set_texture_stage_state,
    dev_set_vertex_shader, dev_set_viewport, failed, state_block_apply, state_block_capture,
    D3DBLENDOP_ADD, D3DBLEND_INVSRCALPHA, D3DBLEND_SRCALPHA, D3DCOLOR, D3DCULL_NONE,
    D3DDEVICE_CREATION_PARAMETERS, D3DFVF_DIFFUSE, D3DFVF_TEX1, D3DFVF_XYZRHW, D3DPT_TRIANGLELIST,
    D3DRS_ALPHABLENDENABLE, D3DRS_ALPHATESTENABLE, D3DRS_BLENDOP, D3DRS_COLORWRITEENABLE,
    D3DRS_CULLMODE, D3DRS_DESTBLEND, D3DRS_FOGENABLE, D3DRS_LIGHTING, D3DRS_SCISSORTESTENABLE,
    D3DRS_SRCBLEND, D3DRS_STENCILENABLE, D3DRS_ZENABLE, D3DRS_ZWRITEENABLE, D3DSAMP_ADDRESSU,
    D3DSAMP_ADDRESSV, D3DSAMP_MAGFILTER, D3DSAMP_MINFILTER, D3DSAMP_MIPFILTER,
    D3DSAMP_SRGBTEXTURE, D3DSBT_ALL, D3DTADDRESS_CLAMP, D3DTA_DIFFUSE, D3DTA_TEXTURE,
    D3DTEXF_LINEAR, D3DTEXF_NONE, D3DTEXF_POINT, D3DTOP_DISABLE, D3DTOP_MODULATE,
    D3DTOP_SELECTARG1, D3DTSS_ALPHAARG1, D3DTSS_ALPHAARG2, D3DTSS_ALPHAOP, D3DTSS_COLORARG1,
    D3DTSS_COLORARG2, D3DTSS_COLOROP, D3DTSS_TEXCOORDINDEX, D3DTSS_TEXTURETRANSFORMFLAGS,
    D3DTTFF_DISABLE, D3DVIEWPORT9, D3DZB_FALSE, IDirect3DBaseTexture9, IDirect3DDevice9,
    IDirect3DStateBlock9,
};
use crate::log_msg;
use crate::overlay::input_hook::{
    apply_overlay_arrow_cursor, initialize_input_hooks, query_hardware_cursor_in_backbuffer,
    scale_client_to_backbuffer, set_overlay_input_blocked, shutdown_input_hooks,
    sync_cursor_state_on_wnd_thread, WM_OVERLAY_SYNC_CURSOR,
};
use crate::overlay::ttf_font::{TtfFontAtlas, DEFAULT_FONT_PIXEL_HEIGHT};
use crate::policy::ini_codec::{update_ini_text, IniSettingsBundle};
use crate::sync::SrwLock;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_F10, VK_INSERT, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcA, CallWindowProcW, GetClientRect, GetForegroundWindow, GetWindowThreadProcessId,
    IsWindowUnicode, SetWindowLongA, SetWindowLongW, GWLP_WNDPROC, WM_CHAR, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN,
    WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const WM_INPUT: u32 = 0x00FF;
const WM_MOUSEHWHEEL: u32 = 0x020E;
const HTCLIENT: u32 = 1;

// ============================================================================
// Built-in 5x7 ASCII Bitmap Fallback Font (Used ONLY if System TTF Fails)
// ============================================================================

fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        b':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        b';' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        b'=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        b'/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        b'%' => [0x19, 0x1A, 0x02, 0x04, 0x08, 0x0B, 0x13],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        b'[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        b']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        b'&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        b'|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        b'!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        b'<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        b'>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        b'*' => [0x00, 0x15, 0x0E, 0x1F, 0x0E, 0x15, 0x00],
        _ => [0x00; 7],
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UiVertex {
    x: f32,
    y: f32,
    z: f32,
    rhw: f32,
    color: D3DCOLOR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UiTextVertex {
    x: f32,
    y: f32,
    z: f32,
    rhw: f32,
    color: D3DCOLOR,
    u: f32,
    v: f32,
}

struct DrawList {
    solid_verts: Vec<UiVertex>,
    text_verts: Vec<UiTextVertex>,
}

impl DrawList {
    fn new() -> Self {
        Self {
            solid_verts: Vec::with_capacity(2048),
            text_verts: Vec::with_capacity(4096),
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.solid_verts.clear();
        self.text_verts.clear();
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.solid_verts.is_empty() && self.text_verts.is_empty()
    }

    #[inline]
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: D3DCOLOR) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let x0 = x.round() - 0.5;
        let y0 = y.round() - 0.5;
        let x1 = x0 + w.round();
        let y1 = y0 + h.round();
        let v0 = UiVertex { x: x0, y: y0, z: 0.0, rhw: 1.0, color };
        let v1 = UiVertex { x: x1, y: y0, z: 0.0, rhw: 1.0, color };
        let v2 = UiVertex { x: x1, y: y1, z: 0.0, rhw: 1.0, color };
        let v3 = UiVertex { x: x0, y: y1, z: 0.0, rhw: 1.0, color };
        self.solid_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
    }

    #[inline]
    fn border(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, color: D3DCOLOR) {
        self.rect(x, y, w, t, color);
        self.rect(x, y + h - t, w, t, color);
        self.rect(x, y, t, h, color);
        self.rect(x + w - t, y, t, h, color);
    }

    fn text_bitmap_fallback(&mut self, mut x: f32, y: f32, scale: f32, color: D3DCOLOR, s: &str) {
        let step = 6.0 * scale;
        for ch in s.chars() {
            let b = if ch.is_ascii() { ch as u8 } else { b'?' };
            if b != b' ' {
                let rows = glyph_5x7(b);
                for (r, &bits) in rows.iter().enumerate() {
                    if bits == 0 {
                        continue;
                    }
                    let py = y + (r as f32) * scale;
                    let mut c = 0usize;
                    while c < 5 {
                        if (bits & (1u8 << (4 - c))) != 0 {
                            let start = c;
                            while c < 5 && (bits & (1u8 << (4 - c))) != 0 {
                                c += 1;
                            }
                            self.rect(
                                x + (start as f32) * scale,
                                py,
                                ((c - start) as f32) * scale,
                                scale,
                                color,
                            );
                        } else {
                            c += 1;
                        }
                    }
                }
            }
            x += step;
        }
    }

    fn measure_text(font: Option<&TtfFontAtlas>, scale: f32, s: &str) -> f32 {
        if let Some(f) = font {
            f.measure_width(s, scale)
        } else {
            (s.chars().count() as f32) * 6.0 * (scale * 1.45)
        }
    }

    fn text_height(font: Option<&TtfFontAtlas>, scale: f32) -> f32 {
        if let Some(f) = font {
            f.line_height() * scale
        } else {
            7.0 * (scale * 1.45)
        }
    }

    fn text(
        &mut self,
        font: Option<&TtfFontAtlas>,
        x: f32,
        y: f32,
        scale: f32,
        color: D3DCOLOR,
        s: &str,
    ) {
        let Some(atlas) = font else {
            self.text_bitmap_fallback(x, y + 3.0, scale * 1.45, color, s);
            return;
        };
        let mut pen_x = x.round();
        let base_y = y.round();
        for ch in s.chars() {
            let Some(g) = atlas.glyph(ch) else {
                continue;
            };
            if g.w > 0.0 && g.h > 0.0 {
                let gx0 = (pen_x + g.x_off * scale).round() - 0.5;
                let gy0 = (base_y + g.y_off * scale).round() - 0.5;
                let gx1 = gx0 + (g.w * scale).round();
                let gy1 = gy0 + (g.h * scale).round();
                let v0 = UiTextVertex { x: gx0, y: gy0, z: 0.0, rhw: 1.0, color, u: g.u0, v: g.v0 };
                let v1 = UiTextVertex { x: gx1, y: gy0, z: 0.0, rhw: 1.0, color, u: g.u1, v: g.v0 };
                let v2 = UiTextVertex { x: gx1, y: gy1, z: 0.0, rhw: 1.0, color, u: g.u1, v: g.v1 };
                let v3 = UiTextVertex { x: gx0, y: gy1, z: 0.0, rhw: 1.0, color, u: g.u0, v: g.v1 };
                self.text_verts.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
            }
            pen_x += g.advance * scale;
        }
    }

    unsafe fn flush(&self, dev: *mut IDirect3DDevice9, font: Option<&TtfFontAtlas>) {
        // Pass 1: Solid untextured UI panels/borders/controls.
        if !self.solid_verts.is_empty() {
            let _ = dev_set_texture(dev, 0, std::ptr::null_mut());
            let _ = dev_set_fvf(dev, D3DFVF_XYZRHW | D3DFVF_DIFFUSE);
            let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_COLOROP, D3DTOP_SELECTARG1);
            let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_COLORARG1, D3DTA_DIFFUSE);
            let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_ALPHAOP, D3DTOP_SELECTARG1);
            let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_ALPHAARG1, D3DTA_DIFFUSE);
            let mut offset = 0usize;
            const BATCH_VERTS: usize = 8192 * 3;
            while offset < self.solid_verts.len() {
                let chunk = (self.solid_verts.len() - offset).min(BATCH_VERTS);
                let tris = (chunk / 3) as u32;
                if tris == 0 {
                    break;
                }
                let _ = dev_draw_primitive_up(
                    dev,
                    D3DPT_TRIANGLELIST,
                    tris,
                    self.solid_verts.as_ptr().add(offset).cast::<c_void>(),
                    std::mem::size_of::<UiVertex>() as u32,
                );
                offset += (tris as usize) * 3;
            }
        }

        // Pass 2: Textured antialiased TrueType glyph quads.
        if !self.text_verts.is_empty() {
            if let Some(atlas) = font {
                let tex = atlas.texture() as *mut IDirect3DBaseTexture9;
                if !tex.is_null() {
                    let _ = dev_set_texture(dev, 0, tex);
                    let _ = dev_set_fvf(dev, D3DFVF_XYZRHW | D3DFVF_DIFFUSE | D3DFVF_TEX1);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_COLOROP, D3DTOP_MODULATE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_COLORARG1, D3DTA_TEXTURE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_COLORARG2, D3DTA_DIFFUSE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_ALPHAOP, D3DTOP_MODULATE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_ALPHAARG1, D3DTA_TEXTURE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_ALPHAARG2, D3DTA_DIFFUSE);
                    let _ = dev_set_texture_stage_state(dev, 0, D3DTSS_TEXCOORDINDEX, 0);
                    let _ = dev_set_texture_stage_state(
                        dev,
                        0,
                        D3DTSS_TEXTURETRANSFORMFLAGS,
                        D3DTTFF_DISABLE,
                    );
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_MINFILTER, D3DTEXF_POINT);
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR);
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_MIPFILTER, D3DTEXF_NONE);
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_ADDRESSU, D3DTADDRESS_CLAMP);
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_ADDRESSV, D3DTADDRESS_CLAMP);
                    let _ = dev_set_sampler_state(dev, 0, D3DSAMP_SRGBTEXTURE, 0);

                    let mut offset = 0usize;
                    const BATCH_VERTS: usize = 8192 * 3;
                    while offset < self.text_verts.len() {
                        let chunk = (self.text_verts.len() - offset).min(BATCH_VERTS);
                        let tris = (chunk / 3) as u32;
                        if tris == 0 {
                            break;
                        }
                        let _ = dev_draw_primitive_up(
                            dev,
                            D3DPT_TRIANGLELIST,
                            tris,
                            self.text_verts.as_ptr().add(offset).cast::<c_void>(),
                            std::mem::size_of::<UiTextVertex>() as u32,
                        );
                        offset += (tris as usize) * 3;
                    }
                    let _ = dev_set_texture(dev, 0, std::ptr::null_mut());
                }
            }
        }
    }
}

// ============================================================================
// Persistent Overlay State & Win32 WndProc Subclassing
// ============================================================================

static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static SUBCLASSED_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static HWND_IS_UNICODE: AtomicBool = AtomicBool::new(false);

struct OverlayInput {
    mouse_x: f32,
    mouse_y: f32,
    left_down: bool,
    left_pressed: bool,
    left_released: bool,
}

impl Default for OverlayInput {
    fn default() -> Self {
        Self {
            mouse_x: 380.0,
            mouse_y: 260.0,
            left_down: false,
            left_pressed: false,
            left_released: false,
        }
    }
}

struct OverlayState {
    win_x: f32,
    win_y: f32,
    win_w: f32,
    win_h: f32,
    active_tab: usize,
    dragging: bool,
    drag_off_x: f32,
    drag_off_y: f32,
    active_slider_id: u32,
    status_msg: String,
    hotkeys_need_resync: bool,
    hotkey_prev_ins: bool,
    hotkey_prev_f10: bool,
    state_block: *mut IDirect3DStateBlock9,
    font_atlas: Option<TtfFontAtlas>,
    font_init_attempted: bool,
    draw_list: DrawList,
    input: OverlayInput,
}

unsafe impl Send for OverlayState {}

impl OverlayState {
    fn new() -> Self {
        Self {
            win_x: 48.0,
            win_y: 44.0,
            win_w: 800.0,
            win_h: 668.0,
            active_tab: 0,
            dragging: false,
            drag_off_x: 0.0,
            drag_off_y: 0.0,
            active_slider_id: 0,
            status_msg: String::from("Готово • Insert / F10: меню • F9: перезагрузка INI"),
            hotkeys_need_resync: false,
            hotkey_prev_ins: false,
            hotkey_prev_f10: false,
            state_block: std::ptr::null_mut(),
            font_atlas: None,
            font_init_attempted: false,
            draw_list: DrawList::new(),
            input: OverlayInput::default(),
        }
    }
}

static OVERLAY: SrwLock<Option<OverlayState>> = SrwLock::new(None);

fn with_overlay<R>(f: impl FnOnce(&mut OverlayState) -> R) -> R {
    let mut guard = OVERLAY.write();
    let st = guard.get_or_insert_with(OverlayState::new);
    f(st)
}

#[inline]
pub fn is_overlay_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}

fn set_menu_open(open: bool) {
    let was = MENU_OPEN.swap(open, Ordering::AcqRel);
    if was == open {
        return;
    }
    if !open {
        with_overlay(|st| {
            st.dragging = false;
            st.active_slider_id = 0;
            st.input.left_down = false;
            st.input.left_pressed = false;
            st.input.left_released = false;
        });
    }
    unsafe { set_overlay_input_blocked(open) };
}

fn toggle_menu() {
    let cur = MENU_OPEN.load(Ordering::Acquire);
    set_menu_open(!cur);
}

#[inline]
fn lparam_scaled_xy(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let cx = (lp as i32 & 0xFFFF) as i16 as f32;
    let cy = ((lp as i32 >> 16) & 0xFFFF) as i16 as f32;
    let (bw, bh) = main_target_dimensions();
    let sw = if bw != 0 { bw as f32 } else { 1920.0 };
    let sh = if bh != 0 { bh as f32 } else { 1080.0 };
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if !hwnd.is_null() && unsafe { GetClientRect(hwnd, &mut rc) } != 0 {
        let cw = (rc.right - rc.left) as f32;
        let ch = (rc.bottom - rc.top) as f32;
        scale_client_to_backbuffer(cx, cy, cw, ch, sw, sh)
    } else {
        (cx, cy)
    }
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_OVERLAY_SYNC_CURSOR {
        sync_cursor_state_on_wnd_thread();
        return 0;
    }

    let call_orig = || -> LRESULT {
        let orig = ORIG_WNDPROC.load(Ordering::Acquire);
        if orig == 0 {
            return 0;
        }
        let proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT> =
            std::mem::transmute(orig);
        if HWND_IS_UNICODE.load(Ordering::Relaxed) {
            CallWindowProcW(proc, hwnd, msg, wparam, lparam)
        } else {
            CallWindowProcA(proc, hwnd, msg, wparam, lparam)
        }
    };

    // Never interfere with Remix Alt+X hotkey — cleanly yield and close our menu if open.
    let alt_down = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && alt_down {
        if (wparam as u8).eq_ignore_ascii_case(&b'X') {
            if MENU_OPEN.load(Ordering::Relaxed) {
                set_menu_open(false);
            }
            return call_orig();
        }
    }

    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && !alt_down {
        let vk = wparam as u16;
        if vk == VK_INSERT || vk == VK_F10 {
            let repeat = ((lparam as usize) & (1usize << 30)) != 0;
            if !repeat {
                toggle_menu();
            }
            return 0;
        }
        if vk == VK_ESCAPE && MENU_OPEN.load(Ordering::Relaxed) {
            set_menu_open(false);
            return 0;
        }
    }

    // When closed, 0% interception — pass everything straight to Prototype / Remix.
    if !MENU_OPEN.load(Ordering::Relaxed) {
        return call_orig();
    }

    match msg {
        WM_SETCURSOR => {
            if (lparam as u32 & 0xFFFF) == HTCLIENT {
                sync_cursor_state_on_wnd_thread();
                apply_overlay_arrow_cursor();
                return 1;
            }
            call_orig()
        }
        WM_MOUSEMOVE => {
            let (mx, my) = lparam_scaled_xy(hwnd, lparam);
            with_overlay(|st| {
                st.input.mouse_x = mx;
                st.input.mouse_y = my;
            });
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (mx, my) = lparam_scaled_xy(hwnd, lparam);
            with_overlay(|st| {
                st.input.mouse_x = mx;
                st.input.mouse_y = my;
                st.input.left_down = true;
                st.input.left_pressed = true;
            });
            0
        }
        WM_LBUTTONUP => {
            let (mx, my) = lparam_scaled_xy(hwnd, lparam);
            with_overlay(|st| {
                st.input.mouse_x = mx;
                st.input.mouse_y = my;
                st.input.left_down = false;
                st.input.left_released = true;
            });
            0
        }
        WM_RBUTTONDOWN
        | WM_RBUTTONUP
        | WM_RBUTTONDBLCLK
        | WM_MBUTTONDOWN
        | WM_MBUTTONUP
        | WM_XBUTTONDOWN
        | WM_XBUTTONUP
        | WM_MOUSEWHEEL
        | WM_MOUSEHWHEEL
        | WM_INPUT => 0,
        WM_KEYDOWN | WM_KEYUP | WM_CHAR if !alt_down => 0,
        _ => call_orig(),
    }
}

pub unsafe fn initialize_overlay(dev: *mut IDirect3DDevice9) {
    if dev.is_null() || !SUBCLASSED_HWND.load(Ordering::Acquire).is_null() {
        return;
    }
    let mut params = D3DDEVICE_CREATION_PARAMETERS::default();
    if failed(dev_get_creation_parameters(dev, &mut params)) || params.h_focus_window.is_null() {
        return;
    }
    let hwnd = params.h_focus_window;
    let unicode = IsWindowUnicode(hwnd) != 0;
    HWND_IS_UNICODE.store(unicode, Ordering::Release);
    let wndproc_ptr = overlay_wndproc as *const () as usize as i32;
    let prev = if unicode {
        SetWindowLongW(hwnd, GWLP_WNDPROC, wndproc_ptr) as isize
    } else {
        SetWindowLongA(hwnd, GWLP_WNDPROC, wndproc_ptr) as isize
    };
    if prev != 0 {
        ORIG_WNDPROC.store(prev, Ordering::Release);
        SUBCLASSED_HWND.store(hwnd, Ordering::Release);
        initialize_input_hooks(hwnd);
        log_msg!(
            "[V60-OVERLAY] In-game menu ready (Insert / F10) hwnd={:p} unicode={}\n",
            hwnd,
            unicode as i32
        );
    }
}

pub unsafe fn invalidate_overlay_device_objects() {
    with_overlay(|st| {
        if !st.state_block.is_null() {
            com_release(st.state_block);
            st.state_block = std::ptr::null_mut();
        }
        if let Some(mut font) = st.font_atlas.take() {
            font.release();
        }
        st.font_init_attempted = false;
    });
}

pub unsafe fn shutdown_overlay() {
    set_menu_open(false);
    invalidate_overlay_device_objects();
    shutdown_input_hooks();
    let hwnd = SUBCLASSED_HWND.swap(std::ptr::null_mut(), Ordering::AcqRel);
    let orig = ORIG_WNDPROC.swap(0, Ordering::AcqRel);
    if !hwnd.is_null() && orig != 0 {
        if HWND_IS_UNICODE.load(Ordering::Relaxed) {
            SetWindowLongW(hwnd, GWLP_WNDPROC, orig as i32);
        } else {
            SetWindowLongA(hwnd, GWLP_WNDPROC, orig as i32);
        }
    }
}

// ============================================================================
// Immediate-Mode Widgets & 4 Tabs
// ============================================================================

const COL_BG: D3DCOLOR = d3dcolor_argb(236, 16, 20, 28);
const COL_HEADER: D3DCOLOR = d3dcolor_argb(248, 25, 33, 48);
const COL_BORDER: D3DCOLOR = d3dcolor_argb(255, 72, 110, 168);
const COL_TAB: D3DCOLOR = d3dcolor_argb(234, 30, 38, 54);
const COL_TAB_ACT: D3DCOLOR = d3dcolor_argb(255, 52, 104, 186);
const COL_TAB_HOV: D3DCOLOR = d3dcolor_argb(245, 44, 62, 94);
const COL_TEXT: D3DCOLOR = d3dcolor_argb(255, 238, 242, 248);
const COL_DIM: D3DCOLOR = d3dcolor_argb(255, 164, 178, 200);
const COL_ACCENT: D3DCOLOR = d3dcolor_argb(255, 92, 182, 255);
const COL_OK: D3DCOLOR = d3dcolor_argb(255, 78, 218, 132);
const COL_WARN: D3DCOLOR = d3dcolor_argb(255, 246, 194, 72);
const COL_DANGER: D3DCOLOR = d3dcolor_argb(255, 212, 68, 74);
const COL_BTN: D3DCOLOR = d3dcolor_argb(242, 40, 52, 74);
const COL_BTN_HOV: D3DCOLOR = d3dcolor_argb(255, 58, 80, 118);
const COL_TRACK: D3DCOLOR = d3dcolor_argb(255, 32, 40, 56);
const COL_PANEL: D3DCOLOR = d3dcolor_argb(180, 22, 28, 40);

#[inline]
fn point_in(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32) -> bool {
    px >= x && px <= x + w && py >= y && py <= y + h
}

struct UiCtx<'a> {
    dl: &'a mut DrawList,
    font: Option<&'a TtfFontAtlas>,
    mx: f32,
    my: f32,
    down: bool,
    clicked: bool,
    active_slider: &'a mut u32,
    next_id: u32,
}

impl<'a> UiCtx<'a> {
    fn alloc_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    fn text(&mut self, x: f32, y: f32, scale: f32, color: D3DCOLOR, s: &str) {
        self.dl.text(self.font, x, y, scale, color, s);
    }

    fn button(&mut self, x: f32, y: f32, w: f32, h: f32, label: &str, fill: D3DCOLOR) -> bool {
        let hov = point_in(self.mx, self.my, x, y, w, h);
        let bg = if hov { COL_BTN_HOV } else { fill };
        self.dl.rect(x, y, w, h, bg);
        self.dl.border(x, y, w, h, 1.0, COL_BORDER);
        let tw = DrawList::measure_text(self.font, 0.94, label);
        let th = DrawList::text_height(self.font, 0.94);
        let tx = x + ((w - tw) * 0.5).max(8.0);
        let ty = y + (h - th) * 0.5;
        self.dl.text(self.font, tx, ty, 0.94, COL_TEXT, label);
        hov && self.clicked
    }

    fn checkbox(&mut self, x: f32, y: f32, w: f32, label: &str, val: &mut bool) -> bool {
        let h = 24.0;
        let hov = point_in(self.mx, self.my, x, y, w, h);
        if hov {
            self.dl.rect(x, y, w, h, d3dcolor_argb(85, 72, 110, 168));
        }
        let bx = x + 4.0;
        let by = y + 4.0;
        let bs = 16.0;
        self.dl.rect(bx, by, bs, bs, COL_TRACK);
        self.dl.border(bx, by, bs, bs, 1.0, COL_BORDER);
        if *val {
            self.dl.rect(bx + 3.0, by + 3.0, bs - 6.0, bs - 6.0, COL_OK);
        }
        let th = DrawList::text_height(self.font, 0.95);
        self.dl
            .text(self.font, x + 28.0, y + (h - th) * 0.5, 0.95, COL_TEXT, label);
        if hov && self.clicked {
            *val = !*val;
            return true;
        }
        false
    }

    fn slider_f32(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        val: &mut f32,
        min: f32,
        max: f32,
    ) -> bool {
        let id = self.alloc_id();
        let h = 24.0;
        let label_w = w * 0.44;
        let track_x = x + label_w;
        let track_w = w - label_w - 76.0;
        let track_y = y + 6.0;
        let track_h = 12.0;

        let th = DrawList::text_height(self.font, 0.92);
        self.dl
            .text(self.font, x + 4.0, y + (h - th) * 0.5, 0.92, COL_TEXT, label);
        self.dl.rect(track_x, track_y, track_w, track_h, COL_TRACK);
        self.dl.border(track_x, track_y, track_w, track_h, 1.0, COL_BORDER);

        let hov = point_in(self.mx, self.my, track_x - 4.0, y, track_w + 8.0, h);
        let mut changed = false;
        if hov && self.clicked {
            *self.active_slider = id;
        }
        if *self.active_slider == id && self.down {
            let t = ((self.mx - track_x) / track_w.max(1.0)).clamp(0.0, 1.0);
            let new_v = min + t * (max - min);
            if (new_v - *val).abs() > 1e-4 {
                *val = new_v;
                changed = true;
            }
        }

        let frac = ((*val - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
        self.dl.rect(
            track_x + 1.0,
            track_y + 1.0,
            (track_w - 2.0) * frac,
            track_h - 2.0,
            COL_TAB_ACT,
        );
        let knob_x = track_x + frac * (track_w - 8.0);
        self.dl
            .rect(knob_x, track_y - 2.0, 8.0, track_h + 4.0, COL_ACCENT);

        let vtxt = format!("{:.2}", *val);
        self.dl.text(
            self.font,
            track_x + track_w + 10.0,
            y + (h - th) * 0.5,
            0.92,
            COL_ACCENT,
            &vtxt,
        );
        changed
    }

    fn slider_u32(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        val: &mut u32,
        min: u32,
        max: u32,
    ) -> bool {
        let mut f = *val as f32;
        let changed = self.slider_f32(x, y, w, label, &mut f, min as f32, max as f32);
        if changed {
            *val = f.round().clamp(min as f32, max as f32) as u32;
        }
        changed
    }
}

fn current_settings_bundle() -> IniSettingsBundle {
    IniSettingsBundle {
        visibility_mode: current_visibility_mode(),
        smart360: smart360_config_snapshot(),
        particles: particles_config(),
        remix_api: remix_api_config(),
        route_facade_glow: route_facade_glow_enabled(),
        route_window_glow: route_window_glow_enabled(),
        fix_vertex_buffer_range: vertex_range_guard_enabled(),
        throttle_query_get_data: query_throttle_enabled(),
    }
}

fn apply_settings_bundle(b: &IniSettingsBundle) {
    configure_smart360(b.smart360);
    set_visibility_mode(b.visibility_mode);
    set_particles_config(b.particles);
    set_remix_api_config(b.remix_api);
    set_route_facade_glow_enabled(b.route_facade_glow);
    set_route_window_glow_enabled(b.route_window_glow);
    set_vertex_range_guard_enabled(b.fix_vertex_buffer_range);
    set_query_throttle_enabled(b.throttle_query_get_data);
}

fn save_ini(path: &Path, settings: &IniSettingsBundle) -> io::Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(path) {
            Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(metadata_error) => return Err(metadata_error),
            Ok(_) => return Err(error),
        },
        Err(error) => return Err(error),
    };
    let (bom, existing) = match existing.strip_prefix('\u{feff}') {
        Some(text) => ("\u{feff}", text),
        None => ("", existing.as_str()),
    };
    let updated = update_ini_text(existing, settings);

    static NEXT_TEMP_ID: AtomicU32 = AtomicU32::new(0);
    let (temp_path, mut temp) = loop {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let temp_path = path.with_extension(format!("ini.{}.{id}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let written = temp
        .write_all(bom.as_bytes())
        .and_then(|()| temp.write_all(updated.as_bytes()))
        .and_then(|()| temp.sync_all());
    drop(temp);
    let result = written.and_then(|()| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod ini_save_safety_tests {
    use super::*;

    #[test]
    fn unreadable_text_is_preserved_and_utf8_bom_survives() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target")
            .join(format!("ini-save-test-{}-{}.ini", std::process::id(), unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() }));
        let mut file = OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        let invalid = b"[User]\ncomment=\xff\n";
        file.write_all(invalid).unwrap();
        drop(file);
        assert!(save_ini(&path, &IniSettingsBundle::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), invalid);
        fs::write(&path, b"\xef\xbb\xbf[User]\nkeep=value\n").unwrap();
        save_ini(&path, &IniSettingsBundle::default()).unwrap();
        let result = fs::read(&path).unwrap();
        assert!(result.starts_with(b"\xef\xbb\xbf"));
        assert!(String::from_utf8(result).unwrap().contains("keep=value"));
        fs::remove_file(path).unwrap();
    }
}

fn save_current_to_ini() -> String {
    let path = texture_bridge_ini_path();
    if path.is_empty() {
        return String::from("INI path unavailable");
    }
    match save_ini(Path::new(&path), &current_settings_bundle()) {
        Ok(()) => {
            log_msg!("[V60-UI] Saved settings to {}\n", path);
            String::from("Сохранено в prototype_rtx.ini")
        }
        Err(e) => {
            log_msg!("[V60-UI] Failed to save INI: {}\n", e);
            format!("Ошибка сохранения: {}", e)
        }
    }
}

fn poll_fallback_hotkeys(st: &mut OverlayState) -> bool {
    let mut foreground_pid = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut foreground_pid);
    }
    if foreground_pid != std::process::id() {
        st.hotkeys_need_resync = true;
        return false;
    }
    let alt = (unsafe { GetAsyncKeyState(VK_MENU as i32) } as u16 & 0x8000) != 0;
    let ins_now = (unsafe { GetAsyncKeyState(VK_INSERT as i32) } as u16 & 0x8000) != 0;
    let f10_now = (unsafe { GetAsyncKeyState(VK_F10 as i32) } as u16 & 0x8000) != 0;
    let ins_edge = ins_now && !st.hotkey_prev_ins;
    let f10_edge = f10_now && !st.hotkey_prev_f10;
    st.hotkey_prev_ins = ins_now;
    st.hotkey_prev_f10 = f10_now;
    let resync = std::mem::take(&mut st.hotkeys_need_resync);
    !resync && !alt && (ins_edge || f10_edge)
}

fn build_overlay_ui(st: &mut OverlayState, screen_w: f32, screen_h: f32) -> bool {
    // Clamp window cleanly inside smaller viewports while staying crisp & roomy at 1080p/1440p.
    st.win_w = 800.0f32.min((screen_w - 24.0).max(520.0));
    st.win_h = 668.0f32.min((screen_h - 24.0).max(460.0));
    st.win_x = st.win_x.clamp(8.0, (screen_w - st.win_w - 8.0).max(8.0));
    st.win_y = st.win_y.clamp(8.0, (screen_h - st.win_h - 8.0).max(8.0));

    let mx = st.input.mouse_x.clamp(0.0, screen_w);
    let my = st.input.mouse_y.clamp(0.0, screen_h);
    let down = st.input.left_down;
    let clicked = st.input.left_pressed;
    let released = st.input.left_released;
    st.input.left_pressed = false;
    st.input.left_released = false;

    if released || !down {
        st.dragging = false;
        st.active_slider_id = 0;
    }

    let title_h = 34.0;
    let close_x = st.win_x + st.win_w - 30.0;
    let close_y = st.win_y + 5.0;
    let close_hov = point_in(mx, my, close_x, close_y, 24.0, 24.0);
    if close_hov && clicked {
        return true; // request clean close outside lock
    }

    if clicked && point_in(mx, my, st.win_x, st.win_y, st.win_w - 36.0, title_h) {
        st.dragging = true;
        st.drag_off_x = mx - st.win_x;
        st.drag_off_y = my - st.win_y;
    }
    if st.dragging && down {
        st.win_x = (mx - st.drag_off_x).clamp(8.0, (screen_w - st.win_w - 8.0).max(8.0));
        st.win_y = (my - st.drag_off_y).clamp(8.0, (screen_h - st.win_h - 8.0).max(8.0));
    }

    let wx = st.win_x;
    let wy = st.win_y;
    let ww = st.win_w;
    let wh = st.win_h;
    let font = st.font_atlas.as_ref();

    st.draw_list.clear();
    // Window frame & title bar
    st.draw_list.rect(wx, wy, ww, wh, COL_BG);
    st.draw_list.rect(wx, wy, ww, title_h, COL_HEADER);
    st.draw_list.border(wx, wy, ww, wh, 1.5, COL_BORDER);
    let title_th = DrawList::text_height(font, 1.04);
    st.draw_list.text(
        font,
        wx + 14.0,
        wy + (title_h - title_th) * 0.5,
        1.04,
        COL_ACCENT,
        "Prototype RTX Compatibility V60  [Insert / F10]",
    );
    st.draw_list.rect(
        close_x,
        close_y,
        24.0,
        24.0,
        if close_hov { COL_DANGER } else { COL_TAB },
    );
    st.draw_list.border(close_x, close_y, 24.0, 24.0, 1.0, COL_BORDER);
    let xw = DrawList::measure_text(font, 1.0, "×");
    let xh = DrawList::text_height(font, 1.0);
    st.draw_list.text(
        font,
        close_x + (24.0 - xw) * 0.5,
        close_y + (24.0 - xh) * 0.5,
        1.0,
        COL_TEXT,
        "×",
    );

    // 4-Tab Bar
    const TABS: [&str; 4] = [
        "1: Remix API & Stage 0",
        "2: Мир и Smart 360°",
        "3: Частицы",
        "4: Диагностика и INI",
    ];
    let tab_y = wy + title_h + 8.0;
    let tab_h = 30.0;
    let tab_w = (ww - 28.0 - 18.0) / 4.0;
    for (i, label) in TABS.iter().enumerate() {
        let tx = wx + 14.0 + (i as f32) * (tab_w + 6.0);
        let hov = point_in(mx, my, tx, tab_y, tab_w, tab_h);
        if hov && clicked {
            st.active_tab = i;
        }
        let col = if st.active_tab == i {
            COL_TAB_ACT
        } else if hov {
            COL_TAB_HOV
        } else {
            COL_TAB
        };
        st.draw_list.rect(tx, tab_y, tab_w, tab_h, col);
        st.draw_list.border(tx, tab_y, tab_w, tab_h, 1.0, COL_BORDER);
        let tw = DrawList::measure_text(font, 0.94, label);
        let th = DrawList::text_height(font, 0.94);
        st.draw_list.text(
            font,
            tx + ((tab_w - tw) * 0.5).max(6.0),
            tab_y + (tab_h - th) * 0.5,
            0.94,
            COL_TEXT,
            label,
        );
    }

    let content_x = wx + 16.0;
    let mut y = tab_y + tab_h + 14.0;
    let content_w = ww - 32.0;
    let col_w = (content_w - 14.0) * 0.5;
    let col2_x = content_x + col_w + 14.0;

    let mut ui = UiCtx {
        dl: &mut st.draw_list,
        font,
        mx,
        my,
        down,
        clicked,
        active_slider: &mut st.active_slider_id,
        next_id: 1,
    };

    match st.active_tab {
        0 => {
            // TAB 1: Remix API, Stage 0 Static FFP Bypass & Lights
            let mut cfg = remix_api_config();
            let mut dirty = false;

            ui.text(content_x, y, 0.96, COL_ACCENT, "V60 Stage 0 — FFP Static Bypass (A/B тест)");
            y += 22.0;
            ui.dl.rect(content_x, y, content_w, 30.0, COL_PANEL);
            ui.dl.border(content_x, y, content_w, 30.0, 1.0, COL_BORDER);
            dirty |= ui.checkbox(
                content_x + 4.0,
                y + 3.0,
                content_w - 8.0,
                "StaticFfpBypass (SetVS=NULL + SetPS=NULL для чистой статики города)",
                &mut cfg.static_ffp_bypass,
            );
            y += 38.0;

            ui.text(content_x, y, 0.96, COL_ACCENT, "Категории Remix API 1.0.0");
            y += 22.0;
            dirty |= ui.checkbox(content_x, y, col_w, "ApiCameraEnabled", &mut cfg.api_camera_enabled);
            dirty |= ui.checkbox(col2_x, y, col_w, "ApiCameraCutEnabled", &mut cfg.api_camera_cut_enabled);
            y += 26.0;
            dirty |= ui.checkbox(content_x, y, col_w, "ApiLightsEnabled", &mut cfg.api_lights_enabled);
            dirty |= ui.checkbox(col2_x, y, col_w, "ApiAtmosphereEnabled", &mut cfg.api_atmosphere_enabled);
            y += 26.0;
            dirty |= ui.checkbox(
                content_x,
                y,
                col_w,
                "SuppressNativePointPass",
                &mut cfg.lights_suppress_native_point_pass,
            );
            dirty |= ui.checkbox(
                col2_x,
                y,
                col_w,
                "SplitVehicleHeadlights",
                &mut cfg.lights_split_vehicle_headlights,
            );
            y += 26.0;
            dirty |= ui.checkbox(content_x, y, col_w, "SyncFog", &mut cfg.atmosphere_sync_fog);
            dirty |= ui.checkbox(col2_x, y, col_w, "SyncColorGrade", &mut cfg.atmosphere_sync_color_grade);
            y += 32.0;

            ui.text(content_x, y, 0.96, COL_ACCENT, "Настройка света и атмосферы");
            y += 22.0;
            dirty |= ui.slider_u32(content_x, y, content_w, "LightsMaxCount", &mut cfg.lights_max_count, 0, 128);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "LightsRadius (m)", &mut cfg.lights_radius, 30.0, 260.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "RearLightsRadius (m)", &mut cfg.rear_lights_radius, 0.0, 180.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "PointIntensityScale", &mut cfg.point_light_intensity_scale, 0.1, 4.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "SpotIntensityScale", &mut cfg.spot_light_intensity_scale, 0.1, 4.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "PointRadiusScale", &mut cfg.point_light_radius_scale, 0.2, 3.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "SpotRadiusScale", &mut cfg.spot_light_radius_scale, 0.2, 3.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "VolumetricScale", &mut cfg.light_volumetric_scale, 0.0, 4.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "FogColorStrength", &mut cfg.atmosphere_fog_color_strength, 0.0, 2.0);
            y += 27.0;
            dirty |= ui.slider_f32(content_x, y, content_w, "GradeStrength", &mut cfg.atmosphere_grade_strength, 0.0, 1.0);
            if dirty {
                set_remix_api_config(cfg);
            }
        }
        1 => {
            // TAB 2: World, Windows & Smart 360° (all culling controls live here / in INI)
            let mode = current_visibility_mode();
            ui.text(content_x, y, 0.96, COL_ACCENT, "Режим отсечения видимости (меню / INI)");
            y += 24.0;
            let bw = (content_w - 16.0) / 3.0;
            if ui.button(
                content_x,
                y,
                bw,
                30.0,
                "Mode 0: Native",
                if mode == 0 { COL_TAB_ACT } else { COL_BTN },
            ) {
                set_visibility_mode(0);
            }
            if ui.button(
                content_x + bw + 8.0,
                y,
                bw,
                30.0,
                "Mode 4: Smart 360°",
                if mode == 4 { COL_TAB_ACT } else { COL_BTN },
            ) {
                set_visibility_mode(4);
            }
            if ui.button(
                content_x + 2.0 * (bw + 8.0),
                y,
                bw,
                30.0,
                "Mode 3: Full 360°",
                if mode == 3 { COL_TAB_ACT } else { COL_BTN },
            ) {
                set_visibility_mode(3);
            }
            y += 40.0;

            let mut s360 = smart360_config_snapshot();
            let mut s_dirty = false;
            ui.text(content_x, y, 0.96, COL_ACCENT, "Smart 360°, окна и совместимость");
            y += 24.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "Smart360Enabled", &mut s360.enabled);
            s_dirty |= ui.checkbox(col2_x, y, col_w, "NativeShadowOpt", &mut s360.native_shadow_optimization);
            y += 26.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "DepthPassOpt", &mut s360.depth_pass_optimization);
            s_dirty |= ui.checkbox(col2_x, y, col_w, "OffscreenDepthSkip", &mut s360.offscreen_depth_skip);
            y += 26.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "CullRearParticles", &mut s360.cull_rear_particles);
            s_dirty |= ui.checkbox(col2_x, y, col_w, "SunAwareShadows", &mut s360.sun_aware);
            y += 26.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "PreserveReflections", &mut s360.preserve_reflections);
            s_dirty |= ui.checkbox(col2_x, y, col_w, "PreserveLights", &mut s360.preserve_lights);
            y += 26.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "PreserveEmissives", &mut s360.preserve_emissives);
            s_dirty |= ui.checkbox(col2_x, y, col_w, "ArchitectureLOD", &mut s360.architecture_lod);
            y += 26.0;
            s_dirty |= ui.checkbox(content_x, y, col_w, "EmissiveLOD", &mut s360.emissive_lod);
            let mut fac_on = route_facade_glow_enabled();
            if ui.checkbox(col2_x, y, col_w, "RouteFacadeGlow", &mut fac_on) {
                set_route_facade_glow_enabled(fac_on);
            }
            y += 26.0;
            let mut win_on = route_window_glow_enabled();
            if ui.checkbox(content_x, y, col_w, "RouteWindowGlow", &mut win_on) {
                set_route_window_glow_enabled(win_on);
            }
            let mut vrg_on = vertex_range_guard_enabled();
            if ui.checkbox(col2_x, y, col_w, "FixVertexBufferRange", &mut vrg_on) {
                set_vertex_range_guard_enabled(vrg_on);
            }
            y += 26.0;

            s_dirty |= ui.slider_f32(content_x, y, content_w, "NearDistance (m)", &mut s360.near_distance, 20.0, 120.0);
            y += 28.0;
            s_dirty |= ui.slider_f32(content_x, y, content_w, "MediumDistance (m)", &mut s360.medium_distance, 60.0, 300.0);
            y += 28.0;
            s_dirty |= ui.slider_f32(content_x, y, content_w, "FarDistance (m)", &mut s360.far_distance, 150.0, 600.0);
            y += 28.0;
            s_dirty |= ui.slider_f32(content_x, y, content_w, "Hysteresis", &mut s360.hysteresis, 0.0, 0.40);
            if s_dirty {
                configure_smart360(s360);
            }
        }
        2 => {
            // TAB 3: Particles
            let mut pcfg = particles_config();
            let mut p_dirty = false;
            ui.text(content_x, y, 0.96, COL_ACCENT, "Оптимизация частиц (ранний пропуск)");
            y += 26.0;
            let all_off = pcfg.all_heavy_disabled();
            if ui.button(
                content_x,
                y,
                content_w,
                34.0,
                if all_off {
                    "Вернуть сбалансированные частицы (сейчас все тяжёлые отключены)"
                } else {
                    "Отключить все тяжёлые частицы (максимум FPS)"
                },
                if all_off { COL_DANGER } else { COL_TAB_ACT },
            ) {
                pcfg.set_disable_all_heavy(!all_off);
                p_dirty = true;
            }
            y += 46.0;

            p_dirty |= ui.checkbox(content_x, y, col_w, "DisableSmoke", &mut pcfg.disable_smoke);
            p_dirty |= ui.checkbox(col2_x, y, col_w, "DisableFire", &mut pcfg.disable_fire);
            y += 30.0;
            p_dirty |= ui.checkbox(
                content_x,
                y,
                col_w,
                "DisableDustAndSprites",
                &mut pcfg.disable_dust_and_sprites,
            );
            p_dirty |= ui.checkbox(
                col2_x,
                y,
                col_w,
                "DisableParticleQueryReplay",
                &mut pcfg.disable_particle_query_replay,
            );
            y += 36.0;

            p_dirty |= ui.slider_f32(
                content_x,
                y,
                content_w,
                "ParticleMaxDistance (0=Без лимита)",
                &mut pcfg.particle_max_distance,
                0.0,
                400.0,
            );
            y += 32.0;
            p_dirty |= ui.slider_u32(
                content_x,
                y,
                content_w,
                "ParticleMaxDraws/Frame (0=Без лимита)",
                &mut pcfg.particle_max_draws_per_frame,
                0,
                512,
            );
            y += 42.0;
            if p_dirty {
                set_particles_config(pcfg);
            }

            let pt = particle_telemetry_snapshot();
            ui.text(content_x, y, 0.96, COL_ACCENT, "Счётчики частиц (окно 300 кадров)");
            y += 24.0;
            let l1 = format!(
                "Оставлено: {}   |   Отключено фильтром: {}",
                pt.kept, pt.skipped_disabled
            );
            let l2 = format!(
                "Отсечено по дистанции: {}   |   Отсечено по бюджету: {}",
                pt.skipped_distance, pt.skipped_budget
            );
            ui.text(content_x, y, 0.94, COL_TEXT, &l1);
            y += 24.0;
            ui.text(content_x, y, 0.94, COL_DIM, &l2);
        }
        _ => {
            // TAB 4: Diagnostics, V60 Static FFP Telemetry & INI
            let perf = live_perf_snapshot();
            let api = remix_api_live_stats();
            let (lf_hdr, lf_light) = engine_lights_fault_counts();
            let vrg = last_reported_vertex_range_stats();
            let fac = facade_glow_telemetry_snapshot();
            let vram = plugin_vram_snapshot();
            let sffp = static_ffp_telemetry_snapshot();
            let (q_fwd, q_thr, q_brk) = query_throttle_counters();
            let hit_pct = if vrg.checked > 0 {
                (vrg.cache_hits as f64) * 100.0 / (vrg.checked as f64)
            } else {
                0.0
            };
            let sffp_total = sffp.bypassed + sffp.kept_vs;
            let sffp_pct = if sffp_total > 0 {
                (sffp.bypassed as f64) * 100.0 / (sffp_total as f64)
            } else {
                0.0
            };

            let mut line = |txt: &str, col: D3DCOLOR, y: &mut f32| {
                ui.text(content_x, *y, 0.90, col, txt);
                *y += 21.0;
            };

            line("Производительность и CPU-фазы (последние 5с)", COL_ACCENT, &mut y);
            line(
                &format!(
                    "FPS: {:.1}  |  Frame: {:.2} ms (max {:.1} ms)  |  Draws: {:.0}  |  Prims: {:.0}",
                    perf.fps, perf.frame_ms, perf.max_frame_ms, perf.draws_per_frame, perf.prims_per_frame
                ),
                COL_OK,
                &mut y,
            );
            line(
                &format!(
                    "CPU ms: cls {:.2} • cam {:.2} • mat {:.2} • sub {:.2} • ext {:.2} • rst {:.2} • prs {:.2}",
                    perf.classify_ms,
                    perf.camera_ms,
                    perf.material_ms,
                    perf.submit_ms,
                    perf.extras_ms,
                    perf.restore_ms,
                    perf.present_ms
                ),
                COL_TEXT,
                &mut y,
            );
            y += 6.0;

            line("[V60-STATIC-FFP] Stage 0 FFP Static Bypass (окно 300 кадров)", COL_ACCENT, &mut y);
            line(
                &format!(
                    "Статус: {}  |  Bypassed: {} ({:.1}%)  |  KeptVS: {}  |  Excl: {}",
                    if sffp.enabled { "ВКЛ" } else { "ВЫКЛ" },
                    sffp.bypassed,
                    sffp_pct,
                    sffp.kept_vs,
                    sffp.rej_excluded
                ),
                if sffp.enabled { COL_OK } else { COL_WARN },
                &mut y,
            );
            line(
                &format!(
                    "Reject: sky={} dyn={} skin={} decl={} blend={} noWorld={} spec={} excl={}",
                    sffp.rej_sky,
                    sffp.rej_dynamic,
                    sffp.rej_skinned,
                    sffp.rej_decl,
                    sffp.rej_blend,
                    sffp.rej_no_world,
                    sffp.rej_special,
                    sffp.rej_excluded
                ),
                COL_DIM,
                &mut y,
            );
            let mut top_s = String::from("Top bypassed VS: ");
            if sffp.top_vs_count == 0 {
                top_s.push_str("(нет)");
            } else {
                for i in 0..sffp.top_vs_count.min(4) {
                    if i > 0 {
                        top_s.push_str(", ");
                    }
                    let (h, c) = sffp.top_vs[i];
                    top_s.push_str(&format!("{:016X}({})", h, c));
                }
            }
            line(&top_s, COL_TEXT, &mut y);
            y += 6.0;

            line("Remix API свет, Query Throttle, VRG, Facade, VRAM", COL_ACCENT, &mut y);
            line(
                &format!(
                    "API: {}  raw={}  pt={}  spot={}  cached={}  rear360={}  faults={}/{}",
                    if api.connected { "CONN" } else { "OFF" },
                    api.engine_raw,
                    api.active_point,
                    api.active_spot,
                    api.cached_handles,
                    api.rear_lights,
                    lf_hdr,
                    lf_light
                ),
                if api.engine_raw > 0 { COL_OK } else { COL_WARN },
                &mut y,
            );
            line(
                &format!(
                    "Query GetData: fwd={}  throttled={}  spinBroken={}",
                    q_fwd, q_thr, q_brk
                ),
                COL_TEXT,
                &mut y,
            );
            line(
                &format!(
                    "VRG: chk={}  cacheHit={} ({:.1}%)  fast={}  slice={}  fixIB={}  unfix={}",
                    vrg.checked,
                    vrg.cache_hits,
                    hit_pct,
                    vrg.fast_pass,
                    vrg.slice_pass,
                    vrg.fixed_index_buf,
                    vrg.unfixable
                ),
                if vrg.unfixable == 0 { COL_OK } else { COL_WARN },
                &mut y,
            );
            line(
                &format!(
                    "Facade: seen={} drawn={} built={} fail={} slots={}/64 reused={}",
                    fac.seen,
                    fac.drawn,
                    fac.built,
                    fac.failed,
                    fac.active_slots,
                    fac.total_reused
                ),
                if fac.failed == 0 { COL_TEXT } else { COL_WARN },
                &mut y,
            );
            line(
                &format!(
                    "Plugin VRAM: {:.1} MiB  (facade {:.1}M, paint {:.1}M, atlas {:.1}M, IB {:.1}M, VB {:.1}M, retireQ={})",
                    vram.total_mib(),
                    vram.facade_bytes as f64 / (1024.0 * 1024.0),
                    vram.paint_bytes as f64 / (1024.0 * 1024.0),
                    vram.atlas_bytes as f64 / (1024.0 * 1024.0),
                    vram.ib_bytes as f64 / (1024.0 * 1024.0),
                    vram.vb_bytes as f64 / (1024.0 * 1024.0),
                    vram.deferred_pending
                ),
                COL_DIM,
                &mut y,
            );
            y += 14.0;

            let bw = (content_w - 24.0) / 4.0;
            if ui.button(content_x, y, bw, 32.0, "Сохранить в INI", COL_TAB_ACT) {
                st.status_msg = save_current_to_ini();
            }
            if ui.button(content_x + bw + 8.0, y, bw, 32.0, "Перезагрузить INI", COL_BTN) {
                reload_all_ini_settings();
                st.status_msg = String::from("Перезагружен prototype_rtx.ini");
            }
            if ui.button(
                content_x + 2.0 * (bw + 8.0),
                y,
                bw,
                32.0,
                "Дамп Sky/Z0 (1к)",
                COL_BTN,
            ) {
                request_static_ffp_sky_dump();
                st.status_msg =
                    String::from("Запланирован дамп 1 кадра Sky/ZWrite0 в prototype_rtx.log");
            }
            if ui.button(
                content_x + 3.0 * (bw + 8.0),
                y,
                bw,
                32.0,
                "Сброс настроек",
                COL_DANGER,
            ) {
                apply_settings_bundle(&IniSettingsBundle::default());
                st.status_msg = String::from("Сброшено к настройкам V60 (нажмите Сохранить)");
            }
        }
    }

    // Bottom status bar (shows active font face + status message)
    let status_h = 28.0;
    let status_y = wy + wh - status_h - 2.0;
    st.draw_list
        .rect(wx + 2.0, status_y, ww - 4.0, status_h, COL_HEADER);
    let font_tag = st
        .font_atlas
        .as_ref()
        .map(|f| f.face_name())
        .unwrap_or("5x7 fallback");
    let footer = format!("{}  |  Шрифт: {}", st.status_msg, font_tag);
    let fth = DrawList::text_height(st.font_atlas.as_ref(), 0.88);
    st.draw_list.text(
        st.font_atlas.as_ref(),
        wx + 12.0,
        status_y + (status_h - fth) * 0.5,
        0.88,
        COL_DIM,
        &footer,
    );

    false
}

/// Called once per frame at the end of `hooked_present` right before native `Present`.
/// Zero draws and zero D3D9 state calls when menu is closed.
pub unsafe fn render_overlay_on_present(dev: *mut IDirect3DDevice9) {
    if dev.is_null() {
        return;
    }
    if SUBCLASSED_HWND.load(Ordering::Acquire).is_null() && with_overlay(poll_fallback_hotkeys) {
        toggle_menu();
    }
    if !MENU_OPEN.load(Ordering::Relaxed) {
        return;
    }

    let (w, h) = main_target_dimensions();
    let sw = if w != 0 { w as f32 } else { 1920.0 };
    let sh = if h != 0 { h as f32 } else { 1080.0 };

    // Sync exact hardware cursor position mapped to backbuffer pixels (single smooth OS cursor).
    let hwnd = SUBCLASSED_HWND.load(Ordering::Acquire);
    let hw_pos = query_hardware_cursor_in_backbuffer(hwnd, sw, sh);

    let _internal = enter_internal_draw();
    let request_close = with_overlay(|st| {
        if let Some((hx, hy)) = hw_pos {
            st.input.mouse_x = hx;
            st.input.mouse_y = hy;
        }
        if !st.font_init_attempted {
            st.font_init_attempted = true;
            st.font_atlas = TtfFontAtlas::create(dev, DEFAULT_FONT_PIXEL_HEIGHT);
        }

        let want_close = build_overlay_ui(st, sw, sh);
        if want_close || !MENU_OPEN.load(Ordering::Relaxed) || st.draw_list.is_empty() {
            return want_close;
        }
        if st.state_block.is_null() {
            let mut sb: *mut IDirect3DStateBlock9 = std::ptr::null_mut();
            if failed(dev_create_state_block(dev, D3DSBT_ALL, &mut sb)) || sb.is_null() {
                return false;
            }
            st.state_block = sb;
        }
        if failed(state_block_capture(st.state_block)) {
            return false;
        }
        if failed(dev_begin_scene(dev)) {
            // No render state has been changed yet. Do not draw outside a
            // scene or issue an unmatched EndScene after a failed BeginScene.
            return false;
        }
        let vp = D3DVIEWPORT9 {
            x: 0,
            y: 0,
            width: sw as u32,
            height: sh as u32,
            min_z: 0.0,
            max_z: 1.0,
        };
        let _ = dev_set_viewport(dev, &vp);
        let _ = dev_set_vertex_shader(dev, std::ptr::null_mut());
        let _ = dev_set_pixel_shader(dev, std::ptr::null_mut());
        let _ = dev_set_render_state(dev, D3DRS_ZENABLE, D3DZB_FALSE);
        let _ = dev_set_render_state(dev, D3DRS_ZWRITEENABLE, 0);
        let _ = dev_set_render_state(dev, D3DRS_CULLMODE, D3DCULL_NONE);
        let _ = dev_set_render_state(dev, D3DRS_LIGHTING, 0);
        let _ = dev_set_render_state(dev, D3DRS_FOGENABLE, 0);
        let _ = dev_set_render_state(dev, D3DRS_STENCILENABLE, 0);
        let _ = dev_set_render_state(dev, D3DRS_ALPHATESTENABLE, 0);
        let _ = dev_set_render_state(dev, D3DRS_SCISSORTESTENABLE, 0);
        let _ = dev_set_render_state(dev, D3DRS_COLORWRITEENABLE, 0xF);
        let _ = dev_set_render_state(dev, D3DRS_ALPHABLENDENABLE, 1);
        let _ = dev_set_render_state(dev, D3DRS_SRCBLEND, D3DBLEND_SRCALPHA);
        let _ = dev_set_render_state(dev, D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA);
        let _ = dev_set_render_state(dev, D3DRS_BLENDOP, D3DBLENDOP_ADD);
        let _ = dev_set_texture_stage_state(dev, 1, D3DTSS_COLOROP, D3DTOP_DISABLE);
        let _ = dev_set_texture_stage_state(dev, 1, D3DTSS_ALPHAOP, D3DTOP_DISABLE);

        st.draw_list.flush(dev, st.font_atlas.as_ref());

        let _ = dev_end_scene(dev);
        let _ = state_block_apply(st.state_block);
        invalidate_vertex_range_shadow_state();
        invalidate_shadow_render_targets();
        false
    });

    if request_close {
        set_menu_open(false);
    }
}
