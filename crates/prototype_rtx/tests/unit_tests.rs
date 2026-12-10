use prototype_rtx::bridge::particle_blend::build_particle_residual_shader;
use prototype_rtx::bridge::sun_bridge::{
    current_sun_pose, reset_sun_observation, set_sun_pose_for_test,
};
use prototype_rtx::bridge::vehicle_paint::{baked_vehicle_paint_register, bus_paint_fade};
use prototype_rtx::bridge::vehicle_pbr;
use prototype_rtx::ffi::d3d9::{
    com_release, d3dcolor_argb, make_fourcc, succeeded, D3DBLENDOP_ADD, D3DBLENDOP_SUBTRACT,
    D3DBLEND_INVSRCALPHA, D3DBLEND_ONE, D3DBLEND_SRCALPHA, D3DDECLUSAGE_COLOR,
    D3DDECLUSAGE_POSITION, D3DDECLUSAGE_TEXCOORD, D3DDECLTYPE_FLOAT16_4, D3DDECLTYPE_FLOAT4,
    D3DDECLTYPE_UNUSED, D3DFMT_A16B16G16R16F, D3DFMT_A8B8G8R8, D3DFMT_D24S8, D3DFMT_DXT5,
    D3DLOCK_DISCARD, D3DLOCK_NOOVERWRITE, D3DLOCK_READONLY, D3DMATRIX, D3DPOOL_DEFAULT,
    D3DPOOL_MANAGED, D3DPT_FORCE_DWORD, D3DPT_LINELIST, D3DPT_LINESTRIP, D3DPT_POINTLIST,
    D3DPT_TRIANGLEFAN, D3DPT_TRIANGLELIST, D3DPT_TRIANGLESTRIP, D3DSIO_COMMENT, D3DSIO_DCL,
    D3DSIO_END, D3DSI_COMMENTSIZE_MASK, D3DSI_COMMENTSIZE_SHIFT, D3DSI_INSTLENGTH_MASK,
    D3DSI_INSTLENGTH_SHIFT, D3DSI_OPCODE_MASK, D3DSPR_SAMPLER, D3DSP_DCL_USAGEINDEX_SHIFT,
    D3DSP_REGNUM_MASK, D3DSP_REGTYPE_MASK, D3DSP_REGTYPE_MASK2, D3DSP_REGTYPE_SHIFT,
    D3DSP_REGTYPE_SHIFT2, D3DSURFACE_DESC, D3DTEXTURESTAGESTATETYPE, D3DTRANSFORMSTATETYPE,
    D3DTSS_TEXCOORDINDEX, D3DTS_VIEW, D3DTS_WORLD,
    D3DTTFF_COUNT2, D3DTTFF_COUNT3, D3DTTFF_PROJECTED, D3DUSAGE_RENDERTARGET, D3DVIEWPORT9,
    DWORD, E_FAIL, HRESULT, MAXD3DDECLLENGTH, S_OK,
};
use prototype_rtx::ffi::d3dx9::{
    d3dx_buffer_ptr, d3dx_buffer_size, d3dx_ctab_get_constant_by_name, d3dx_ctab_get_constant_desc,
    D3DXAssembleShader, D3DXCompileShader, D3DXDisassembleShader, D3DXGetShaderOutputSemantics,
    ID3DXBuffer, ID3DXConstantTable, D3DXCONSTANT_DESC, D3DXRS_FLOAT4, D3DXRS_SAMPLER,
    D3DXSEMANTIC, D3DXSHADER_OPTIMIZATION_LEVEL3,
};
use prototype_rtx::math::bc_image::decode_bc_image;
use prototype_rtx::math::camera_cache::CameraRecoveryCache;
use prototype_rtx::math::camera_math::{
    camera_matches_wvp, matches_main_renderer_camera, recover_camera, recover_world_for_camera,
    recover_world_with_draw_depth, RecoveredCamera, ViewInverseCache,
};
use prototype_rtx::math::matrix;
use prototype_rtx::math::paint_bake::{bake_vehicle_base, paint_sample_index, PaintImage};
use prototype_rtx::math::paint_cache_policy::{choose_paint_slot, PaintResidency};
use prototype_rtx::math::paint_math::{decode_paint_texel, paint_channel};
use prototype_rtx::math::particle_math::{premultiplied_channel, premultiply_particle_block};
use prototype_rtx::math::sun_math::{recover_sky_sun, sky_sun_radiance, SunPose};
use prototype_rtx::math::texture_hash::long_texture_hash;
use prototype_rtx::policy::buffer_mirror::BufferMirror;
use prototype_rtx::policy::captured_uv_rules::captured_texcoord_index;
use prototype_rtx::policy::hotkey_policy::{
    accept_plugin_hotkeys, plugin_hotkey, valid_capture_label, HotkeyEdge,
};
use prototype_rtx::policy::material_policy::{
    choose_material_sampler, is_horizontal_fov_valid, should_capture_material,
};
use prototype_rtx::policy::particle_probe_policy::{particle_byte_range, ParticleSampleWindow};
use prototype_rtx::policy::particle_replay_ranges::{
    particle_declaration_type_bytes, particle_element_count, particle_element_range,
    particle_write_touches, ParticleByteRange,
};
use prototype_rtx::policy::query_observation::QueryObservation;
use prototype_rtx::policy::sky_reader_protocol::is_original_sky;
use prototype_rtx::policy::vertex_range_policy::{
    active_checked_stream_mask, check_remix_v2_vertex_range, decl_type_byte_size,
    extract_decl_elements, is_checked_rtx_usage, max_valid_non_indexed_primitives,
    max_valid_vertex_index, primitive_index_count, required_stream_bytes_for_range,
    sanitize_indices_u16, sanitize_indices_u32, scan_indices_u16, scan_indices_u32,
    strip_color0_from_declaration, BoundStreamInfo, CheckedDeclElement, VertexRangeCheck,
};
use prototype_rtx::engine::identity::{
    REMIX_BRIDGE_V1_SHA256, REMIX_BRIDGE_V2_0_0_SHA256,
    REMIX_BRIDGE_V2_0_0_SIZE, RemixBridgeIdentity,
};
use prototype_rtx::ffi::remix_api::{
    RemixApiCameraInfo, RemixApiCameraInfoFrameEventsEXT, RemixApiCameraInfoParameterizedEXT,
    RemixApiCapabilities, RemixApiColorGradeEXT, RemixApiExtensions, RemixApiInitializeLibraryInfo,
    RemixApiInterface, RemixApiLightInfo, RemixApiLightInfoDistantEXT, RemixApiLightInfoSphereEXT,
    RemixApiMemoryPressureInfo, RemixApiRetainedInstanceUpdate, REMIXAPI_COLOR_GRADE_VERSION,
    REMIXAPI_STRUCT_TYPE_COLOR_GRADE_EXT, REMIXAPI_VERSION_1_0_0,
    REMIXAPI_VERSION_LEGACY_0_1000_0,
};
use prototype_rtx::policy::api_lights_policy::{
    convert_and_budget_lights, is_splittable_vehicle_beam, make_api_light_hash, EngineLightType,
    LightHandleCache, RawEngineLight,
};
use prototype_rtx::policy::remix_api_policy::{
    parse_remix_api_ini, AtmosphereSample, AtmosphereSyncPolicy, CameraCutDetector,
    CameraCutReason, CameraCutSample, RemixApiConfig,
};
use prototype_rtx::policy::visibility_policy::{
    camera_matches_visibility_planes, copy_visibility_candidates, evaluate_smart360_candidates,
    expand_visibility_planes, extract_smart360_camera, is_full_visibility_view,
    is_sun_shadow_caster, is_zfill_wvp_offscreen, make_local_visibility_planes,
    merge_nearby_visibility, merge_visibility_margin, next_f6_visibility_mode,
    should_cull_rear_emissive, should_cull_rear_particle, smart360_min_radius,
    validate_visibility_task, world_pos_if_placed, Smart360Config, Smart360History, Smart360Sun,
    VisibilityFrameBudget, VisibilityReject,
};
use prototype_rtx::scopes::draw_state_scope::{
    CameraTransformScope, TexCoordDevice, TextureCoordinatesScope, TransformDevice,
};
use prototype_rtx::scopes::ffp_texture_scope::{
    SingleTextureScope, TextureHandle, TextureSlotDevice,
};
use prototype_rtx::shaders::shader_fixes::{
    is_captured_shadow_target, is_captured_shadow_viewport, is_captured_zfill_pair,
    is_captured_zfill_pair_ex, is_d331_zfill_pair, is_depth_color_prepass,
    is_depth_disabled_soft_sprite, is_direct_sprite_pair,
    is_managed_diagnostic_texture, is_opaque_midground, is_planar_lod_pair,
    is_rgb_only_additive_pair, is_soft_sprite_blend, is_soft_sprite_pair, is_vehicle_glass_pair,
    is_vertex_captured_fire, is_volume_smoke_pair, is_water_material_pair, is_window_glow_pair,
    pack_glass_material, pack_vehicle_paint, relocate_pixel_sampler0, solid_vehicle_register,
    swap_planar_texcoord_semantics, verified_additive_pass, verified_albedo_sampler,
    vertex_captured_sprite, window_glow_intensity, CapturedSprite, RasterPass,
};
use prototype_rtx::shaders::shader_metadata::{read_sampler_instructions, ShaderMetadata};
use prototype_rtx::shaders::smoke_shader::K_SMOKE_VERTEX_SHADER;
use std::collections::BTreeSet;
use std::ffi::{CStr, CString};

fn assemble_shader(source: &str) -> Vec<DWORD> {
    unsafe {
        let mut code: *mut ID3DXBuffer = std::ptr::null_mut();
        let mut errors: *mut ID3DXBuffer = std::ptr::null_mut();
        let hr = D3DXAssembleShader(
            source.as_ptr() as *const i8,
            source.len() as u32,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
            &mut code,
            &mut errors,
        );
        if !errors.is_null() {
            if !succeeded(hr) {
                let msg = CStr::from_ptr(d3dx_buffer_ptr(errors) as *const i8).to_string_lossy();
                panic!("D3DXAssembleShader failed ({hr:#010X}): {msg}");
            }
            com_release(errors);
        }
        assert!(succeeded(hr) && !code.is_null());
        let ptr = d3dx_buffer_ptr(code) as *const DWORD;
        let count = (d3dx_buffer_size(code) / 4) as usize;
        let out = std::slice::from_raw_parts(ptr, count).to_vec();
        com_release(code);
        out
    }
}

fn disassemble_shader(code: &[DWORD]) -> String {
    unsafe {
        let mut disasm: *mut ID3DXBuffer = std::ptr::null_mut();
        let hr = D3DXDisassembleShader(code.as_ptr(), 0, std::ptr::null(), &mut disasm);
        assert!(succeeded(hr) && !disasm.is_null());
        let text = CStr::from_ptr(d3dx_buffer_ptr(disasm) as *const i8)
            .to_string_lossy()
            .into_owned();
        com_release(disasm);
        text
    }
}

#[test]
fn particle_replay_ranges() {
    assert_eq!(particle_element_count(D3DPT_POINTLIST, 2), 2);
    assert_eq!(particle_element_count(D3DPT_LINELIST, 2), 4);
    assert_eq!(particle_element_count(D3DPT_LINESTRIP, 2), 3);
    assert_eq!(particle_element_count(D3DPT_TRIANGLELIST, 2), 6);
    assert_eq!(particle_element_count(D3DPT_TRIANGLESTRIP, 2), 4);
    assert_eq!(particle_element_count(D3DPT_TRIANGLEFAN, 2), 4);
    assert_eq!(
        particle_element_count(D3DPT_TRIANGLELIST, u32::MAX),
        (u32::MAX as u64) * 3
    );
    assert_eq!(particle_element_count(D3DPT_TRIANGLESTRIP, 0), 0);
    assert_eq!(particle_element_count(D3DPT_FORCE_DWORD, 2), 0);

    let mut range = ParticleByteRange::default();
    assert!(particle_element_range(16, 4, 4, 48, 400, &mut range));
    assert_eq!(range, ParticleByteRange { begin: 208, end: 400 });
    assert!(particle_element_range(0, -4 + 8, 4, 48, 384, &mut range));
    assert_eq!(range.begin, 192);
    assert!(!particle_element_range(0, -1, 4, 48, 384, &mut range));
    assert!(!particle_element_range(0, u32::MAX as i64, u64::MAX, 48, 384, &mut range));
    assert!(!particle_element_range(0, 0, 4, 0, 384, &mut range));
    assert!(!particle_element_range(400, 0, 1, 48, 384, &mut range));
    assert!(!particle_element_range(0, 4, 5, 48, 384, &mut range));
    assert!(particle_element_range(0, 6, 6, 2, 24, &mut range));
    assert_eq!(range, ParticleByteRange { begin: 12, end: 24 });
    assert!(particle_element_range(0, 6, 6, 4, 48, &mut range));
    assert_eq!(range, ParticleByteRange { begin: 24, end: 48 });

    range = ParticleByteRange { begin: 192, end: 384 };
    assert!(!particle_write_touches(range, 0, 192, D3DLOCK_NOOVERWRITE));
    assert!(!particle_write_touches(range, 384, 48, D3DLOCK_NOOVERWRITE));
    assert!(particle_write_touches(range, 191, 2, D3DLOCK_NOOVERWRITE));
    assert!(particle_write_touches(range, 383, 1, 0));
    assert!(particle_write_touches(range, 0, 16, D3DLOCK_DISCARD));
    assert!(particle_write_touches(range, 0, 0, 0));
    assert!(!particle_write_touches(range, 384, 0, 0));
    assert!(!particle_write_touches(range, 192, 192, D3DLOCK_READONLY));
    assert!(particle_write_touches(
        ParticleByteRange {
            begin: (u32::MAX - 8) as u64,
            end: u32::MAX as u64,
        },
        u32::MAX - 4,
        16,
        0
    ));
    assert!(particle_write_touches(ParticleByteRange::default(), 0, 16, 0));
    assert_eq!(particle_declaration_type_bytes(D3DDECLTYPE_FLOAT4), 16);
    assert_eq!(particle_declaration_type_bytes(D3DDECLTYPE_FLOAT16_4), 8);
    assert_eq!(particle_declaration_type_bytes(D3DDECLTYPE_UNUSED), 0);
}

#[test]
fn query_observation() {
    let mut q = QueryObservation::new();
    q.plugin = 3;
    q.begin(1);
    q.begin(2);
    q.begin(3);
    q.begin(0);
    q.end(0);
    assert_eq!(q.unmatched_ends, 0);
    assert_eq!(q.count(false), 2);
    assert_eq!(q.count(true), 1);
    q.begin(1);
    assert_eq!(q.count(false), 2);
    q.end(1);
    q.end(3);
    assert_eq!(q.count(false), 1);
    assert_eq!(q.count(true), 0);
    q.end(77);
    assert_eq!(q.unmatched_ends, 1);
    q.end(2);
    assert_eq!(q.count(false), 0);
    for i in 1..=129usize {
        q.begin(i);
    }
    assert_eq!(q.overflow, 1);
    assert_eq!(q.count(false) + q.count(true), 128);
    for i in 1..=128usize {
        q.end(i);
    }
    assert_eq!(q.count(false), 0);
    assert_eq!(q.count(true), 0);
}

#[test]
fn ffp_texture_scope() {
    struct MockTexture {
        refs: i32,
    }
    #[derive(Clone, Copy)]
    struct MockHandle(*mut MockTexture);
    impl TextureHandle for MockHandle {
        fn null() -> Self {
            Self(std::ptr::null_mut())
        }
        fn is_null(self) -> bool {
            self.0.is_null()
        }
        unsafe fn release(self) {
            if !self.0.is_null() {
                (*self.0).refs -= 1;
            }
        }
    }
    struct MockDevice {
        slots: [MockHandle; 20],
        fail_get: i32,
        fail_set: i32,
        writes: u32,
    }
    struct MockDevicePtr(*mut MockDevice);
    impl TextureSlotDevice for MockDevicePtr {
        type Tex = MockHandle;
        fn get_texture(&mut self, stage: u32, out: &mut Self::Tex) -> i32 {
            unsafe {
                let d = &mut *self.0;
                if stage as i32 == d.fail_get {
                    return -1;
                }
                *out = d.slots[stage as usize];
                if !out.is_null() {
                    (*out.0).refs += 1;
                }
                0
            }
        }
        fn set_texture(&mut self, stage: u32, tex: Self::Tex) -> i32 {
            unsafe {
                let d = &mut *self.0;
                d.writes += 1;
                assert!(stage > 0 && stage < 8);
                if stage as i32 == d.fail_set {
                    d.fail_set = -1;
                    return -1;
                }
                d.slots[stage as usize] = tex;
                0
            }
        }
    }

    let mut t: [MockTexture; 20] = std::array::from_fn(|_| MockTexture { refs: 1 });
    let mut d = MockDevice {
        slots: [MockHandle::null(); 20],
        fail_get: -1,
        fail_set: -1,
        writes: 0,
    };
    for i in 0..20 {
        d.slots[i] = MockHandle(&mut t[i]);
    }
    {
        let mut s = SingleTextureScope::new(MockDevicePtr(&mut d));
        assert!(s.apply());
        assert_eq!(s.mask(), 254);
        for i in 0..20 {
            let expected = if i > 0 && i < 8 {
                std::ptr::null_mut()
            } else {
                &mut t[i] as *mut MockTexture
            };
            assert_eq!(d.slots[i].0, expected);
        }
        assert!(s.apply());
        assert_eq!(d.writes, 7);
    }
    for i in 0..20 {
        assert_eq!(d.slots[i].0, &mut t[i] as *mut MockTexture);
        assert_eq!(t[i].refs, 1);
    }
    for failure in 1..8i32 {
        d.fail_get = failure;
        {
            let mut s = SingleTextureScope::new(MockDevicePtr(&mut d));
            assert!(!s.apply());
        }
        for i in 0..20 {
            assert_eq!(d.slots[i].0, &mut t[i] as *mut MockTexture);
            assert_eq!(t[i].refs, 1);
        }
    }
    d.fail_get = -1;
    for failure in 1..8i32 {
        d.fail_set = failure;
        {
            let mut s = SingleTextureScope::new(MockDevicePtr(&mut d));
            assert!(!s.apply());
            assert_eq!(s.mask(), 0);
        }
        for i in 0..20 {
            assert_eq!(d.slots[i].0, &mut t[i] as *mut MockTexture);
            assert_eq!(t[i].refs, 1);
        }
    }
    for slot in &mut d.slots {
        *slot = MockHandle::null();
    }
    let writes = d.writes;
    {
        let mut s = SingleTextureScope::new(MockDevicePtr(&mut d));
        assert!(s.apply());
        assert_eq!(s.mask(), 0);
    }
    assert_eq!(d.writes, writes);
}

#[test]
fn particle_probe_policy_and_mirror() {
    let mut m = BufferMirror::new(16);
    let mut out = [0u8; 16];
    let a = [1u8, 2, 3, 4, 5, 6, 7, 8];
    assert!(!m.read(0, 1, &mut out));
    m.write(4, Some(&a), 8, false);
    assert!(m.read(4, 8, &mut out) && out[..8] == a);
    assert!(!m.read(0, 8, &mut out) && !m.read(8, 8, &mut out));
    m.write(0, Some(&a), 4, false);
    assert!(m.read(0, 12, &mut out) && out[0] == 1 && out[4] == 1 && out[11] == 8);
    m.write(12, Some(&a), 4, true);
    assert!(m.read(12, 4, &mut out) && !m.read(4, 1, &mut out));
    assert!(!m.range(usize::MAX, 2) && !m.range(1, usize::MAX));
    assert!(m.range(16, 0) && !m.read(16, 0, &mut out));
    m.write(usize::MAX, Some(&a), 4, false);
    assert!(!m.read(12, 4, &mut out));

    assert_eq!(
        particle_byte_range(true, 4, -10, 12, 8, 999, 4, 16, 24),
        Some((64, 192))
    );
    assert_eq!(
        particle_byte_range(false, 4, 0, 0, 0, 7, 2, 8, 24),
        Some((176, 144))
    );
    assert_eq!(
        particle_byte_range(false, 5, 0, 0, 0, 0, 2, 0, 48),
        Some((0, 192))
    );
    assert_eq!(particle_byte_range(true, 4, -3, 2, 8, 0, 4, 0, 24), None);
    assert_eq!(particle_byte_range(false, 4, 0, 0, 0, 0, u32::MAX, 0, 48), None);
    assert_eq!(particle_byte_range(true, 4, 0, 0, 8, 0, 4, 0, 0), None);
    if std::mem::size_of::<usize>() == 4 {
        assert_eq!(particle_byte_range(false, 4, 0, 0, 0, u32::MAX, 1, 0, 24), None);
    }

    let mut window = ParticleSampleWindow::default();
    let mut total = 0u32;
    for f in 0..360u32 {
        for _draw in 0..20u32 {
            if window.available(f, total, 0, total) {
                window.record(f);
                total += 1;
            }
        }
    }
    assert_eq!(total, 96);
    assert!(!window.available(360, 128, 0, 128));
    assert!(!window.available(360, 0, 12, 0));
    assert!(!window.available(360, 0, 0, 1024));
}

#[test]
fn material_policy() {
    assert_eq!(choose_material_sampler(true, -1, true, 1 << 2, 1 << 2), 2);
    assert_eq!(choose_material_sampler(true, -1, true, (1 << 1) | (1 << 2), 1 << 2), -1);
    assert_eq!(choose_material_sampler(true, -1, true, 1 << 2, 1 << 3), -1);
    assert_eq!(choose_material_sampler(true, -1, false, 1 << 2, 1 << 2), -1);
    assert_eq!(choose_material_sampler(true, -1, true, 0, 0xffff), -1);
    assert_eq!(choose_material_sampler(true, -1, true, 1 << 12, 1 << 12), 12);
    assert_eq!(choose_material_sampler(true, 3, true, 0xffff, 1 << 3), 3);
    assert_eq!(choose_material_sampler(true, 3, true, 0xffff, 1 << 2), -1);
    assert_eq!(choose_material_sampler(false, 3, true, 0xffff, 0xffff), -1);
    assert_eq!(choose_material_sampler(true, -1, true, 1, 1), 0);

    assert!(is_horizontal_fov_valid(1.5707963, 16.0 / 9.0, 1.0, 1000.0));
    assert!(!is_horizontal_fov_valid(f32::NAN, 16.0 / 9.0, 1.0, 1000.0));
    assert!(!is_horizontal_fov_valid(1.5, f32::INFINITY, 1.0, 1000.0));
    assert!(!is_horizontal_fov_valid(1.5, 1.7, 1.0, 0.5));

    assert!(should_capture_material(true, false, 4, 4, 22, 0, 4));
    assert!(!should_capture_material(true, true, 1, 4, 22, 0, 4));
    assert!(!should_capture_material(true, false, 32, 4, 22, 0, 32));
    assert!(!should_capture_material(true, false, 0, 4, 22, 12, 20));
    assert!(!should_capture_material(true, false, 0, 4, 22, 0, 1024));
    assert!(!should_capture_material(false, false, 1, 4, 22, 0, 4));
    assert!(should_capture_material(false, false, 1, 4, 61, 0, 4));
}

#[test]
fn shader_metadata() {
    let mut s = ShaderMetadata::default();
    read_sampler_instructions(
        "texld r0, v6, s2 // ::out<0,1,2,3>\ntexldd r1, v0, s7, r2, r3\ntexldp r1, r4, s0\n",
        &mut s,
    );
    assert!(s.usage_known && s.samplers == 0x85);
    read_sampler_instructions("texld r0, v0, s99\n", &mut s);
    assert!(!s.usage_known);
    read_sampler_instructions("texld r0, v0, r1\n", &mut s);
    assert!(!s.usage_known);
    read_sampler_instructions("texld r0, v0, s \n", &mut s);
    assert!(!s.usage_known && s.samplers == 0);
    assert_eq!(captured_texcoord_index(0xDD2B_472C_BB35_CA76, 0x26FA_B85C_4DCE_B08E), 0);
    assert_eq!(captured_texcoord_index(0xDD2B_472C_BB35_CA76, 0x123), -1);
}

#[test]
fn camera_math() {
    let identity = matrix::identity();
    let view = matrix::look_at_lh([71.0, 25.0, -36.0], [12.0, 4.0, 19.0], [0.0, 1.0, 0.0]);
    let projection = matrix::perspective_fov_lh(0.881980, 16.0 / 9.0, 0.3, 7512.0);
    let direct = RecoveredCamera {
        view,
        projection,
        ..Default::default()
    };

    for variant in 0..5 {
        let vf = variant as f32;
        let scale = if variant == 0 {
            matrix::scaling(1.0, 1.0, 1.0)
        } else {
            matrix::scaling(2.0, 0.5, 3.0)
        };
        let rotation = matrix::rotation_yaw_pitch_roll(vf * 0.21, vf * 0.13, vf * 0.07);
        let translation = matrix::translation(vf * 120.0, vf * 70.0, vf * -150.0);
        let world = matrix::mul(&matrix::mul(&scale, &rotation), &translation);
        let wvp = matrix::mul(&matrix::mul(&world, &view), &projection);

        assert!(matches_main_renderer_camera(&world, &wvp, &direct, None));
        let mut result = RecoveredCamera::default();
        assert!(recover_camera(&world, &wvp, &mut result));
        assert!(camera_matches_wvp(&world, &result.view, &result.projection, &wvp, None));
        assert!(camera_matches_wvp(&world, &view, &result.projection, &wvp, None));

        let mut derived_world = D3DMATRIX::default();
        assert!(recover_world_for_camera(&wvp, &result, &mut derived_world, None));
        for r in 0..4 {
            for c in 0..4 {
                assert!((derived_world.m[r][c] - world.m[r][c]).abs() < 0.01);
            }
        }
        assert!((result.fov_y - 0.881980).abs() < 1e-4);
        assert!((result.near_z - 0.3).abs() < 0.001);
        assert!((result.projection.m[2][2] - projection.m[2][2]).abs() < 2e-6);
        assert!((result.projection.m[3][2] - projection.m[3][2]).abs() < 0.001);

        let mut wrong = view;
        wrong.m[0][0] += 0.01;
        assert!(!camera_matches_wvp(&world, &wrong, &result.projection, &wvp, None));
    }

    let mut unused = RecoveredCamera::default();
    for lens in [0.35f32, 0.7, 1.3] {
        let zoom = matrix::perspective_fov_lh(lens, 4.0 / 3.0, 0.7, 2300.0);
        let mut camera = RecoveredCamera::default();
        assert!(recover_camera(&identity, &zoom, &mut camera));
        assert!((camera.fov_y - lens).abs() < 1e-5 && (camera.near_z - 0.7).abs() < 1e-5);
        assert!(camera_matches_wvp(&identity, &identity, &camera.projection, &zoom, None));
    }

    let wvp = matrix::mul(&view, &projection);
    let mut singular = identity;
    singular.m[0][0] = 0.0;
    assert!(!recover_camera(&singular, &wvp, &mut unused));
    let mut nan = wvp;
    nan.m[1][1] = f32::NAN;
    assert!(!matches_main_renderer_camera(&identity, &nan, &direct, None));
    assert!(!matches_main_renderer_camera(
        &singular,
        &matrix::mul(&matrix::mul(&singular, &view), &projection),
        &direct,
        None
    ));
    assert!(!matches_main_renderer_camera(&identity, &projection, &direct, None));
    assert!(!recover_camera(&identity, &nan, &mut unused));

    let ortho = matrix::ortho_lh(1280.0, 720.0, 0.0, 1.0);
    assert!(!recover_camera(&identity, &matrix::mul(&view, &ortho), &mut unused));
    let mut skew = projection;
    skew.m[0][1] = 0.1;
    assert!(!recover_camera(&identity, &matrix::mul(&view, &skew), &mut unused));
    let transposed = matrix::transpose(&wvp);
    assert!(!recover_camera(&identity, &transposed, &mut unused));
    let mut wrong = projection;
    wrong.m[2][0] = 0.1;
    assert!(!recover_camera(&identity, &matrix::mul(&view, &wrong), &mut unused));
    let mut invalid_world = identity;
    invalid_world.m[0][3] = 0.2;
    assert!(!recover_camera(&invalid_world, &wvp, &mut unused));

    // ViewInverseCache tests
    let mut cache = ViewInverseCache::default();
    let mut scene = RecoveredCamera {
        projection,
        view,
        ..Default::default()
    };
    let compare = |scene: &RecoveredCamera, cache: &mut ViewInverseCache, combined: &D3DMATRIX, expected: bool| {
        let mut old = identity;
        let mut current = identity;
        let old_ok = recover_world_for_camera(combined, scene, &mut old, None);
        let new_ok = recover_world_for_camera(combined, scene, &mut current, Some(cache));
        assert_eq!(new_ok, expected);
        assert_eq!(old_ok, new_ok);
        assert!(matrix::bytes_eq(&old, &current));
    };
    compare(&scene, &mut cache, &matrix::mul(&view, &projection), true);
    compare(&scene, &mut cache, &matrix::mul(&view, &projection), true);
    scene.view.m[3][0] += 8.0;
    compare(&scene, &mut cache, &matrix::mul(&scene.view, &projection), true);
    scene.projection.m[0][0] *= 1.25;
    compare(&scene, &mut cache, &matrix::mul(&scene.view, &scene.projection), true);
    compare(&scene, &mut cache, &ortho, false);
    scene.view = D3DMATRIX::default();
    compare(&scene, &mut cache, &identity, false);
    compare(&scene, &mut cache, &identity, false);
    scene.view = view;
    compare(&scene, &mut cache, &matrix::mul(&view, &scene.projection), true);
    assert_eq!(cache.hits, 4);
    assert_eq!(cache.misses, 4);

    // Camera-space sprite depth recovery
    for values in [
        [2.56332469f32, 4.55702162, 1.00004995, -0.500024974],
        [1.19175315f32, 2.11867237, 1.00003994, -0.300011992],
    ] {
        let mut effect = identity;
        effect.m[0][0] = values[0];
        effect.m[1][1] = values[1];
        effect.m[2][2] = values[2];
        effect.m[3][2] = values[3];
        effect.m[2][3] = 1.0;
        effect.m[3][3] = 0.0;
        let mut ref_proj = effect;
        ref_proj.m[3][2] -= 0.01;
        let mut scene = RecoveredCamera::default();
        let mut adjusted = RecoveredCamera::default();
        let mut result = D3DMATRIX::default();
        assert!(recover_camera(&identity, &matrix::mul(&view, &ref_proj), &mut scene));
        assert!(!recover_world_for_camera(&effect, &scene, &mut result, None));
        assert!(recover_world_with_draw_depth(&effect, &scene, &mut adjusted, &mut result));
        assert!(camera_matches_wvp(&result, &adjusted.view, &adjusted.projection, &effect, None));
        let camera_space = matrix::mul(&result, &view);
        for r in 0..4 {
            for c in 0..4 {
                assert!((camera_space.m[r][c] - identity.m[r][c]).abs() < 0.001);
            }
        }
        assert!(matrix::bytes_eq(&adjusted.view, &scene.view));
        assert_eq!(adjusted.projection.m[0][0], scene.projection.m[0][0]);
        assert_eq!(adjusted.projection.m[1][1], scene.projection.m[1][1]);

        let mut object = matrix::scaling(2.0, 0.5, 3.0);
        object.m[3][0] = 40.0;
        object.m[3][1] = 20.0;
        object.m[3][2] = -70.0;
        let combined = matrix::mul(&matrix::mul(&object, &view), &effect);
        assert!(recover_world_with_draw_depth(&combined, &scene, &mut adjusted, &mut result));
        for r in 0..4 {
            for c in 0..4 {
                assert!((result.m[r][c] - object.m[r][c]).abs() < 0.01);
            }
        }
        for invalid in [ortho, matrix::mul(&view, &ortho), nan] {
            let before_cam = adjusted;
            let before_world = result;
            assert!(!recover_world_with_draw_depth(&invalid, &scene, &mut adjusted, &mut result));
            assert!(matrix::bytes_eq(&adjusted.view, &before_cam.view));
            assert!(matrix::bytes_eq(&result, &before_world));
        }
        let mut invalid_depth = effect;
        invalid_depth.m[0][2] = 0.1;
        assert!(!recover_world_with_draw_depth(&invalid_depth, &scene, &mut adjusted, &mut result));
    }
}

#[test]
fn render_optimization() {
    #[derive(Clone, Copy)]
    struct MockTexDev {
        index: DWORD,
        flags: DWORD,
        matrix: D3DMATRIX,
        reads: u32,
        writes: u32,
        fail_read: u32,
        fail_write: u32,
    }
    impl Default for MockTexDev {
        fn default() -> Self {
            Self {
                index: 0,
                flags: 0,
                matrix: matrix::identity(),
                reads: 0,
                writes: 0,
                fail_read: 0,
                fail_write: 0,
            }
        }
    }
    impl MockTexDev {
        fn same(&self, other: &Self) -> bool {
            self.index == other.index
                && self.flags == other.flags
                && matrix::bytes_eq(&self.matrix, &other.matrix)
        }
    }
    struct MockTexDevPtr(*mut MockTexDev);
    impl TransformDevice for MockTexDevPtr {
        fn get_transform(&mut self, _: D3DTRANSFORMSTATETYPE, out: &mut D3DMATRIX) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                d.reads += 1;
                if d.reads == d.fail_read {
                    return E_FAIL;
                }
                *out = d.matrix;
                S_OK
            }
        }
        fn set_transform(&mut self, _: D3DTRANSFORMSTATETYPE, value: &D3DMATRIX) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                d.matrix = *value;
                d.writes += 1;
                if d.writes == d.fail_write {
                    E_FAIL
                } else {
                    S_OK
                }
            }
        }
    }
    impl TexCoordDevice for MockTexDevPtr {
        fn get_texture_stage_state(
            &mut self,
            _: DWORD,
            ts_type: D3DTEXTURESTAGESTATETYPE,
            out: &mut DWORD,
        ) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                d.reads += 1;
                if d.reads == d.fail_read {
                    return E_FAIL;
                }
                *out = if ts_type == D3DTSS_TEXCOORDINDEX {
                    d.index
                } else {
                    d.flags
                };
                S_OK
            }
        }
        fn set_texture_stage_state(
            &mut self,
            _: DWORD,
            ts_type: D3DTEXTURESTAGESTATETYPE,
            value: DWORD,
        ) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                if ts_type == D3DTSS_TEXCOORDINDEX {
                    d.index = value;
                } else {
                    d.flags = value;
                }
                d.writes += 1;
                if d.writes == d.fail_write {
                    E_FAIL
                } else {
                    S_OK
                }
            }
        }
    }

    #[derive(Clone, Copy, Default)]
    struct MockCamDev {
        world: D3DMATRIX,
        view: D3DMATRIX,
        projection: D3DMATRIX,
        reads: u32,
        writes: u32,
        fail_read: u32,
        fail_write: u32,
    }
    impl MockCamDev {
        fn mat_mut(&mut self, state: D3DTRANSFORMSTATETYPE) -> &mut D3DMATRIX {
            if state == D3DTS_WORLD {
                &mut self.world
            } else if state == D3DTS_VIEW {
                &mut self.view
            } else {
                &mut self.projection
            }
        }
        fn matches(&self, other: &Self) -> bool {
            matrix::bytes_eq(&self.world, &other.world)
                && matrix::bytes_eq(&self.view, &other.view)
                && matrix::bytes_eq(&self.projection, &other.projection)
        }
    }
    struct MockCamDevPtr(*mut MockCamDev);
    impl TransformDevice for MockCamDevPtr {
        fn get_transform(&mut self, state: D3DTRANSFORMSTATETYPE, out: &mut D3DMATRIX) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                d.reads += 1;
                if d.reads == d.fail_read {
                    return E_FAIL;
                }
                *out = *d.mat_mut(state);
                S_OK
            }
        }
        fn set_transform(&mut self, state: D3DTRANSFORMSTATETYPE, value: &D3DMATRIX) -> HRESULT {
            unsafe {
                let d = &mut *self.0;
                *d.mat_mut(state) = *value;
                d.writes += 1;
                if d.writes == d.fail_write {
                    E_FAIL
                } else {
                    S_OK
                }
            }
        }
    }

    for mask in 0..8u32 {
        let mut device = MockCamDev::default();
        let mut reference = MockCamDev::default();
        let mut desired = MockCamDev::default();
        let original = device;
        if (mask & 1) != 0 {
            desired.world.m[3][0] = 2.0;
        }
        if (mask & 2) != 0 {
            desired.view.m[0][1] = -0.0;
        }
        if (mask & 4) != 0 {
            desired.projection.m[2][2] = 1.0;
        }
        let changed = ((mask & 1) != 0) as u32 + ((mask & 2) != 0) as u32 + ((mask & 4) != 0) as u32;
        {
            let mut optimized = CameraTransformScope::new(MockCamDevPtr(&mut device));
            let mut baseline = CameraTransformScope::new(MockCamDevPtr(&mut reference));
            assert!(optimized.save() && baseline.save());
            assert!(optimized.apply(&desired.view, &desired.projection, &desired.world, true));
            assert!(baseline.apply(&desired.view, &desired.projection, &desired.world, false));
            assert!(device.matches(&desired) && reference.matches(&desired));
            assert_eq!(optimized.avoided_writes, 2 * (3 - changed));
        }
        assert_eq!(device.writes, 2 * changed);
        assert_eq!(reference.writes, 6);
        assert!(device.matches(&original) && reference.matches(&original));
    }

    for failure in 1..=3u32 {
        let mut device = MockCamDev::default();
        let mut desired = MockCamDev::default();
        device.fail_read = failure;
        {
            let mut s = CameraTransformScope::new(MockCamDevPtr(&mut device));
            assert!(!s.save());
        }
        assert_eq!(device.writes, 0);
        device.fail_read = 0;
        device.fail_write = failure;
        desired.world.m[0][0] = 2.0;
        desired.view.m[1][1] = 3.0;
        desired.projection.m[2][2] = 4.0;
        {
            let mut s = CameraTransformScope::new(MockCamDevPtr(&mut device));
            assert!(s.save());
            assert!(!s.apply(&desired.view, &desired.projection, &desired.world, true));
            s.restore();
            assert!(device.matches(&MockCamDev::default()));
        }
        assert_eq!(device.writes, 6);
    }

    for variant in 0..8u32 {
        let mut d = MockTexDev::default();
        if (variant & 1) != 0 {
            d.index = 3;
        }
        if (variant & 2) != 0 {
            d.flags = D3DTTFF_COUNT2;
        }
        if (variant & 4) != 0 {
            d.matrix.m[3][0] = 1.5;
        }
        let original = d;
        let mut old = d;
        {
            let mut optimized = TextureCoordinatesScope::new(MockTexDevPtr(&mut d));
            let mut reference = TextureCoordinatesScope::new(MockTexDevPtr(&mut old));
            assert!(optimized.apply(0, true) && reference.apply(0, false));
            assert!(d.same(&old));
            let expected_writes = ((variant & 1) != 0) as u32
                + ((variant & 2) != 0) as u32
                + ((variant & 4) != 0) as u32;
            assert_eq!(d.writes, expected_writes);
            assert_eq!(optimized.avoided + 2 * d.writes, 6);
        }
        assert!(d.same(&original) && old.same(&original));
    }

    for failure in 1..=3u32 {
        let mut d = MockTexDev::default();
        d.index = 4;
        d.flags = D3DTTFF_COUNT2;
        d.matrix.m[1][1] = 2.0;
        let before = d;
        d.fail_read = failure;
        {
            let mut s = TextureCoordinatesScope::new(MockTexDevPtr(&mut d));
            assert!(!s.apply(0, true));
        }
        assert!(d.writes == 0 && d.same(&before));
        d.reads = 0;
        d.fail_read = 0;
        d.fail_write = failure;
        {
            let mut s = TextureCoordinatesScope::new(MockTexDevPtr(&mut d));
            assert!(!s.apply(0, true));
        }
        assert!(d.same(&before));
    }

    let mut external = MockTexDev::default();
    {
        let mut s = TextureCoordinatesScope::new(MockTexDevPtr(&mut external));
        s.apply(0, true);
    }
    external.flags = D3DTTFF_PROJECTED | D3DTTFF_COUNT3;
    external.matrix.m[2][2] = 7.0;
    let changed = external;
    {
        let mut s = TextureCoordinatesScope::new(MockTexDevPtr(&mut external));
        assert!(s.apply(2, true));
    }
    assert!(external.same(&changed));

    // CameraRecoveryCache tests
    let view = matrix::look_at_lh([71.0, 25.0, -36.0], [12.0, 4.0, 19.0], [0.0, 1.0, 0.0]);
    let proj = matrix::perspective_fov_lh(0.88, 16.0 / 9.0, 0.3, 7500.0);
    let vp = matrix::mul(&view, &proj);
    let mut data = Vec::with_capacity(1024);
    for i in 0..1024u32 {
        let mut world = matrix::rotation_yaw_pitch_roll((i as f32) * 0.017, (i as f32) * 0.004, 0.0);
        world.m[3][0] = ((i % 43) as f32) * 5.0;
        world.m[3][1] = (i % 7) as f32;
        world.m[3][2] = -((i % 31) as f32) * 8.0;
        let wvp = matrix::mul(&world, &vp);
        data.push((world, wvp));
    }
    let mut cache = CameraRecoveryCache::new();
    for _pass in 0..2 {
        for &(world, wvp) in &data {
            let mut direct = RecoveredCamera::default();
            let mut stored = RecoveredCamera::default();
            let a = recover_camera(&world, &wvp, &mut direct);
            let b = cache.recover(&world, &wvp, &mut stored);
            assert_eq!(a, b);
            if a {
                assert!(matrix::bytes_eq(&direct.view, &stored.view));
                assert!(matrix::bytes_eq(&direct.projection, &stored.projection));
            }
            let hits = cache.hits;
            assert_eq!(cache.recover(&world, &wvp, &mut stored), a);
            assert_eq!(cache.hits, hits + 1);
        }
    }
    let mut invalid = data[0];
    invalid.0.m[0][0] = f32::NAN;
    let mut value = RecoveredCamera::default();
    recover_camera(&data[0].0, &data[0].1, &mut value);
    let before = value;
    assert!(!cache.recover(&invalid.0, &invalid.1, &mut value));
    assert!(!cache.recover(&invalid.0, &invalid.1, &mut value));
    assert!(matrix::bytes_eq(&before.view, &value.view));
    let mut cut = data[0];
    cut.1.m[0][0] += 0.2;
    let mut direct = RecoveredCamera::default();
    let mut stored = RecoveredCamera::default();
    let cut_ok = recover_camera(&cut.0, &cut.1, &mut direct);
    assert_eq!(cache.recover(&cut.0, &cut.1, &mut stored), cut_ok);
    cache.clear();
    assert_eq!(cache.hits, 0);
    assert_eq!(cache.misses, 0);
}

#[test]
fn shader_fixes() {
    let sprite_pairs: [(u64, u64); 5] = [
        (0x2F8F_7DD0_F37D_6005, 0x835B_1A03_F39E_086A),
        (0x8EFE_A3C6_DEF7_F748, 0x29D7_237D_7CB0_7992),
        (0xDC2F_77B9_2AA0_81C8, 0x69EC_92AC_E408_E2FA),
        (0x5778_B3E9_51E5_F1E4, 0xA62E_7C48_48FB_7150),
        (0x949E_8C98_528D_9AD4, 0x634C_73BF_0907_833E),
    ];
    for i in 0..5 {
        let src = if i == 0 { D3DBLEND_SRCALPHA } else { D3DBLEND_ONE };
        let dst = if i == 1 || i == 4 { D3DBLEND_ONE } else { D3DBLEND_INVSRCALPHA };
        let expected = match i {
            0 => CapturedSprite::StraightAlpha,
            1 => CapturedSprite::RgbAdditive,
            4 => CapturedSprite::TextureAlphaAdditive,
            _ => CapturedSprite::AtlasFirstFrame,
        };
        assert_eq!(vertex_captured_sprite(sprite_pairs[i].0, sprite_pairs[i].1, 1, src, dst, D3DBLENDOP_ADD, 0), expected);
        assert_eq!(vertex_captured_sprite(sprite_pairs[i].0, sprite_pairs[i].1, 1, src, dst, D3DBLENDOP_ADD, 1), CapturedSprite::None);
        assert_eq!(vertex_captured_sprite(sprite_pairs[i].0, sprite_pairs[i].1, 1, src, dst, D3DBLENDOP_SUBTRACT, 0), CapturedSprite::None);
        assert_eq!(vertex_captured_sprite(sprite_pairs[i].0, sprite_pairs[i].1, 0, src, dst, D3DBLENDOP_ADD, 0), CapturedSprite::None);
        for j in 0..5 {
            if i != j {
                assert_eq!(vertex_captured_sprite(sprite_pairs[i].0, sprite_pairs[j].1, 1, src, dst, D3DBLENDOP_ADD, 0), CapturedSprite::None);
            }
        }
    }
    assert!(!is_depth_disabled_soft_sprite(0x949E_8C98_528D_9AD4, 0x634C_73BF_0907_833E, 1, D3DBLEND_ONE, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0));
    assert_eq!(vertex_captured_sprite(0x5AA6_47C3_6853_F701, 0x0A90_8EED_F105_F1D6, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), CapturedSprite::None);
    assert!(is_vertex_captured_fire(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0));
    assert!(!is_vertex_captured_fire(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99, 1, D3DBLEND_ONE, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0));
    assert!(!is_vertex_captured_fire(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 1));
    assert!(!is_vertex_captured_fire(0x2075_EF9E_C6AB_975A, 123, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0));

    // Validate planar texcoord swap
    let validate_swap = |bytes: &[DWORD], pixel: bool| {
        let mut patched = Vec::new();
        let mut restored = Vec::new();
        assert!(swap_planar_texcoord_semantics(bytes, pixel, &mut patched));
        assert_eq!(bytes.len(), patched.len());
        let mut changes = 0u32;
        for i in 0..bytes.len() {
            if bytes[i] != patched[i] {
                changes += 1;
                assert_eq!(bytes[i] ^ patched[i], 1u32 << D3DSP_DCL_USAGEINDEX_SHIFT);
                assert!(i > 0 && (bytes[i - 1] & D3DSI_OPCODE_MASK) == D3DSIO_DCL);
            }
        }
        assert_eq!(changes, 2);
        assert!(swap_planar_texcoord_semantics(&patched, pixel, &mut restored) && restored == bytes);
        let _ = disassemble_shader(&patched);
        let truncated = &bytes[..bytes.len() - 1];
        assert!(!swap_planar_texcoord_semantics(truncated, pixel, &mut restored));
    };

    let vertex = "vs_3_0\ndcl_position v0\ndcl_color v1\ndcl_position o0\ndcl_texcoord o1\ndcl_texcoord1 o2.xy\nmov o0, v0\nmov o1, v1\nmov o2.xy, v0\n";
    let pixel = "ps_3_0\ndcl_texcoord v0.xw\ndcl_texcoord1 v1.xy\ndcl_2d s0\ntexld r0, v1, s0\nmul oC0, r0, v0.x\n";
    let vs_code = assemble_shader(vertex);
    let ps_code = assemble_shader(pixel);
    validate_swap(&vs_code, false);
    validate_swap(&ps_code, true);

    // Validate sampler0 relocation
    let mut relocated = Vec::new();
    assert!(relocate_pixel_sampler0(&ps_code, &mut relocated));
    assert_eq!(ps_code.len() + 3, relocated.len());
    let mut comparable = relocated.clone();
    let mut mat_decls = 0u32;
    let mut at = 1usize;
    while at < comparable.len() {
        let op = comparable[at] & D3DSI_OPCODE_MASK;
        if op == D3DSIO_END {
            break;
        }
        let n = if op == D3DSIO_COMMENT {
            ((comparable[at] & D3DSI_COMMENTSIZE_MASK) >> D3DSI_COMMENTSIZE_SHIFT) as usize
        } else {
            ((comparable[at] & D3DSI_INSTLENGTH_MASK) >> D3DSI_INSTLENGTH_SHIFT) as usize
        };
        if op == D3DSIO_DCL && n == 2 {
            let t = comparable[at + 2];
            let reg_type = ((t & D3DSP_REGTYPE_MASK) >> D3DSP_REGTYPE_SHIFT)
                | ((t & D3DSP_REGTYPE_MASK2) >> D3DSP_REGTYPE_SHIFT2);
            if reg_type == D3DSPR_SAMPLER && (t & D3DSP_REGNUM_MASK) == 0 {
                mat_decls += 1;
                comparable.drain(at..at + 3);
                continue;
            }
        }
        at += n + 1;
    }
    assert_eq!(mat_decls, 1);
    assert_eq!(comparable.len(), ps_code.len());
    let mut changes = 0u32;
    for i in 0..ps_code.len() {
        if ps_code[i] != comparable[i] {
            changes += 1;
            assert_eq!(ps_code[i] ^ comparable[i], 15);
            let reg_type = ((ps_code[i] & D3DSP_REGTYPE_MASK) >> D3DSP_REGTYPE_SHIFT)
                | ((ps_code[i] & D3DSP_REGTYPE_MASK2) >> D3DSP_REGTYPE_SHIFT2);
            assert_eq!(reg_type, D3DSPR_SAMPLER);
        }
    }
    assert!(changes >= 2);
    let _ = disassemble_shader(&relocated);
    let mut again = Vec::new();
    assert!(!relocate_pixel_sampler0(&relocated, &mut again));
    assert!(!relocate_pixel_sampler0(&ps_code[..ps_code.len() - 1], &mut again));

    // Remaining shader_fixes policy checks
    assert_eq!(captured_texcoord_index(0x2DA4_5388_621A_67BD, 0x80FB_470E_19F6_F433), 0);
    assert_eq!(captured_texcoord_index(0xB192_9B81_6C9F_CB94, 0x04BF_8D05_C322_A0D6), 0);
    assert_eq!(captured_texcoord_index(0xC686_1132_781A_82DD, 0x5DF4_32AB_7A62_9A90), -1);
    assert!(is_planar_lod_pair(0xC686_1132_781A_82DD, 0x5DF4_32AB_7A62_9A90));
    assert!(!is_planar_lod_pair(0xC686_1132_781A_82DD, 0x123));
    assert_eq!(verified_albedo_sampler(0xB8CE_A50E_7314_F106), 4);
    assert_eq!(verified_albedo_sampler(0x2663_2311_C1D3_EB18), 5);
    assert_eq!(captured_texcoord_index(0x2663_2311_C1D3_EB18, 0x32A4_8FBE_7797_F74F), 0);
    assert_eq!(captured_texcoord_index(0xAD1D_07A9_D5D1_4821, 0xC542_56E3_77F1_8198), 0);
    assert_eq!(baked_vehicle_paint_register(0xAD1D_07A9_D5D1_4821, 0xC542_56E3_77F1_8198), 47);
    assert_eq!(baked_vehicle_paint_register(0xAD1D_07A9_D5D1_4821, 0x123), -1);
    let mut bus_fade = 0u32;
    assert!(bus_paint_fade(0xAD1D_07A9_D5D1_4821, 0xC542_56E3_77F1_8198, D3DBLEND_SRCALPHA, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0.5, &mut bus_fade) && bus_fade == 0x80ff_ffff);
    assert!(!bus_paint_fade(0xAD1D_07A9_D5D1_4821, 0xC542_56E3_77F1_8198, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0.5, &mut bus_fade));
    assert!(!bus_paint_fade(0xAD1D_07A9_D5D1_4821, 1, D3DBLEND_SRCALPHA, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0.5, &mut bus_fade));
    assert!(!bus_paint_fade(0xAD1D_07A9_D5D1_4821, 0xC542_56E3_77F1_8198, D3DBLEND_SRCALPHA, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, f32::NAN, &mut bus_fade));
    assert_eq!(verified_albedo_sampler(0x123), -1);
    assert_eq!(verified_albedo_sampler(0xC47E_4AD3_72BF_2461), 5);
    assert_eq!(verified_albedo_sampler(0x8A85_DCAC_D635_C803), 5);
    assert_eq!(captured_texcoord_index(0x8A85_DCAC_D635_C803, 0x4097_61DB_6386_0A76), 0);
    assert!(is_direct_sprite_pair(0x5778_B3E9_51E5_F1E4, 0xA62E_7C48_48FB_7150));
    assert!(!is_direct_sprite_pair(0x5778_B3E9_51E5_F1E4, 0x123));
    assert!(is_volume_smoke_pair(0xFC63_1B22_7FDD_F45E, 0x5BD6_1BB0_6A9A_F760));
    assert!(!is_volume_smoke_pair(0xFC63_1B22_7FDD_F45E, 0x123));
    assert_eq!(captured_texcoord_index(0xC47E_4AD3_72BF_2461, 0xD935_A201_1848_04DA), 0);
    assert_eq!(verified_albedo_sampler(0xA144_9554_38BF_455D), -1);
    assert!(is_water_material_pair(0xA144_9554_38BF_455D, 0x5EFC_09D4_4255_7467));
    assert!(!is_water_material_pair(0xA144_9554_38BF_455D, 0x123));
    assert!(is_water_material_pair(0x32D4_BFB7_69F6_C4BC, 0x4724_11AE_A125_B1C0));
    assert!(!is_water_material_pair(0x123, 0x5EFC_09D4_4255_7467));
    assert!(!is_depth_color_prepass(0x7222_95CE_8D3A_A377));

    let light_ps = 0x72F5_EA36_6B1A_4A7D;
    let light_vs = 0xFDC5_2BE6_B3BE_23B5;
    assert_eq!(verified_additive_pass(light_ps, light_vs, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), RasterPass::AdditiveLight);
    assert_eq!(verified_additive_pass(light_ps, light_vs, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 1), RasterPass::None);
    assert_eq!(verified_additive_pass(light_ps, light_vs, 0, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), RasterPass::None);
    assert_eq!(verified_additive_pass(light_ps, light_vs, 1, D3DBLEND_SRCALPHA, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0), RasterPass::None);
    assert_eq!(verified_additive_pass(light_ps, 0x123, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), RasterPass::None);
    assert_eq!(verified_additive_pass(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), RasterPass::SoftEffect);
    assert_eq!(solid_vehicle_register(0x7222_95CE_8D3A_A377, 0xD7BE_4CA0_C338_62D8), 46);
    assert_eq!(solid_vehicle_register(0x7222_95CE_8D3A_A377, 0x123), -1);
    assert!(is_soft_sprite_pair(0xDC2F_77B9_2AA0_81C8, 0x69EC_92AC_E408_E2FA));
    assert!(is_rgb_only_additive_pair(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99));
    assert!(!is_rgb_only_additive_pair(0xDC2F_77B9_2AA0_81C8, 0x69EC_92AC_E408_E2FA));
    assert!(is_window_glow_pair(0x1B6A_8783_2A52_6035, 0x6703_5272_E57C_73C5));
    assert!(!is_window_glow_pair(0x1B6A_8783_2A52_6035, 0x123));

    let mut glow = 0u32;
    assert!(window_glow_intensity(1.0, 0.5, 1.0, &mut glow) && glow == 0xff80_8080);
    assert!(window_glow_intensity(0.0, 1.0, 8.0, &mut glow) && glow == 0xff00_0000);
    assert!(window_glow_intensity(1.0, 2.0, 8.0, &mut glow) && glow == 0xffff_ffff);
    assert!(!window_glow_intensity(-1.0, 1.0, 1.0, &mut glow));
    assert!(!is_soft_sprite_pair(0xDC2F_77B9_2AA0_81C8, 0x123));
    assert!(is_soft_sprite_blend(1, D3DBLEND_ONE, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 0));
    assert!(!is_soft_sprite_blend(1, D3DBLEND_ONE, D3DBLEND_INVSRCALPHA, D3DBLENDOP_ADD, 1));
    assert_eq!(verified_additive_pass(0x949E_8C98_528D_9AD4, 0x634C_73BF_0907_833E, 1, D3DBLEND_ONE, D3DBLEND_ONE, D3DBLENDOP_ADD, 0), RasterPass::SoftEffect);

    let (mut glass, mut fade) = (0u32, 0u32);
    let glass_rgb = [0.03306f32, 0.03306, 0.03306, 0.0];
    assert!(is_vehicle_glass_pair(0x9ACD_D5C8_2A8C_03CE, 0x569A_A5D7_D2C6_048B));
    assert!(!is_vehicle_glass_pair(0x9ACD_D5C8_2A8C_03CE, 123));
    assert!(pack_glass_material(&glass_rgb, 0.6, 1.0, &mut glass, &mut fade) && glass == 0x9908_0808 && fade == 0xffff_ffff);
    let stable_glass = glass;
    assert!(pack_glass_material(&glass_rgb, 0.6, 0.5, &mut glass, &mut fade) && glass == stable_glass && fade == 0x80ff_ffff);
    assert!(!pack_glass_material(&glass_rgb, 0.6, f32::NAN, &mut glass, &mut fade));
    assert!(!pack_glass_material(&glass_rgb, -0.1, 1.0, &mut glass, &mut fade));
    assert!(is_direct_sprite_pair(0x2F8F_7DD0_F37D_6005, 0x835B_1A03_F39E_086A));

    let mut packed = 0u32;
    let mut paint = [0.431373f32, 0.254902005, 0.0862749964, 0.0];
    assert!(pack_vehicle_paint(&paint, &mut packed) && packed == d3dcolor_argb(255, 110, 65, 22));
    paint[0] = f32::NAN;
    assert!(!pack_vehicle_paint(&paint, &mut packed));
    paint[0] = 1.01;
    assert!(!pack_vehicle_paint(&paint, &mut packed));

    assert_eq!(verified_albedo_sampler(0x1559_FD7C_EBA2_424E), 1);
    assert_eq!(captured_texcoord_index(0x1559_FD7C_EBA2_424E, 0x7213_F080_B725_08C8), 0);
    assert_eq!(captured_texcoord_index(0x1559_FD7C_EBA2_424E, 0x123), -1);

    let mut diag = D3DSURFACE_DESC {
        pool: D3DPOOL_MANAGED,
        format: D3DFMT_DXT5,
        width: 256,
        height: 256,
        ..Default::default()
    };
    assert!(is_managed_diagnostic_texture(&diag));
    diag.pool = D3DPOOL_DEFAULT;
    assert!(!is_managed_diagnostic_texture(&diag));
    diag.pool = D3DPOOL_MANAGED;
    diag.usage = D3DUSAGE_RENDERTARGET;
    assert!(!is_managed_diagnostic_texture(&diag));
    diag.usage = 0;
    diag.width = 2048;
    diag.height = 512;
    assert!(is_managed_diagnostic_texture(&diag));
    diag.height = 2048;
    assert!(!is_managed_diagnostic_texture(&diag));
    diag.width = 0;
    diag.height = 256;
    assert!(!is_managed_diagnostic_texture(&diag));
    diag.width = 256;
    diag.format = D3DFMT_D24S8;
    assert!(!is_managed_diagnostic_texture(&diag));

    assert!(is_opaque_midground(0x60F8_D280_1374_E3BB, 0x04BF_8D05_C322_A0D6, 1.0));
    assert!(is_opaque_midground(0xB192_9B81_6C9F_CB94, 0x04BF_8D05_C322_A0D6, 1.0));
    assert!(!is_opaque_midground(0x60F8_D280_1374_E3BB, 0x04BF_8D05_C322_A0D6, 0.5));
    assert!(!is_opaque_midground(0x60F8_D280_1374_E3BB, 0x04BF_8D05_C322_A0D6, 0.0));
    assert!(!is_opaque_midground(0xB8CE_A50E_7314_F106, 0xE8EE_89F9_CA3F_4BE0, 1.0));
    assert!(!is_opaque_midground(0x60F8_D280_1374_E3BB, 0x123, 1.0));
    assert!(!is_opaque_midground(0x60F8_D280_1374_E3BB, 0x04BF_8D05_C322_A0D6, f32::NAN));

    assert!(is_captured_zfill_pair(0xEF27_8C5B_532B_80E4, 0x8B5F_0F54_DF02_2C14));
    assert!(is_captured_zfill_pair(0xCBCE_F46B_B22A_3D94, 0x6703_5272_E57C_73C5));
    assert!(is_captured_zfill_pair(0xCBCE_F46B_B22A_3D94, 0x8383_0052_1A88_A4D9));
    assert!(!is_captured_zfill_pair(0xCBCE_F46B_B22A_3D94, 0x8B5F_0F54_DF02_2C14));
    assert!(!is_captured_zfill_pair(0x8A64_A055_E21D_F2D4, 0x6703_5272_E57C_73C5));

    let mut tile = D3DVIEWPORT9 {
        x: 1024,
        y: 1024,
        width: 1024,
        height: 1024,
        min_z: 0.0,
        max_z: 1.0,
    };
    assert!(is_captured_shadow_viewport(&tile));
    tile.x = 1;
    assert!(!is_captured_shadow_viewport(&tile));

    let mut atlas = D3DSURFACE_DESC {
        width: 2048,
        height: 2048,
        usage: D3DUSAGE_RENDERTARGET,
        format: D3DFMT_A8B8G8R8,
        ..Default::default()
    };
    assert!(is_captured_shadow_target(&atlas, 0, 1));
    assert!(!is_captured_shadow_target(&atlas, 7, 1));
    assert!(!is_captured_shadow_target(&atlas, 0, 0));
    atlas.format = make_fourcc(b'N', b'U', b'L', b'L');
    assert!(is_captured_shadow_target(&atlas, 0, 1));
    assert!(!is_captured_shadow_target(&atlas, 0, 0));
    atlas.width = 1024;
    assert!(!is_captured_shadow_target(&atlas, 0, 1));
    atlas.width = 2048;
    atlas.format = D3DFMT_A16B16G16R16F;
    assert!(!is_captured_shadow_target(&atlas, 0, 1));

    assert!(is_depth_color_prepass(0x7290_FA76_0AE1_AC70));
    assert!(!is_depth_color_prepass(0x2DA4_5388_621A_67BD));
    assert!(is_depth_color_prepass(0xB2C0_1D3C_827E_DDFB));
    assert!(is_depth_color_prepass(0x4691_885B_D714_772E));
    assert!(!is_depth_color_prepass(0x693A_12B5_9715_A972));
}

#[test]
fn smoke_shader() {
    unsafe {
        let mut code: *mut ID3DXBuffer = std::ptr::null_mut();
        let mut errors: *mut ID3DXBuffer = std::ptr::null_mut();
        let mut table: *mut ID3DXConstantTable = std::ptr::null_mut();
        let hr = D3DXCompileShader(
            K_SMOKE_VERTEX_SHADER.as_ptr() as *const i8,
            K_SMOKE_VERTEX_SHADER.len() as u32,
            std::ptr::null(),
            std::ptr::null_mut(),
            b"main\0".as_ptr() as *const i8,
            b"vs_3_0\0".as_ptr() as *const i8,
            D3DXSHADER_OPTIMIZATION_LEVEL3,
            &mut code,
            &mut errors,
            &mut table,
        );
        if !succeeded(hr) {
            let msg = if !errors.is_null() {
                CStr::from_ptr(d3dx_buffer_ptr(errors) as *const i8).to_string_lossy().into_owned()
            } else {
                String::from("no compiler message")
            };
            com_release(errors);
            panic!("smoke shader compile failed: {msg}");
        }
        let regs = [
            ("wvp", 0u32, 4u32, D3DXRS_FLOAT4),
            ("worldRows", 4, 3, D3DXRS_FLOAT4),
            ("eyeObject", 10, 1, D3DXRS_FLOAT4),
            ("moveDir", 11, 1, D3DXRS_FLOAT4),
            ("tiling", 12, 1, D3DXRS_FLOAT4),
            ("gameTime", 13, 1, D3DXRS_FLOAT4),
            ("speed", 14, 1, D3DXRS_FLOAT4),
            ("colour0", 220, 1, D3DXRS_FLOAT4),
            ("colour1", 221, 1, D3DXRS_FLOAT4),
            ("parameters", 222, 1, D3DXRS_FLOAT4),
            ("noiseVolume", 0, 1, D3DXRS_SAMPLER),
        ];
        for (name, index, count_exp, set) in regs {
            let cname = CString::new(name).unwrap();
            let h = d3dx_ctab_get_constant_by_name(table, std::ptr::null(), cname.as_ptr());
            assert!(!h.is_null(), "missing constant {name}");
            let mut desc = D3DXCONSTANT_DESC::default();
            let mut count = 1u32;
            assert!(succeeded(d3dx_ctab_get_constant_desc(table, h, &mut desc, &mut count)));
            assert_eq!(desc.register_index, index, "{name} index");
            assert_eq!(desc.register_count, count_exp, "{name} count");
            assert_eq!(desc.register_set, set, "{name} register set");
        }
        let mut semantics = [D3DXSEMANTIC::default(); MAXD3DDECLLENGTH];
        let mut count = 0u32;
        assert!(succeeded(D3DXGetShaderOutputSemantics(
            d3dx_buffer_ptr(code) as *const DWORD,
            semantics.as_mut_ptr(),
            &mut count
        )));
        let (mut colour, mut uv, mut position) = (false, false, false);
        for s in semantics.iter().take(count as usize) {
            colour |= s.usage == D3DDECLUSAGE_COLOR as u32 && s.usage_index == 0;
            uv |= s.usage == D3DDECLUSAGE_TEXCOORD as u32 && s.usage_index == 0;
            position |= s.usage == D3DDECLUSAGE_POSITION as u32;
        }
        assert!(colour && uv && position);

        let bytecode = std::slice::from_raw_parts(
            d3dx_buffer_ptr(code) as *const DWORD,
            (d3dx_buffer_size(code) / 4) as usize,
        );
        let text = disassemble_shader(bytecode);
        assert!(text.contains("dcl_volume s0") && text.contains("texldl"));
        com_release(table);
        com_release(code);
        com_release(errors);
    }
}

#[test]
fn particle_math() {
    let mut block: [u8; 16] = [0x50, 0xfa, 0x50, 0xfa, 0x50, 0xfa, 0x50, 0xfa, 255, 255, 0, 0, 0, 0, 0, 0];
    let mut out = [0u8; 16];
    premultiply_particle_block(&block, &mut out, 2, false);
    assert_eq!(block[..8], out[..8]);
    for i in 0..16u32 {
        let p = decode_paint_texel(&out, i, 2);
        let a = (i % 4) * 85;
        assert_eq!(p, (a << 24) | (a << 16) | (a << 8) | a);
    }
    block[..8].fill(255);
    premultiply_particle_block(&block, &mut out, 2, true);
    assert_eq!(block, out);
    block[..8].fill(0);
    premultiply_particle_block(&block, &mut out, 2, true);
    for i in 0..16u32 {
        assert_eq!(decode_paint_texel(&out, i, 2), 0);
    }
    block[0] = 255;
    block[1] = 0;
    block[2] = 0x88;
    block[3] = 0xc6;
    block[4] = 0xfa;
    premultiply_particle_block(&block, &mut out, 3, false);
    assert_eq!(block[..8], out[..8]);
    for i in 0..16u32 {
        assert_eq!(decode_paint_texel(&block, i, 3) >> 24, decode_paint_texel(&out, i, 3) >> 24);
    }
    assert_eq!(premultiplied_channel(255, 128, false), 128);
    assert_eq!(premultiplied_channel(255, 128, true), 188);
}

#[test]
fn particle_blend() {
    let source = "vs_3_0\ndcl_position v0\ndcl_color v1\ndcl_position o0\ndcl_color o4\nmov o0, v0\nmov o4, v1\n";
    let mut result = Vec::new();
    assert!(build_particle_residual_shader(&assemble_shader(source), &mut result));
    let text = disassemble_shader(&result);
    assert!(text.contains("dcl_color o4"));
    assert!(text.contains("mov o0, v0"));
    assert!(text.contains("mov_sat r30.x, r31.w"));
    assert!(!build_particle_residual_shader(
        &assemble_shader(&format!("{source}mov r30, v1\n")),
        &mut result
    ));
    assert!(!build_particle_residual_shader(
        &assemble_shader(&format!("{source}mov r0, c255\n")),
        &mut result
    ));
    assert!(!build_particle_residual_shader(
        &assemble_shader("vs_3_0\ndcl_position v0\ndcl_position o0\nmov o0, v0\n"),
        &mut result
    ));
}

#[test]
fn world_bridge() {
    assert!(accept_plugin_hotkeys(10, 10, false, 0, 0));
    assert!(accept_plugin_hotkeys(20, 10, true, 1, 20));
    assert!(!accept_plugin_hotkeys(30, 10, true, 1, 20));
    assert!(!accept_plugin_hotkeys(20, 10, false, 1, 20));
    assert!(!accept_plugin_hotkeys(20, 10, true, 3, 20));
    assert!(!accept_plugin_hotkeys(0, 10, true, 1, 0));

    let mut edge = HotkeyEdge::default();
    assert_eq!(plugin_hotkey(2, 0), 0);
    assert_eq!(plugin_hotkey(0, 0), 0x75);
    assert_eq!(plugin_hotkey(1, 0), 0x76);
    assert_eq!(plugin_hotkey(3, 0), 0x78);
    assert_eq!(plugin_hotkey(2, 0x91), 0x91);
    assert_eq!(plugin_hotkey(2, 999), 0);
    assert!(valid_capture_label("normal-fire"));
    assert!(valid_capture_label("thermal-fire"));
    assert!(valid_capture_label("normal-transform"));
    assert!(valid_capture_label("bus"));
    assert!(!valid_capture_label(""));
    assert!(!valid_capture_label("normal-fire\ncommand"));
    assert!(!valid_capture_label("../../other"));
    assert!(!edge.pressed(true, false) && !edge.pressed(true, true));
    assert!(!edge.pressed(false, true) && edge.pressed(true, true) && !edge.pressed(true, true));

    let identity: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    let mut sun = SunPose::default();
    let captured = [0.0805779546f32, -0.982329249, 0.168927178];
    assert!(recover_sky_sun(&captured, &identity, &mut sun));
    let len_sq: f32 = sun.ray.iter().map(|v| v * v).sum();
    assert!((len_sq - 1.0).abs() < 1e-6 && sun.elevation > 68.0 && sun.elevation < 70.0);
    let rad = 0.017453292519943295f32;
    let reconstructed = [
        (sun.elevation * rad).cos() * (sun.rotation * rad).sin(),
        (sun.elevation * rad).sin(),
        (sun.elevation * rad).cos() * (sun.rotation * rad).cos(),
    ];
    for i in 0..3 {
        assert!((reconstructed[i] + sun.ray[i]).abs() < 1e-5);
    }
    assert!(recover_sky_sun(&[0.0, -1.0, 0.0], &identity, &mut sun) && (sun.elevation - 90.0).abs() < 1e-4);
    assert!(recover_sky_sun(&[0.0, 1.0, 0.0], &identity, &mut sun) && (sun.elevation + 90.0).abs() < 1e-4);
    assert!(!recover_sky_sun(&[0.0, 0.0, 0.0], &identity, &mut sun));
    assert!(!recover_sky_sun(&[0.0, f32::NAN, 0.0], &identity, &mut sun));
    assert!(!recover_sky_sun(&[0.0, -0.5, 0.0], &identity, &mut sun));
    let mut translated = identity;
    translated[12] = 100000.0;
    translated[13] = 7500.0;
    let mut reference = SunPose::default();
    recover_sky_sun(&captured, &identity, &mut reference);
    recover_sky_sun(&captured, &translated, &mut sun);
    assert_eq!(sun.ray, reference.ray);
    let rotated = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    recover_sky_sun(&captured, &rotated, &mut sun);
    assert!((sun.ray[0] + reference.ray[2]).abs() < 1e-6 && (sun.ray[2] - reference.ray[0]).abs() < 1e-6);

    for count in [0u32, 1, 31, 32, 33, 63, 64, 65] {
        let input = [0xa555_aaaa_u32, 0xf0f0_5555, 0xffff_ffff, 0xffff_ffff, 0];
        let mut output = [0xdead_beef_u32; 5];
        assert!(unsafe { copy_visibility_candidates(input.as_ptr(), output.as_mut_ptr(), count) });
        for bit in 0..count {
            let w = (bit / 32) as usize;
            assert_eq!((input[w] ^ output[w]) & (1u32 << (bit % 32)), 0);
        }
        let words = ((count + 31) / 32) as usize;
        assert_eq!(output[words], 0xdead_beef);
        if count % 32 != 0 {
            assert_eq!(output[words - 1] >> (count % 32), 0);
        }
    }
    let mut alias = 0xffff_ffffu32;
    assert!(unsafe { copy_visibility_candidates(&alias, &mut alias, 5) } && alias == 31);
    assert!(!unsafe { copy_visibility_candidates(std::ptr::null(), &mut alias, 1) } && alias == 31);
    assert!(!unsafe { copy_visibility_candidates(&alias, &mut alias, 1_048_577) } && alias == 31);
    assert!(unsafe { copy_visibility_candidates(std::ptr::null(), std::ptr::null_mut(), 0) });

    let mut planes = [
        1.0f32, 0.0, 0.0, -10.0, -1.0, 0.0, 0.0, -10.0, 0.0, 1.0, 0.0, -10.0, 0.0, -1.0, 0.0, -10.0,
        0.0, 0.0, 1.0, -10.0, 0.0, 0.0, -1.0, -10.0,
    ];
    assert!(expand_visibility_planes(&mut planes, 6, 5.0));
    assert_eq!(planes[3], -15.0);
    assert_eq!(planes[7], -15.0);
    assert!(!expand_visibility_planes(&mut planes, 9, 5.0));
    assert!(!expand_visibility_planes(&mut planes, 6, 21.0));
    assert!(expand_visibility_planes(&mut planes, 6, 8.0) && planes[3] == -23.0);

    let mut original = [0u32; 64];
    let expanded = [0xffff_ffffu32; 64];
    original[0] = 0xff;
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 128), 8);
    assert_eq!(original[0] & 0xff, 0xff);
    original.fill(0xffff_ffff);
    original[63] = 0;
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 128), 32);
    original.fill(0);
    original[0] = 0xffff_ffff;
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 128), 8);
    original.fill(0);
    original[0] = 0xff;
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 4), 4);
    assert_eq!(original[0], 0xfff);
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 0), 0);
    assert_eq!(original[0], 0xfff);

    let mut budget = VisibilityFrameBudget::default();
    for _ in 0..100 {
        assert!(!budget.admit(false));
    }
    assert_eq!(budget.tasks, 0);
    for _ in 0..4 {
        assert!(budget.admit(true));
    }
    assert!(!budget.admit(true));
    budget = VisibilityFrameBudget::default();
    assert!(budget.admit(true));
    budget.finish(0.51);
    assert!(!budget.admit(true));
    budget = VisibilityFrameBudget::default();
    budget.finish(f64::NAN);
    assert!(!budget.admit(true));

    assert_eq!(validate_visibility_task(2048, 6, true), VisibilityReject::None);
    assert_eq!(validate_visibility_task(4097, 6, true), VisibilityReject::Count);
    assert_eq!(validate_visibility_task(2048, 4, true), VisibilityReject::Planes);
    assert_eq!(validate_visibility_task(2048, 6, false), VisibilityReject::Output);

    let eye = [0.0f32, 0.0, 0.0];
    let perspective = [
        1.0f32, 0.0, -1.0, 0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 0.0, -1.0, -1.0, 0.0,
        0.0, 0.0, -1.0, 0.3, 0.0, 0.0, 1.0, -7500.0,
    ];
    assert!(camera_matches_visibility_planes(&perspective, &eye, 30, 1.0));
    assert!(is_full_visibility_view(&perspective, &eye, 30));
    assert!(is_full_visibility_view(&perspective, &[3.0, 1.0, 2.0], 30));
    let mut spotlight = perspective;
    spotlight[23] = -50.0;
    assert!(!is_full_visibility_view(&spotlight, &eye, 30));
    assert!(!camera_matches_visibility_planes(&perspective, &[100.0, 0.0, 0.0], 30, 1.0));
    assert!(!camera_matches_visibility_planes(&perspective, &eye, 101, 1.0));

    let mut local_planes = [0.0f32; 24];
    assert!(make_local_visibility_planes(&mut local_planes, &eye, 32.0));
    assert!(!camera_matches_visibility_planes(&local_planes, &eye, 0, 1.0));
    assert!(!is_full_visibility_view(&local_planes, &eye, 0));
    let in_volume = |pt: [f32; 3]| -> bool {
        for i in 0..6 {
            let p = &local_planes[4 * i..4 * i + 4];
            if p[0] * pt[0] + p[1] * pt[1] + p[2] * pt[2] + p[3] > 0.0 {
                return false;
            }
        }
        true
    };
    assert!(in_volume([0.0, 0.0, -20.0]) && !in_volume([0.0, 0.0, -100.0]));

    let mut visible = [1u32];
    let mut nearby = [0xffu32];
    let boxes: [f32; 48] = [
        100.0, 0.0, 0.0, 101.0, 1.0, 1.0, 20.0, 0.0, 0.0, 21.0, 1.0, 1.0, 0.0, 0.0, -5.0, 1.0,
        1.0, -4.0, 1.0, 0.0, 0.0, 2.0, 1.0, 1.0, 0.0, 0.0, 80.0, 1.0, 1.0, 81.0, 0.0, 0.0, 70.0,
        1.0, 1.0, 71.0, 4.0, 0.0, 0.0, 3.0, 1.0, 1.0, 5.0, 0.0, 0.0, 6.0, 1.0, 1.0,
    ];
    assert_eq!(merge_nearby_visibility(&mut visible, &nearby, &boxes, 8, &eye, 32.0, 2), 2);
    assert_eq!(visible[0], 13);
    visible[0] = 1;
    nearby[0] = 2;
    assert_eq!(merge_nearby_visibility(&mut visible, &nearby, &boxes, 8, &eye, 32.0, 16), 1);
    assert_eq!(visible[0], 3);
    assert!(!make_local_visibility_planes(&mut local_planes, &eye, 65.0));
    assert_eq!(merge_nearby_visibility(&mut visible, &nearby, &boxes, 4097, &eye, 32.0, 16), 0);

    original.fill(0);
    for i in 0..16 {
        original[i] = 0xffff_ffff;
    }
    assert_eq!(merge_visibility_margin(&mut original, &expanded, 2048, 16), 16);
    assert_eq!(original[16], 0xffff);
    for i in 0..16 {
        assert_eq!(original[i], 0xffff_ffff);
    }

    assert!(is_original_sky(1, 0, 1500));
    assert!(!is_original_sky(1, 1, 0));
    assert!(!is_original_sky(1, 2, 0));
    assert!(!is_original_sky(1, 0, 1501));
    assert!(!is_original_sky(2, 0, 0));

    let mut sun_color = [1.0f32, 0.876734197, 0.573089659];
    let mut radiance = [0.0f32; 3];
    assert!(sky_sun_radiance(&sun_color, 2.0, &mut radiance));
    assert!((radiance[1] - 1.753468394).abs() < 1e-6);
    sun_color[1] = -1.0;
    assert!(!sky_sun_radiance(&sun_color, 2.0, &mut radiance));
    sun_color[1] = 0.5;
    assert!(!sky_sun_radiance(&sun_color, 101.0, &mut radiance));
}

#[test]
fn paint_math() {
    for src in [1u32, 7, 64, 127, 512, 1024] {
        for dst in [1u32, 9, 64, 113, 511, 512] {
            for i in 0..dst {
                let expected = (src - 1).min((((2 * i + 1) as u64 * src as u64) / (2 * dst as u64)) as u32);
                assert_eq!(paint_sample_index(i, src, dst), expected);
            }
        }
    }
    let mut inputs = [
        PaintImage { w: 9, h: 5, pixels: Vec::new() },
        PaintImage { w: 3, h: 7, pixels: Vec::new() },
        PaintImage { w: 8, h: 4, pixels: Vec::new() },
    ];
    let mut seed = 7u32;
    for input in &mut inputs {
        input.pixels.resize((input.w * input.h) as usize, 0);
        for pixel in &mut input.pixels {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *pixel = seed;
        }
    }
    let paint = [0.431f32, 0.255, 0.086];
    for stripe in [0.0f32, 0.123, 0.99] {
        let mut actual = Vec::new();
        bake_vehicle_base(&inputs, 9, 5, &paint, stripe, &mut actual);
        for y in 0..5u32 {
            for x in 0..9u32 {
                let mut sample = [0u32; 3];
                for s in 0..3 {
                    let tex = &inputs[s];
                    let sy = (2 * y + 1) * tex.h / 10;
                    let sx = (2 * x + 1) * tex.w / 18;
                    sample[s] = tex.pixels[(sy * tex.w + sx) as usize];
                }
                let mut expected = 0xff00_0000u32;
                let scale = (((x as f32 + 0.5) / 9.0 - stripe) / (1.0 - stripe)).clamp(0.0, 1.0);
                for c in 0..3 {
                    let shift = 16 - 8 * c;
                    let value = paint_channel(
                        ((sample[0] >> shift) & 255) as f32 / 255.0,
                        ((sample[1] >> 16) & 255) as f32 / 255.0,
                        ((sample[2] >> shift) & 255) as f32 / 255.0,
                        (sample[2] >> 24) as f32 / 255.0,
                        paint[c],
                        scale,
                    );
                    expected |= ((value * 255.0 + 0.5) as u32) << shift;
                }
                assert_eq!(expected, actual[(y * 9 + x) as usize]);
            }
        }
    }

    let mut entries = [PaintResidency::default(); 32];
    for i in 0..entries.len() {
        assert_eq!(choose_paint_slot(&entries, 10), i as i32);
        entries[i] = PaintResidency { occupied: true, last_use: 10 };
    }
    for frame in 11..600u32 {
        for e in &mut entries {
            e.last_use = frame;
        }
        for _ in 0..8 {
            assert_eq!(choose_paint_slot(&entries, frame), -1);
        }
    }
    entries[7].last_use = 400;
    assert_eq!(choose_paint_slot(&entries, 600), 7);
    for e in &mut entries {
        e.last_use = 0xffff_fff0;
    }
    assert_eq!(choose_paint_slot(&entries, 20), -1);
    assert!(choose_paint_slot(&entries, 200) >= 0);

    assert!((paint_channel(0.8, 0.0, 0.4, 1.0, 0.2, 0.0) - 0.8).abs() < 1e-6);
    assert!((paint_channel(0.0, 1.0, 0.4, 1.0, 0.2, 0.0) - 0.2).abs() < 1e-6);
    assert!((paint_channel(0.8, 0.5, 0.4, 1.0, 0.2, 0.0) - 0.45).abs() < 1e-6);
    assert!((paint_channel(0.8, 0.5, 0.4, 0.5, 0.2, 1.0) - 0.24).abs() < 1e-6);

    let block: [u8; 16] = [0x00, 0xf8, 0xe0, 0x07, 0xe4, 0xe4, 0xe4, 0xe4, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(decode_paint_texel(&block, 0, 1), 0xffff_0000);
    assert_eq!(decode_paint_texel(&block, 1, 1), 0xff00_ff00);
    assert_eq!(decode_paint_texel(&block, 2, 1), 0xffaa_5500);
    let transparent = [0u8, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    assert_eq!(decode_paint_texel(&transparent, 0, 1), 0);
    let mut bc3 = [0u8; 16];
    bc3[0] = 255;
    bc3[1] = 0;
    bc3[8..16].copy_from_slice(&block[..8]);
    assert_eq!(decode_paint_texel(&bc3, 0, 3), 0xffff_0000);
    bc3[0] = 0;
    bc3[1] = 255;
    bc3[2] = 6;
    assert_eq!(decode_paint_texel(&bc3, 0, 3) >> 24, 0);
    bc3[2] = 7;
    assert_eq!(decode_paint_texel(&bc3, 0, 3) >> 24, 255);

    for format in [1u32, 2, 3] {
        for width in [1u32, 7, 65] {
            let height = width + 2;
            let bytes = if format == 1 { 8usize } else { 16 };
            let pitch = ((width as usize + 3) / 4) * bytes + 8;
            let mut source = vec![0u8; pitch * ((height as usize + 3) / 4)];
            let mut s = 45555u32;
            for b in &mut source {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                *b = (s >> 24) as u8;
            }
            let mut reference = vec![0u32; (width * height) as usize];
            let mut decoded = vec![0u32; (width * height) as usize];
            for y in 0..height {
                for x in 0..width {
                    let off = (y as usize / 4) * pitch + (x as usize / 4) * bytes;
                    reference[(y * width + x) as usize] =
                        decode_paint_texel(&source[off..off + bytes], 4 * (y % 4) + (x % 4), format);
                }
            }
            decode_bc_image(&source, pitch, format, width, height, &mut decoded);
            assert_eq!(reference, decoded);
        }
    }
}

#[test]
fn texture_hash_and_vehicle_pbr() {
    let d: Vec<u8> = (0..1024usize).map(|i| i as u8).collect();
    assert_eq!(long_texture_hash(&d[..240]), 0);
    assert_eq!(long_texture_hash(&d), 0xA870_F929_8439_8D22);

    let mut keys = BTreeSet::new();
    keys.insert(0x1234_5678_9ABC_DEF0);
    keys.insert(0x1020_3040_5060_7080);
    let layer = vehicle_pbr::layer(&keys);
    assert_eq!(vehicle_pbr::read_keys(&layer), keys);
    assert!(!layer.contains("diffuse_texture"));
    assert!(!layer.contains("opacity_constant"));
    assert!(vehicle_pbr::read_keys("# vehicle-key=123456789ABCDEF0\n").is_empty());
    assert_eq!(
        vehicle_pbr::read_keys(&format!("{layer}# vehicle-key=INVALIDINVALIDXX\n")),
        keys
    );
    let windows_layer = layer.replace('\n', "\r\n");
    assert_eq!(vehicle_pbr::read_keys(&windows_layer), keys);
}

#[test]
fn smart360_culling_tiers_and_invalid_bounds() {
    let cfg = Smart360Config::default().sanitized();
    // V57 tightened 4-tier distance/radius table:
    // 0-40m -> 0.45m | 40-150m -> 2.0m | 150-350m -> 7.5m | >350m -> 20.0m
    assert!((smart360_min_radius(0.0, &cfg) - 0.45).abs() < 1e-4);
    assert!((smart360_min_radius(40.0, &cfg) - 0.45).abs() < 1e-4);
    assert!((smart360_min_radius(40.1, &cfg) - 2.0).abs() < 1e-4);
    assert!((smart360_min_radius(150.0, &cfg) - 2.0).abs() < 1e-4);
    assert!((smart360_min_radius(150.1, &cfg) - 7.5).abs() < 1e-4);
    assert!((smart360_min_radius(350.0, &cfg) - 7.5).abs() < 1e-4);
    assert!((smart360_min_radius(350.1, &cfg) - 20.0).abs() < 1e-4);
    assert!((smart360_min_radius(1800.0, &cfg) - 20.0).abs() < 1e-4);

    let perspective = [
        1.0f32, 0.0, -1.0, 0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 0.0, -1.0, -1.0, 0.0,
        0.0, 0.0, -1.0, 0.3, 0.0, 0.0, 1.0, -7500.0,
    ];
    let cam = extract_smart360_camera(&perspective).expect("extract perspective camera");
    assert!(cam.eye[0].abs() < 1e-5 && cam.eye[1].abs() < 1e-5 && cam.eye[2].abs() < 1e-5);
    assert!((cam.forward[2] - 1.0).abs() < 1e-5);
    assert!((cam.near_z - 0.3).abs() < 1e-4 && (cam.far_z - 7500.0).abs() < 1e-2);

    // Helper: AABB centered at (0, 0, z) with given bounding-sphere radius (cube half-extent = r/sqrt(3)).
    let cube = |z: f32, r: f32| -> [f32; 6] {
        let h = r / 3.0f32.sqrt();
        [-h, -h, z - h, h, h, z + h]
    };

    let mut bounds = Vec::<f32>::new();
    let boxes: [[f32; 6]; 16] = [
        cube(500.0, 0.1),                      // 0: inside primary frustum -> 100% lossless KEEP
        cube(-20.0, 0.25),                     // 1: rear 20m (<40m), r=0.25 (<0.45) -> REJECT size
        cube(-20.0, 0.6),                      // 2: rear 20m (<40m), r=0.60 (>=0.45) -> KEEP
        cube(-90.0, 1.2),                      // 3: rear 90m (40-150m), r=1.2 (<2.0) -> REJECT size
        cube(-90.0, 2.5),                      // 4: rear 90m (40-150m), r=2.5 (>=2.0) -> KEEP
        cube(-250.0, 5.0),                     // 5: rear 250m (150-350m), r=5.0 (<7.5) -> REJECT size
        cube(-250.0, 8.5),                     // 6: rear 250m (150-350m), r=8.5 (>=7.5) -> KEEP
        cube(-500.0, 12.0),                    // 7: rear 500m (>350m), r=12.0 (<20.0) -> REJECT distance
        cube(-500.0, 22.0),                    // 8: rear 500m (>350m), r=22.0 (>=20.0) -> KEEP
        cube(-900.0, 30.0),                    // 9: rear 900m (>750m), r=30.0 (>=900*0.032=28.8) -> KEEP
        cube(-2500.0, 30.0),                   // 10: rear 2500m, r=30.0 (<2500*0.032=80) -> REJECT contribution
        [-8.0, 0.0, -310.0, 8.0, 36.0, -294.0], // 11: tall landmark tower at 302m (h=36>=28, r~19.7) -> KEEP
        [f32::NAN, 0.0, -200.0, 1.0, 1.0, -199.0], // 12: NaN bounds -> safe fallback KEEP
        [10.0, 0.0, -200.0, 5.0, 1.0, -199.0],     // 13: inverted bounds -> safe fallback KEEP
        [0.0, 0.0, -200.0, 0.0, 0.0, -200.0],      // 14: zero-volume bounds -> safe fallback KEEP
        cube(-10.0, 5.0),                      // 15: inactive bit in input -> MUST stay 0
    ];
    for b in boxes {
        bounds.extend_from_slice(&b);
    }

    let input = [0x0000_7FFFu32]; // bits 0..14 active, bit 15 inactive
    let native_visible = [1u32]; // only bit 0 is in native frustum
    let mut combined = [0u32];
    let mut extra = [0u32];
    let mut history = Smart360History::new();
    let stats = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &bounds,
        16,
        &cam,
        None,
        &cfg,
        Some(&mut history),
        1000,
        0x1000,
        &mut combined,
        &mut extra,
    );

    let kept = |idx: u32| (combined[0] & (1u32 << idx)) != 0;
    assert!(kept(0), "primary frustum must remain 100% lossless");
    assert!(!kept(1), "0-40m tiny clutter <0.45m must be culled");
    assert!(kept(2), "0-40m >=0.45m rear object must be kept");
    assert!(!kept(3), "40-150m <2.0m rear object must be culled");
    assert!(kept(4), "40-150m >=2.0m rear object must be kept");
    assert!(!kept(5), "150-350m <7.5m rear object must be culled");
    assert!(kept(6), "150-350m >=7.5m rear object must be kept");
    assert!(!kept(7), ">350m <20.0m object must be culled by distance");
    assert!(kept(8), ">350m >=20.0m skyline object must be kept");
    assert!(kept(9), ">750m large skyline tower must be kept");
    assert!(!kept(10), "very far low-angular tower must be culled by ArchitectureLOD");
    assert!(kept(11), "landmark reflection tower must be kept");
    assert!(kept(12) && kept(13) && kept(14), "invalid bounds must use safe KEEP fallback");
    assert!(!kept(15), "inactive input bit must never be set");

    assert_eq!(stats.total_candidates, 15);
    assert_eq!(stats.visible_candidates, 1);
    assert_eq!(stats.invalid_bounds, 3);
    assert_eq!(stats.rejected_by_size, 3);
    assert_eq!(stats.rejected_by_distance, 1);
    assert_eq!(stats.rejected_by_contribution, 1);

    // Turning off ArchitectureLOD allows candidate 10 through.
    let mut cfg_no_arch_lod = cfg;
    cfg_no_arch_lod.architecture_lod = false;
    evaluate_smart360_candidates(
        &input,
        &native_visible,
        &bounds,
        16,
        &cam,
        None,
        &cfg_no_arch_lod,
        None,
        1016,
        0x1000,
        &mut combined,
        &mut extra,
    );
    assert!((combined[0] & (1u32 << 10)) != 0);
}

#[test]
fn smart360_hysteresis_and_camera_cut() {
    let cfg = Smart360Config::default().sanitized();
    let perspective = [
        1.0f32, 0.0, -1.0, 0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 0.0, -1.0, -1.0, 0.0,
        0.0, 0.0, -1.0, 0.3, 0.0, 0.0, 1.0, -7500.0,
    ];
    let cam = extract_smart360_camera(&perspective).unwrap();
    let cube = |z: f32, r: f32| -> [f32; 6] {
        let h = r / 3.0f32.sqrt();
        [-h, -h, z - h, h, h, z + h]
    };

    let input = [1u32];
    let native_visible = [0u32];
    let mut combined = [0u32];
    let mut extra = [0u32];
    let mut history = Smart360History::new();

    // Frame 1: rear 100m (40-150m tier, minR=2.0m), radius 2.1m -> KEPT.
    let box_keep = cube(-100.0, 2.1);
    let s1 = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &box_keep,
        1,
        &cam,
        None,
        &cfg,
        Some(&mut history),
        1000,
        0x2000,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 1);
    assert_eq!(s1.cache_misses, 1);

    // Frame 2 (+16ms, tiny camera motion): radius 1.85m is below 2.0m but above 2.0 * 0.85 = 1.70m -> KEPT by hysteresis.
    let box_borderline = cube(-100.0, 1.85);
    let mut cam_slight = cam;
    cam_slight.eye[0] = 1.0;
    let s2 = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &box_borderline,
        1,
        &cam_slight,
        None,
        &cfg,
        Some(&mut history),
        1016,
        0x2000,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 1, "hysteresis must prevent borderline flicker");
    assert_eq!(s2.cache_hits, 1);

    // Frame 3 (+32ms, camera teleported 40m > 25m): history must reset immediately -> REJECTED.
    let mut cam_cut = cam;
    cam_cut.eye[0] = 40.0;
    let s3 = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &box_borderline,
        1,
        &cam_cut,
        None,
        &cfg,
        Some(&mut history),
        1032,
        0x2000,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 0, "camera teleport must clear hysteresis immediately");
    assert_eq!(s3.cache_misses, 1);

    // Re-prime kept state, then verify sharp camera turn (>45 deg) also resets history.
    evaluate_smart360_candidates(
        &input,
        &native_visible,
        &box_keep,
        1,
        &cam,
        None,
        &cfg,
        Some(&mut history),
        1048,
        0x2000,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 1);
    let mut cam_turn = cam;
    cam_turn.forward = [1.0, 0.0, 0.0]; // 90 deg turn
    let s4 = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &box_borderline,
        1,
        &cam_turn,
        None,
        &cfg,
        Some(&mut history),
        1064,
        0x2000,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 0, "sharp >45 deg turn must clear hysteresis");
    assert_eq!(s4.cache_misses, 1);
}

#[test]
fn smart360_sun_aware_shadow_casters() {
    let mut cfg = Smart360Config::default().sanitized();
    cfg.preserve_reflections = false;
    cfg.preserve_emissives = false;

    let perspective = [
        1.0f32, 0.0, -1.0, 0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 0.0, -1.0, -1.0, 0.0,
        0.0, 0.0, -1.0, 0.3, 0.0, 0.0, 1.0, -7500.0,
    ];
    let cam = extract_smart360_camera(&perspective).unwrap();

    // Low sunset sun (8 deg) behind camera casting shadows forward (+Z).
    let el_low = 8.0f32.to_radians();
    let sunset = Smart360Sun {
        ray: [0.0, -el_low.sin(), el_low.cos()],
        elevation_deg: 8.0,
    };
    // High noon sun (70 deg) shining steeply downward.
    let el_high = 70.0f32.to_radians();
    let noon = Smart360Sun {
        ray: [0.0, -el_high.sin(), el_high.cos()],
        elevation_deg: 70.0,
    };
    // Opposite sun (behind frustum shining toward -Z, away from camera).
    let away = Smart360Sun {
        ray: [0.0, -el_low.sin(), -el_low.cos()],
        elevation_deg: 8.0,
    };
    // Night / below horizon (ray.y >= 0).
    let night = Smart360Sun {
        ray: [0.0, 0.2, 0.98],
        elevation_deg: -11.5,
    };

    // Tall narrow skyscraper behind camera at z=-450m: width=10m, height=90m -> r~45.5m?
    // Keep radius smaller than 400-750m tier (15m) so ONLY sun-aware shadow logic can rescue it:
    // min=[-4, 0, -454], max=[4, 24, -446] => ex=4, ey=12, ez=4 => r=13.26m (<15m), height=24m.
    let tower_sun = [-4.0f32, 0.0, -454.0, 4.0, 24.0, -446.0];
    // Tiny debris on sun side at z=-300m: r~0.4m -> must NOT be kept even with low sun.
    let debris_sun = [-0.25f32, 0.0, -300.25, 0.25, 0.5, -299.75];

    let mut bounds = Vec::new();
    bounds.extend_from_slice(&tower_sun);
    bounds.extend_from_slice(&debris_sun);
    let input = [0b11u32];
    let native_visible = [0u32];
    let mut combined = [0u32];
    let mut extra = [0u32];

    let st_sunset = evaluate_smart360_candidates(
        &input,
        &native_visible,
        &bounds,
        2,
        &cam,
        Some(sunset),
        &cfg,
        None,
        1000,
        1,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 0b01, "low-sun rear tower must be kept while tiny debris is culled");
    assert_eq!(st_sunset.shadow_casters, 1);

    // Same tower with shadow cast AWAY from camera -> must be rejected.
    evaluate_smart360_candidates(
        &input,
        &native_visible,
        &bounds,
        2,
        &cam,
        Some(away),
        &cfg,
        None,
        1016,
        1,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 0, "tower casting shadow away from frustum must not be rescued");

    // Same tower at high noon (70 deg): shadow length is ~24/sin(70) = 25m -> cannot reach 450m!
    evaluate_smart360_candidates(
        &input,
        &native_visible,
        &bounds,
        2,
        &cam,
        Some(noon),
        &cfg,
        None,
        1032,
        1,
        &mut combined,
        &mut extra,
    );
    assert_eq!(combined[0], 0, "high-noon short shadow at 450m should not falsely rescue");

    // Night sun must never trigger shadow caster rescue.
    assert!(!is_sun_shadow_caster(
        0.0,
        24.0,
        [0.0, 12.0, -450.0],
        13.26,
        446.0,
        &cam,
        &night,
        &cfg,
        1.0
    ));

    // Lock-free sun_bridge atomic mirror round-trip.
    reset_sun_observation();
    assert!(current_sun_pose().is_none());
    let test_pose = SunPose {
        ray: sunset.ray,
        elevation: 8.0,
        rotation: 180.0,
    };
    set_sun_pose_for_test(Some(test_pose));
    let got = current_sun_pose().expect("published sun pose");
    assert!((got.elevation - 8.0).abs() < 1e-4);
    assert!((got.ray[2] - sunset.ray[2]).abs() < 1e-5);
    reset_sun_observation();
    assert!(current_sun_pose().is_none());
}

#[test]
fn smart360_emissive_lod_f6_cycle_and_d331_zfill() {
    // V57 F6 cycle: 0 <-> 4 when Smart360Enabled=1, else 0 <-> 3 (mode 3 manual via INI).
    assert_eq!(next_f6_visibility_mode(0, true), 4);
    assert_eq!(next_f6_visibility_mode(4, true), 0);
    assert_eq!(next_f6_visibility_mode(3, true), 4);
    assert_eq!(next_f6_visibility_mode(0, false), 3);
    assert_eq!(next_f6_visibility_mode(3, false), 0);
    assert_eq!(next_f6_visibility_mode(4, false), 0);

    // V57 fix: world-space baked facade chunks have Identity world matrix -> world_pos_if_placed returns None
    // so they are NEVER falsely treated as located at map origin (0,0,0) and culled in front of the camera!
    let id = matrix::identity();
    assert_eq!(world_pos_if_placed(&id.m), None);
    let mut placed = matrix::identity();
    placed.m[3][0] = 120.0;
    placed.m[3][1] = 15.0;
    placed.m[3][2] = -300.0;
    assert_eq!(world_pos_if_placed(&placed.m), Some([120.0, 15.0, -300.0]));
    let mut bad = matrix::identity();
    bad.m[3][0] = f32::NAN;
    assert_eq!(world_pos_if_placed(&bad.m), None);

    // Behind-camera emissive LOD for placed facade glow.
    let cfg = Smart360Config::default().sanitized();
    let eye = [0.0f32, 10.0, 0.0];
    let fwd = [0.0f32, 0.0, 1.0];
    assert!(!should_cull_rear_emissive([0.0, 10.0, 400.0], eye, fwd, true, &cfg));
    assert!(!should_cull_rear_emissive([300.0, 10.0, 0.0], eye, fwd, true, &cfg));
    assert!(!should_cull_rear_emissive([0.0, 10.0, -30.0], eye, fwd, true, &cfg));
    assert!(!should_cull_rear_emissive([0.0, 10.0, -170.0], eye, fwd, true, &cfg));
    assert!(should_cull_rear_emissive([0.0, 10.0, -350.0], eye, fwd, true, &cfg));

    let mut cfg_no_elod = cfg;
    cfg_no_elod.emissive_lod = false;
    assert!(!should_cull_rear_emissive([0.0, 10.0, -350.0], eye, fwd, true, &cfg_no_elod));

    let mut cfg_no_em = cfg;
    cfg_no_em.preserve_emissives = false;
    assert!(should_cull_rear_emissive([0.0, 10.0, -80.0], eye, fwd, true, &cfg_no_em));
    assert!(!should_cull_rear_emissive([0.0, 10.0, -25.0], eye, fwd, true, &cfg_no_em));

    // V57 offscreen zfill WVP test.
    let view = matrix::look_at_lh([0.0, 10.0, 0.0], [0.0, 10.0, 100.0], [0.0, 1.0, 0.0]);
    let proj = matrix::perspective_fov_lh(0.9, 16.0 / 9.0, 0.3, 5000.0);
    let main_vp = matrix::mul(&view, &proj);
    // World-space baked geometry (World = I => WVP == VP) must NEVER be skipped.
    assert!(!is_zfill_wvp_offscreen(&main_vp.m, &main_vp.m));
    // Object in front of camera at z=+50m -> on-screen, must NOT be skipped.
    let mut front_w = matrix::identity();
    front_w.m[3] = [0.0, 10.0, 50.0, 1.0];
    let front_wvp = matrix::mul(&front_w, &main_vp);
    assert!(!is_zfill_wvp_offscreen(&front_wvp.m, &main_vp.m));
    // Object just behind camera (z=-20m) stays inside conservative 35m safety margin.
    let mut near_rear_w = matrix::identity();
    near_rear_w.m[3] = [0.0, 10.0, -20.0, 1.0];
    let near_rear_wvp = matrix::mul(&near_rear_w, &main_vp);
    assert!(!is_zfill_wvp_offscreen(&near_rear_wvp.m, &main_vp.m));
    // Object deep behind camera (z=-120m) -> safely skipped!
    let mut rear_w = matrix::identity();
    rear_w.m[3] = [0.0, 10.0, -120.0, 1.0];
    let rear_wvp = matrix::mul(&rear_w, &main_vp);
    assert!(is_zfill_wvp_offscreen(&rear_wvp.m, &main_vp.m));
    // Object far offscreen to the right (x=+400m, z=+50m) -> safely skipped!
    let mut side_w = matrix::identity();
    side_w.m[3] = [400.0, 10.0, 50.0, 1.0];
    let side_wvp = matrix::mul(&side_w, &main_vp);
    assert!(is_zfill_wvp_offscreen(&side_wvp.m, &main_vp.m));

    // V57 rear particle culling test.
    assert!(!should_cull_rear_particle([0.0, 10.0, 80.0], eye, fwd, &cfg));
    assert!(!should_cull_rear_particle([60.0, 10.0, 0.0], eye, fwd, &cfg));
    assert!(!should_cull_rear_particle([0.0, 10.0, -20.0], eye, fwd, &cfg));
    assert!(should_cull_rear_particle([0.0, 10.0, -60.0], eye, fwd, &cfg));
    let mut cfg_no_part = cfg;
    cfg_no_part.cull_rear_particles = false;
    assert!(!should_cull_rear_particle([0.0, 10.0, -60.0], eye, fwd, &cfg_no_part));

    // D331 zfill shader pair recognition (zfill_fp.cg / zfill_vp.cg).
    assert!(is_d331_zfill_pair(0xC3F6_3CFF_91FC_FBAF, 0x7CB9_05B2_EEEF_8C88));
    assert!(!is_d331_zfill_pair(0xEF27_8C5B_532B_80E4, 0x8B5F_0F54_DF02_2C14));
    assert!(!is_captured_zfill_pair_ex(0xC3F6_3CFF_91FC_FBAF, 0x7CB9_05B2_EEEF_8C88, false));
    assert!(is_captured_zfill_pair_ex(0xC3F6_3CFF_91FC_FBAF, 0x7CB9_05B2_EEEF_8C88, true));
    assert!(is_captured_zfill_pair_ex(0xEF27_8C5B_532B_80E4, 0x8B5F_0F54_DF02_2C14, false));
    assert!(is_captured_zfill_pair_ex(0xEF27_8C5B_532B_80E4, 0x8B5F_0F54_DF02_2C14, true));
}

#[test]
fn remix_plus_v2_api_1_0_0_abi_and_identity() {
    assert_eq!(REMIXAPI_VERSION_1_0_0, 1u64 << 48);
    assert_eq!(REMIXAPI_VERSION_LEGACY_0_1000_0, 1000u64 << 16);
    assert_eq!(
        std::mem::size_of::<RemixApiInterface>(),
        41 * std::mem::size_of::<usize>()
    );
    assert_eq!(
        std::mem::offset_of!(RemixApiInterface, set_config_variable),
        12 * std::mem::size_of::<usize>()
    );
    assert!(std::mem::size_of::<RemixApiCameraInfoFrameEventsEXT>() >= 20);
    assert!(std::mem::size_of::<RemixApiRetainedInstanceUpdate>() >= 64);
    assert!(std::mem::size_of::<RemixApiMemoryPressureInfo>() >= 40);
    assert_eq!(REMIX_BRIDGE_V2_0_0_SHA256.len(), 64);
    assert_eq!(REMIX_BRIDGE_V1_SHA256.len(), 64);
    assert_ne!(REMIX_BRIDGE_V2_0_0_SHA256, REMIX_BRIDGE_V1_SHA256);
    assert_eq!(REMIX_BRIDGE_V2_0_0_SIZE, 1_013_248);
}

#[test]
fn remix_plus_v2_vertex_range_policy_and_sanitization() {
    use prototype_rtx::ffi::d3d9::{
        D3DDECLMETHOD_DEFAULT, D3DDECLTYPE_FLOAT2, D3DDECLTYPE_FLOAT3, D3DDECLTYPE_UBYTE4N,
        D3DDECLUSAGE_NORMAL, D3DDECL_END, D3DVERTEXELEMENT9,
    };

    // Exact Remix Plus v2 decl-type byte size table & checked usages.
    assert_eq!(decl_type_byte_size(0), Some(4));
    assert_eq!(decl_type_byte_size(3), Some(16));
    assert_eq!(decl_type_byte_size(8), Some(4));
    assert_eq!(decl_type_byte_size(16), Some(8));
    assert_eq!(decl_type_byte_size(17), None);

    assert!(is_checked_rtx_usage(D3DDECLUSAGE_POSITION, 0, 0));
    assert!(!is_checked_rtx_usage(D3DDECLUSAGE_POSITION, 1, 0));
    assert!(is_checked_rtx_usage(D3DDECLUSAGE_COLOR, 0, 0));
    assert!(is_checked_rtx_usage(D3DDECLUSAGE_TEXCOORD, 0, 0));
    assert!(!is_checked_rtx_usage(D3DDECLUSAGE_TEXCOORD, 1, 0));
    assert!(is_checked_rtx_usage(D3DDECLUSAGE_TEXCOORD, 1, 1));
    assert!(!is_checked_rtx_usage(6, 0, 0)); // TANGENT skipped
    assert!(!is_checked_rtx_usage(7, 0, 0)); // BINORMAL skipped

    assert_eq!(primitive_index_count(D3DPT_TRIANGLELIST, 10), Some(30));
    assert_eq!(primitive_index_count(D3DPT_TRIANGLESTRIP, 10), Some(12));
    assert_eq!(primitive_index_count(D3DPT_TRIANGLEFAN, 10), Some(12));

    // Prototype multi-stream building/road declaration (ps=5AA647C36853F701 / vs=0A908EEDF105F1D6):
    // stream 0: POS(0,16), NORM(16,16), TC7(32,16) [stride=48]
    // stream 1: COLOR0(0,4), TEXCOORD0(4,8) [stride=12]
    let raw = [
        D3DVERTEXELEMENT9 { stream: 0, offset: 0, type_: D3DDECLTYPE_FLOAT4, method: D3DDECLMETHOD_DEFAULT, usage: D3DDECLUSAGE_POSITION, usage_index: 0 },
        D3DVERTEXELEMENT9 { stream: 0, offset: 16, type_: D3DDECLTYPE_FLOAT4, method: D3DDECLMETHOD_DEFAULT, usage: D3DDECLUSAGE_NORMAL, usage_index: 0 },
        D3DVERTEXELEMENT9 { stream: 0, offset: 32, type_: D3DDECLTYPE_FLOAT4, method: D3DDECLMETHOD_DEFAULT, usage: D3DDECLUSAGE_TEXCOORD, usage_index: 7 },
        D3DVERTEXELEMENT9 { stream: 1, offset: 0, type_: D3DDECLTYPE_UBYTE4N, method: D3DDECLMETHOD_DEFAULT, usage: D3DDECLUSAGE_COLOR, usage_index: 0 },
        D3DVERTEXELEMENT9 { stream: 1, offset: 4, type_: D3DDECLTYPE_FLOAT2, method: D3DDECLMETHOD_DEFAULT, usage: D3DDECLUSAGE_TEXCOORD, usage_index: 0 },
        D3DDECL_END,
    ];
    let elems = extract_decl_elements(&raw);
    assert_eq!(active_checked_stream_mask(&elems, 0), 0b11);
    let stripped = strip_color0_from_declaration(&raw).expect("COLOR0 must be stripped");
    assert_eq!(stripped.len(), raw.len() - 1);
    assert!(!stripped.iter().any(|e| e.usage == D3DDECLUSAGE_COLOR));

    // Exact last-vertex boundary check: Remix Plus v2 uses `(n-1)*stride + offset + elemSize <= vbSize`.
    // For 10 vertices, stream 0 (stride 48, last checked elem NORM ends at offset 32):
    // required = 9*48 + 32 = 464 (passes even if vbSize < 480!).
    let mut streams = [BoundStreamInfo::default(); 16];
    streams[0] = BoundStreamInfo { bound: true, vb_size: 464, offset: 0, stride: 48 };
    streams[1] = BoundStreamInfo { bound: true, vb_size: 120, offset: 0, stride: 12 };
    assert_eq!(
        check_remix_v2_vertex_range(&elems, 0, &streams, 0, 10),
        VertexRangeCheck::Pass
    );
    // 1 byte shorter on stream 0 fails on stream 0.
    streams[0].vb_size = 463;
    assert_eq!(
        check_remix_v2_vertex_range(&elems, 0, &streams, 0, 10),
        VertexRangeCheck::Fail {
            failing_streams_mask: 0b01,
            color0_only: false,
            secondary_only: false,
            negative_first: false,
            first_failing_stream: 0,
        }
    );

    // Secondary stream 1 short by 1 vertex (exact Remix Plus v2 `bad-values` case).
    streams[0].vb_size = 480;
    streams[1].vb_size = 108; // 9 vertices * 12 bytes
    assert_eq!(
        check_remix_v2_vertex_range(&elems, 0, &streams, 0, 10),
        VertexRangeCheck::Fail {
            failing_streams_mask: 0b10,
            color0_only: false,
            secondary_only: true,
            negative_first: false,
            first_failing_stream: 1,
        }
    );
    assert_eq!(
        required_stream_bytes_for_range(&elems, 0, 1, streams[1], 0, 10, false),
        Some(128) // 9*12 + 12 = 120, aligned up to 16 -> 128
    );

    // COLOR0-only failure on dedicated stream 2.
    let color_only_elems = vec![
        CheckedDeclElement { stream: 0, offset: 0, elem_size: 12, usage: D3DDECLUSAGE_POSITION, usage_index: 0 },
        CheckedDeclElement { stream: 2, offset: 0, elem_size: 4, usage: D3DDECLUSAGE_COLOR, usage_index: 0 },
    ];
    let mut s_col = [BoundStreamInfo::default(); 16];
    s_col[0] = BoundStreamInfo { bound: true, vb_size: 120, offset: 0, stride: 12 };
    s_col[2] = BoundStreamInfo { bound: true, vb_size: 16, offset: 0, stride: 4 };
    assert_eq!(
        check_remix_v2_vertex_range(&color_only_elems, 0, &s_col, 0, 10),
        VertexRangeCheck::Fail {
            failing_streams_mask: 0b100,
            color0_only: true,
            secondary_only: true,
            negative_first: false,
            first_failing_stream: 2,
        }
    );
    assert_eq!(max_valid_vertex_index(&color_only_elems, 0, &s_col, false), Some(3));
    assert_eq!(max_valid_vertex_index(&color_only_elems, 0, &s_col, true), Some(9));

    // Negative first vertex (BaseVertexIndex + minIndex < 0).
    let mut s_ok = [BoundStreamInfo::default(); 16];
    s_ok[0] = BoundStreamInfo { bound: true, vb_size: 320, offset: 0, stride: 32 };
    assert!(matches!(
        check_remix_v2_vertex_range(&color_only_elems[..1], 0, &s_ok, -2, 5),
        VertexRangeCheck::Fail { negative_first: true, .. }
    ));

    // Index scanning & triangle sanitization (TRIANGLELIST + TRIANGLESTRIP + TRIANGLEFAN + 32-bit).
    let list_u16 = [0u16, 1, 2, 2, 3, 999, 1, 2, 3];
    assert_eq!(scan_indices_u16(&list_u16), Some((0, 999)));
    let san_list = sanitize_indices_u16(D3DPT_TRIANGLELIST, &list_u16, 0, 3).unwrap();
    assert_eq!(san_list.prim_type, D3DPT_TRIANGLELIST);
    assert_eq!(san_list.prim_count, 2);
    assert_eq!(san_list.dropped_triangles, 1);
    assert_eq!(san_list.indices, vec![0, 1, 2, 1, 2, 3]);
    assert_eq!((san_list.min_index, san_list.max_index), (0, 3));

    // Strip with 0xFFFF sentinel & winding flip preservation.
    let strip_u16 = [0u16, 1, 2, 3, 0xFFFF, 4, 5, 6];
    let san_strip = sanitize_indices_u16(D3DPT_TRIANGLESTRIP, &strip_u16, 0, 6).unwrap();
    assert_eq!(san_strip.prim_type, D3DPT_TRIANGLELIST);
    assert_eq!(san_strip.prim_count, 3);
    assert_eq!(san_strip.indices, vec![0, 1, 2, 1, 3, 2, 4, 6, 5]);

    // Fan + 32-bit indices + non-indexed clamp.
    let fan_u32 = [0u32, 1, 2, 5000, 3];
    assert_eq!(scan_indices_u32(&fan_u32), Some((0, 5000)));
    let san_fan = sanitize_indices_u32(D3DPT_TRIANGLEFAN, &fan_u32, 0, 10).unwrap();
    assert_eq!(san_fan.prim_count, 1);
    assert_eq!(san_fan.indices, vec![0, 1, 2]);
    assert_eq!(max_valid_non_indexed_primitives(D3DPT_TRIANGLELIST, 0, 10, 8), 3);
    assert_eq!(max_valid_non_indexed_primitives(D3DPT_TRIANGLESTRIP, 2, 10, 6), 3);

    // Safe V57.1 Smart360 default: zero on-screen small zfill skipping by default.
    assert_eq!(Smart360Config::default().depth_min_primitives, 0);
    let _ = D3DDECLTYPE_FLOAT3;
}

#[test]
fn v58_remix_api_abi_and_ini_parsing() {
    // Verified i686 Remix Plus v2.0.0 ABI struct sizes & offsets.
    #[cfg(target_pointer_width = "32")]
    {
        assert_eq!(std::mem::size_of::<RemixApiInitializeLibraryInfo>(), 16);
        assert_eq!(std::mem::size_of::<RemixApiInterface>(), 164);
        assert_eq!(std::mem::size_of::<RemixApiLightInfo>(), 40);
        assert_eq!(std::mem::size_of::<RemixApiLightInfoSphereEXT>(), 56);
        assert_eq!(std::mem::size_of::<RemixApiLightInfoDistantEXT>(), 28);
        assert_eq!(std::mem::size_of::<RemixApiColorGradeEXT>(), 76);
        assert_eq!(std::mem::size_of::<RemixApiCameraInfo>(), 140);
        assert_eq!(std::mem::size_of::<RemixApiCameraInfoParameterizedEXT>(), 72);
        assert_eq!(std::mem::size_of::<RemixApiCameraInfoFrameEventsEXT>(), 24);
    }

    let neutral = RemixApiColorGradeEXT::neutral();
    assert_eq!(neutral.s_type, REMIXAPI_STRUCT_TYPE_COLOR_GRADE_EXT);
    assert_eq!(neutral.version, REMIXAPI_COLOR_GRADE_VERSION);
    assert_eq!(neutral.balance, [1.0, 1.0, 1.0]);
    assert_eq!(neutral.saturation, 1.0);
    assert_eq!(neutral.contrast, 1.0);

    // Known 32-bit VerifiedV2 bridge must report update_light_definition_real=false even if slot 34 is non-null.
    let mut fake_api = RemixApiInterface::default();
    unsafe extern "system" fn dummy_update(
        _: prototype_rtx::ffi::remix_api::RemixApiLightHandle,
        _: *const RemixApiLightInfo,
    ) -> i32 {
        0
    }
    unsafe extern "system" fn dummy_cfg(_: *const std::ffi::c_char, _: *const std::ffi::c_char) -> i32 {
        0
    }
    fake_api.set_config_variable = Some(dummy_cfg);
    fake_api.update_light_definition = Some(dummy_update);
    let caps_v2 = RemixApiCapabilities::from_probed(
        &fake_api,
        &RemixApiExtensions::default(),
        RemixBridgeIdentity::VerifiedV2,
        REMIXAPI_VERSION_1_0_0,
    );
    assert!(caps_v2.connected);
    assert!(!caps_v2.update_light_definition_real);
    assert!(!caps_v2.setup_camera);
    assert!(!caps_v2.retained);
    assert!(!caps_v2.host_settings);
    assert!(!caps_v2.mem_pressure);

    // `[RemixApi]` INI parser + clamping/sanitization tests.
    let ini = r#"
[Sun]
Enabled=1

[RemixApi]
; comment line
ApiCameraEnabled=0
ApiCameraCutEnabled=true
ApiLightsEnabled=1
ApiAtmosphereEnabled=false
ApiWaterEnabled=0
ApiStaticWorldEnabled=0
ApiCameraCutTeleportMeters=42.5
ApiCameraCutAngleDegrees=85.0
ApiLightsMaxCount=9999
ApiLightsRadius=180.0
ApiRearLightsRadius=90.0
ApiPointLightIntensityScale=1.75
ApiSpotLightIntensityScale=2.25
ApiLightsMinRadius=0.0001
ApiLightsSuppressNativePointPass=0
ApiLightsSplitVehicleHeadlights=1
ApiLightsVehicleHeadlightHalfSpacing=0.85
ApiPointLightColorScale=1.1, 0.95, 0.80
ApiSpotLightColorScale=0.9 1.0 1.2
ApiAtmosphereDirtyEpsilon=NaN
ApiAtmosphereGradeStrength=9.0
"#;
    let parsed = parse_remix_api_ini(ini);
    assert!(!parsed.api_camera_enabled);
    assert!(parsed.api_camera_cut_enabled);
    assert!(parsed.api_lights_enabled);
    assert!(!parsed.api_atmosphere_enabled);
    assert!(!parsed.api_water_enabled);
    assert!(!parsed.api_static_world_enabled);
    assert!((parsed.camera_cut_teleport_meters - 42.5).abs() < 1e-4);
    assert!((parsed.camera_cut_angle_degrees - 85.0).abs() < 1e-4);
    assert_eq!(parsed.lights_max_count, 512); // clamped from 9999
    assert!((parsed.lights_radius - 180.0).abs() < 1e-4);
    assert!((parsed.rear_lights_radius - 90.0).abs() < 1e-4);
    assert!((parsed.point_light_intensity_scale - 1.75).abs() < 1e-4);
    assert!((parsed.spot_light_intensity_scale - 2.25).abs() < 1e-4);
    assert!((parsed.lights_min_radius - 0.01).abs() < 1e-5); // clamped floor
    assert!(!parsed.lights_suppress_native_point_pass);
    assert!(parsed.lights_split_vehicle_headlights);
    assert!((parsed.lights_vehicle_headlight_half_spacing - 0.85).abs() < 1e-4);
    assert!((parsed.point_light_color_scale[0] - 1.1).abs() < 1e-4);
    assert!((parsed.point_light_color_scale[2] - 0.8).abs() < 1e-4);
    assert!((parsed.spot_light_color_scale[2] - 1.2).abs() < 1e-4);
    assert!((parsed.atmosphere_dirty_epsilon - 0.01).abs() < 1e-5); // NaN fallback
    assert!((parsed.atmosphere_grade_strength - 1.0).abs() < 1e-5); // clamped ceiling
}

#[test]
fn v58_camera_cut_detector_rules() {
    let cfg = RemixApiConfig::default();
    let mut det = CameraCutDetector::new();

    // First world frame establishes baseline (no cut).
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [0.0, 2.0, 0.0],
                forward: [0.0, 0.0, 1.0],
                fov_y_deg: 60.0,
            },
            &cfg
        ),
        None
    );

    // Fast sprint/glide/wall-run (2.5m/frame, 10 deg smooth turn, tiny FOV sway) -> ZERO false positives!
    for i in 1..=30 {
        let angle = (i as f32 * 8.0).to_radians();
        let res = det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [0.0, 2.0, i as f32 * 2.5],
                forward: [angle.sin(), 0.0, angle.cos()],
                fov_y_deg: 60.0 + (i as f32 * 0.1),
            },
            &cfg,
        );
        assert_eq!(res, None, "Normal movement frame {i} must not trigger camera cut");
    }

    // Teleport > 25m -> Teleport cut!
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [100.0, 10.0, 200.0],
                forward: [0.0, 0.0, 1.0],
                fov_y_deg: 63.0,
            },
            &cfg
        ),
        Some(CameraCutReason::Teleport)
    );

    // Sharp 180-degree camera cut -> RotationFlip!
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [100.5, 10.0, 200.0],
                forward: [0.0, 0.0, -1.0],
                fov_y_deg: 63.0,
            },
            &cfg
        ),
        Some(CameraCutReason::RotationFlip)
    );

    // Sudden FOV jump > 12 deg (cutscene/scope switch) -> FovJump!
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [100.5, 10.0, 200.0],
                forward: [0.0, 0.0, -1.0],
                fov_y_deg: 35.0,
            },
            &cfg
        ),
        Some(CameraCutReason::FovJump)
    );

    // Menu/pause idle (3+ frames world=0) then resume -> MenuResume!
    for _ in 0..4 {
        assert_eq!(
            det.evaluate(
                &CameraCutSample {
                    in_world: false,
                    eye: [0.0; 3],
                    forward: [0.0, 0.0, 1.0],
                    fov_y_deg: 60.0,
                },
                &cfg
            ),
            None
        );
    }
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [100.5, 10.0, 200.0],
                forward: [0.0, 0.0, -1.0],
                fov_y_deg: 35.0,
            },
            &cfg
        ),
        Some(CameraCutReason::MenuResume)
    );

    // NaN/Inf frame rejected gracefully without corrupting state.
    assert_eq!(
        det.evaluate(
            &CameraCutSample {
                in_world: true,
                eye: [f32::NAN, 0.0, 0.0],
                forward: [0.0, 0.0, 1.0],
                fov_y_deg: 60.0,
            },
            &cfg
        ),
        None
    );
}

#[test]
fn v58_atmosphere_dirty_check_and_numos_protection() {
    let cfg = RemixApiConfig::default();
    let mut policy = AtmosphereSyncPolicy::new();

    let day_original = AtmosphereSample {
        in_world: true,
        sky_mode: 0,
        fog_enabled: true,
        fog_color_rgb: [0.65, 0.72, 0.80],
        fog_start: 40.0,
        fog_end: 400.0,
        fog_density: 0.0,
        sun_valid: true,
        sun_elevation_deg: 35.0,
        sun_radiance_rgb: [2.2, 1.9, 1.6],
    };

    // First frame emits fog transmittance, color grade, and game values.
    let first = policy.compute_diff(&day_original, &cfg);
    assert!(first.volumetric_transmittance.is_some());
    assert!(first.color_grade.is_some());
    assert_eq!(first.game_values.len(), 3);

    // Identical or sub-epsilon frame emits ZERO IPC updates!
    let mut tiny_jitter = day_original;
    tiny_jitter.fog_color_rgb[0] += 0.001;
    tiny_jitter.sun_elevation_deg += 0.05;
    let steady = policy.compute_diff(&tiny_jitter, &cfg);
    assert!(steady.is_empty(), "Sub-epsilon jitter must produce zero IPC: {steady:?}");

    // Real dusk shift triggers updates only for changed channels.
    let mut dusk = day_original;
    dusk.fog_color_rgb = [0.85, 0.55, 0.35];
    dusk.sun_elevation_deg = 8.0;
    dusk.sun_radiance_rgb = [2.6, 1.4, 0.7];
    let dusk_diff = policy.compute_diff(&dusk, &cfg);
    assert!(dusk_diff.volumetric_transmittance.is_some());
    assert!(dusk_diff.color_grade.is_some());
    assert!(dusk_diff.game_values.iter().any(|(k, _)| *k == "__proto.sun_elevation"));
    assert!(!dusk_diff.game_values.iter().any(|(k, _)| *k == "__proto.in_world"));

    // When NUMOS is active (sky_mode > 0), volumetric fog config is NEVER touched!
    let mut numos_policy = AtmosphereSyncPolicy::new();
    let mut numos_sample = day_original;
    numos_sample.sky_mode = 2;
    let numos_diff = numos_policy.compute_diff(&numos_sample, &cfg);
    assert!(numos_diff.volumetric_transmittance.is_none());

    // Disabling atmosphere yields a single neutral reset grade, then None.
    assert!(policy.build_neutral_reset().is_some());
    assert!(policy.build_neutral_reset().is_none());
}

#[test]
fn v58_engine_lights_conversion_budgeting_and_handle_cache() {
    let mut cfg = RemixApiConfig::default();
    cfg.lights_max_count = 4;
    cfg.lights_radius = 100.0;
    cfg.rear_lights_radius = 50.0;
    cfg.lights_split_vehicle_headlights = true;
    cfg.lights_vehicle_headlight_half_spacing = 0.75;

    let cam_eye = [0.0, 2.0, 0.0];
    let cam_fwd = [0.0, 0.0, 1.0];

    let mk_point = |id: u64, pos: [f32; 3], intensity: f32, range: f32| RawEngineLight {
        source_id: id,
        name_hash: id as u32,
        light_type: EngineLightType::Point,
        position: pos,
        direction: [0.0, -1.0, 0.0],
        right: [1.0, 0.0, 0.0],
        color_rgb: [1.0, 0.85, 0.6],
        intensity,
        diffuse_mult: 1.0,
        atten_type: 1,
        range_start: 0.0,
        range_end: range,
        inner_cone_full_rad: 0.0,
        outer_cone_delta_rad: 0.0,
        softness: 0.0,
        is_dynamic: false,
    };

    let vehicle_headlight = RawEngineLight {
        source_id: 100,
        name_hash: 100,
        light_type: EngineLightType::Spot,
        position: [0.0, 1.0, 12.0],
        direction: [0.0, -0.05, 1.0],
        right: [1.0, 0.0, 0.0],
        color_rgb: [1.0, 0.98, 0.9],
        intensity: 2.5,
        diffuse_mult: 1.0,
        atten_type: 1,
        range_start: 0.0,
        range_end: 30.0,
        inner_cone_full_rad: 0.6, // half_inner = 0.3 rad (~17.2 deg)
        outer_cone_delta_rad: 0.2, // half_outer = 0.5 rad (~28.6 deg)
        softness: 0.4,
        is_dynamic: true,
    };

    // Vertical downward streetlight spot must NOT split as vehicle headlight.
    let vertical_spot = RawEngineLight {
        source_id: 200,
        name_hash: 200,
        light_type: EngineLightType::Spot,
        position: [4.0, 8.0, 15.0],
        direction: [0.0, -1.0, 0.0],
        right: [1.0, 0.0, 0.0],
        color_rgb: [1.0, 0.8, 0.5],
        intensity: 1.8,
        diffuse_mult: 1.0,
        atten_type: 1,
        range_start: 0.0,
        range_end: 20.0,
        inner_cone_full_rad: 0.8,
        outer_cone_delta_rad: 0.2,
        softness: 0.3,
        is_dynamic: false,
    };
    assert!(is_splittable_vehicle_beam(&vehicle_headlight, &[0.0, -0.05, 1.0], Some([1.0, 0.0, 0.0]), 30.0).is_some());
    assert!(is_splittable_vehicle_beam(&vertical_spot, &[0.0, -1.0, 0.0], Some([1.0, 0.0, 0.0]), 20.0).is_none());

    let raw = vec![
        // NaN light -> rejected
        mk_point(1, [f32::NAN, 2.0, 5.0], 2.0, 15.0),
        // Inf intensity -> rejected
        mk_point(2, [0.0, 2.0, 5.0], f32::INFINITY, 15.0),
        // Negative/zero range -> rejected
        mk_point(3, [0.0, 2.0, 5.0], 2.0, 0.0),
        // Far rear light (>50m + bonus) -> distance rejected
        mk_point(4, [0.0, 2.0, -90.0], 2.0, 10.0),
        // Close bright rear 360° light (behind camera at -12m) -> MUST be kept!
        mk_point(5, [0.0, 2.0, -12.0], 3.0, 20.0),
        // Dim far front light (at +80m) -> lower priority than close lights, evicted by budget=4
        mk_point(6, [0.0, 2.0, 80.0], 0.3, 8.0),
        // Paired vehicle headlight (splits into 2 spots at x = -0.75 and x = +0.75)
        vehicle_headlight,
        // Vertical streetlamp spot
        vertical_spot,
    ];

    let res = convert_and_budget_lights(&raw, &cam_eye, &cam_fwd, true, true, &cfg);
    assert_eq!(res.rejected_invalid, 3);
    assert_eq!(res.rejected_distance, 1);
    assert_eq!(res.split_pairs, 1);
    assert_eq!(res.lights.len(), 4);
    assert_eq!(res.rear_kept, 1);
    assert_eq!(res.point_count, 1);
    assert_eq!(res.spot_count, 3);
    // Verify split headlight positions & exact cone half-angle (~28.65 deg)
    let split_xs: Vec<f32> = res
        .lights
        .iter()
        .filter(|l| l.is_spot && (l.position[2] - 12.0).abs() < 0.01)
        .map(|l| l.position[0])
        .collect();
    assert_eq!(split_xs.len(), 2);
    assert!((split_xs[0] + split_xs[1]).abs() < 1e-4);
    assert!((split_xs[0].abs() - 0.75).abs() < 1e-4);
    let head = res
        .lights
        .iter()
        .find(|l| l.is_spot && (l.position[2] - 12.0).abs() < 0.01)
        .unwrap();
    assert!((head.cone_angle_deg - 0.5f32.to_degrees()).abs() < 0.2);

    // Handle cache lifecycle test: create -> reuse (0 creates) -> move (recreate with bumped hash!) -> expire -> clear.
    let mut cache: LightHandleCache<u32> = LightHandleCache::new(1);
    let mut next_h = 10u32;
    let mut created_hashes = Vec::<u64>::new();
    let mut destroyed_handles = Vec::<u32>::new();
    let mut drawn_handles = Vec::<u32>::new();

    // Frame 1: create all 4 lights
    let s1 = cache.sync(
        &res.lights,
        |h, _| {
            created_hashes.push(h);
            let out = next_h;
            next_h += 1;
            Some(out)
        },
        |old| destroyed_handles.push(old),
        |dh| {
            drawn_handles.push(dh);
            true
        },
    );
    assert_eq!(s1.created, 4);
    assert_eq!(s1.cache_hits, 0);
    assert_eq!(s1.destroyed, 0);
    assert_eq!(s1.active_drawn, 4);

    // Frame 2: identical lights -> 100% cache hits, ZERO creates/destroys!
    let s2 = cache.sync(
        &res.lights,
        |h, _| {
            created_hashes.push(h);
            let out = next_h;
            next_h += 1;
            Some(out)
        },
        |old| destroyed_handles.push(old),
        |dh| {
            drawn_handles.push(dh);
            true
        },
    );
    assert_eq!(s2.created, 0);
    assert_eq!(s2.destroyed, 0);
    assert_eq!(s2.cache_hits, 4);
    assert_eq!(s2.active_drawn, 4);

    // Frame 3: move light[0] by 1.5m -> destroys old handle AND creates new handle with DIFFERENT hash!
    let moved_id = res.lights[0].stable_id;
    let hash_before = cache.entry_api_hash(moved_id).unwrap();
    let mut moved_lights = res.lights.clone();
    moved_lights[0].position[0] += 1.5;
    let s3 = cache.sync(
        &moved_lights,
        |h, _| {
            created_hashes.push(h);
            let out = next_h;
            next_h += 1;
            Some(out)
        },
        |old| destroyed_handles.push(old),
        |dh| {
            drawn_handles.push(dh);
            true
        },
    );
    let hash_after = cache.entry_api_hash(moved_id).unwrap();
    assert_eq!(s3.recreated, 1);
    assert_eq!(s3.created, 1);
    assert_eq!(s3.destroyed, 1);
    assert_eq!(s3.cache_hits, 3);
    assert_ne!(hash_before, hash_after, "Recreated light must bump hash generation");
    assert_eq!(hash_after, make_api_light_hash(moved_id, 2));

    // Frame 4 + 5: drop light[3]; grace=1 holds it 1 frame, then destroys it on frame 5.
    let subset = &moved_lights[..3];
    let s4 = cache.sync(subset, |_, _| Some(99), |old| destroyed_handles.push(old), |_| true);
    assert_eq!(s4.destroyed, 0);
    let s5 = cache.sync(subset, |_, _| Some(99), |old| destroyed_handles.push(old), |_| true);
    assert_eq!(s5.destroyed, 1);
    assert_eq!(cache.len(), 3);

    // Teardown clears all remaining handles cleanly.
    let cleared = cache.clear_all(|old| destroyed_handles.push(old));
    assert_eq!(cleared, 3);
    assert!(cache.is_empty());
}

#[test]
fn api_light_draw_failure_keeps_native_pass_and_retires_the_handle_next_frame() {
    use prototype_rtx::policy::api_lights_policy::ConvertedApiLight;

    let light = ConvertedApiLight {
        stable_id: 1,
        is_spot: false,
        is_dynamic: false,
        is_rear: false,
        position: [0.0; 3],
        radius: 1.0,
        radiance: [1.0; 3],
        direction: [0.0, 0.0, 1.0],
        cone_angle_deg: 0.0,
        cone_softness: 0.0,
        focus_exponent: 0.0,
        volumetric_scale: 0.0,
        priority_score: 1.0,
    };
    let other = ConvertedApiLight { stable_id: 2, ..light };
    let desired = [light, other];
    let mut cache = LightHandleCache::new(2);
    let mut destroyed = Vec::new();
    let first = cache.sync(
        &desired,
        |hash, _| Some(hash),
        |handle| destroyed.push(handle),
        |handle| handle == make_api_light_hash(other.stable_id, 1),
    );
    let failed_hash = cache.entry_api_hash(light.stable_id).unwrap();
    assert_eq!(first.active_drawn, 1);
    assert_eq!(first.submit_failures, 1);
    assert!(!first.can_suppress_native_pass());
    assert!(destroyed.is_empty());

    let recovered = cache.sync(
        &desired,
        |hash, _| Some(hash),
        |handle| destroyed.push(handle),
        |handle| handle != failed_hash,
    );
    assert_eq!(destroyed, [failed_hash]);
    assert_eq!(recovered.active_drawn, 2);
    assert_eq!(recovered.recreated, 1);
    assert!(recovered.can_suppress_native_pass());

    let reused_hash = cache.entry_api_hash(other.stable_id).unwrap();
    let reused = cache.sync(
        &desired,
        |_, _| panic!("unchanged lights must be reused"),
        |handle| destroyed.push(handle),
        |handle| handle != reused_hash,
    );
    assert_eq!(reused.active_drawn, 1);
    assert!(!reused.can_suppress_native_pass());
    cache.retire_failed(|handle| destroyed.push(handle));
    assert_eq!(destroyed, [failed_hash, reused_hash]);
    assert!(cache.entry_api_hash(other.stable_id).is_none());

    let create_failed = cache.sync(&desired, |_, _| None, |_| {}, |_| true);
    assert_eq!(create_failed.active_drawn, 1);
    assert_eq!(create_failed.submit_failures, 1);
    assert!(!create_failed.can_suppress_native_pass());
}

// ============================================================================
// V59 Unit Tests: Safe Lights Parsing, LRU/VRAM, Facade Camera-Invariance,
// Smart360 Interior/Road Protection, Particles Policy, FAST_PASS_CACHE & INI
// ============================================================================

#[test]
fn v59_lights_safe_vector_validation_and_parsing() {
    use prototype_rtx::engine::lights::{
        is_plausible_user_ptr, parse_light_core_bytes, validate_light_vector_range,
        LIGHT_CORE_BYTES,
    };

    assert!(!is_plausible_user_ptr(0));
    assert!(!is_plausible_user_ptr(0x1234));
    assert!(!is_plausible_user_ptr(0x10001)); // misaligned
    assert!(is_plausible_user_ptr(0x1000_0000));

    assert_eq!(validate_light_vector_range(0, 0), Some(0));
    assert_eq!(validate_light_vector_range(0x1000_0000, 0x1000_0010), Some(4));
    assert_eq!(validate_light_vector_range(0x1000_0010, 0x1000_0000), None); // inverted
    assert_eq!(validate_light_vector_range(0x1000_0000, 0x1000_0003), None); // misaligned
    assert_eq!(
        validate_light_vector_range(0x1000_0000, 0x1000_0000 + 9000 * 4),
        None
    ); // oversized > 8192

    let mut raw = [0u8; LIGHT_CORE_BYTES];
    let write_u32 = |buf: &mut [u8], off: usize, v: u32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    let write_f32 = |buf: &mut [u8], off: usize, v: f32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };

    write_u32(&mut raw, 0x04, 0xDEAD_BEEF); // obj_id
    write_f32(&mut raw, 0xC8, 1.0);
    write_f32(&mut raw, 0xCC, 0.8);
    write_f32(&mut raw, 0xD0, 0.5);
    write_f32(&mut raw, 0xD4, 2.5); // intensity
    write_f32(&mut raw, 0xD8, 10.0);
    write_f32(&mut raw, 0xDC, 3.0);
    write_f32(&mut raw, 0xE0, -5.0);
    write_f32(&mut raw, 0xE4, 0.0);
    write_f32(&mut raw, 0xE8, -1.0);
    write_f32(&mut raw, 0xEC, 0.0);
    write_u32(&mut raw, 0x108, 1);
    write_f32(&mut raw, 0x10C, 0.5);
    write_f32(&mut raw, 0x110, 18.0);
    raw[0x158] = 1; // enabled
    write_u32(&mut raw, 0x18C, 3); // Point

    // Valid point light with missing name_ptr falls back to obj_id and clamps bad diffuse_mult.
    let parsed = parse_light_core_bytes(&raw, 0x2000_0000, None, f32::NAN).unwrap();
    assert_eq!(parsed.light_type, EngineLightType::Point);
    assert_eq!(parsed.name_hash, 0xDEAD_BEEF);
    assert!((parsed.diffuse_mult - 1.0).abs() < 1e-6);
    assert!((parsed.position[0] - 10.0).abs() < 1e-6);

    // Disabled light is skipped cleanly.
    raw[0x158] = 0;
    assert!(parse_light_core_bytes(&raw, 0x2000_0000, Some(77), 1.5).is_none());

    // Directional light (type=1) is skipped cleanly.
    raw[0x158] = 1;
    write_u32(&mut raw, 0x18C, 1);
    assert!(parse_light_core_bytes(&raw, 0x2000_0000, Some(77), 1.5).is_none());

    // NaN position is rejected cleanly.
    write_u32(&mut raw, 0x18C, 4); // Spot
    write_f32(&mut raw, 0xD8, f32::NAN);
    assert!(parse_light_core_bytes(&raw, 0x2000_0000, Some(77), 1.5).is_none());
}

#[test]
fn v59_vram_lru_eviction_and_facade_camera_invariance() {
    use prototype_rtx::bridge::facade_glow::{quantize_facade_controls, FACADE_CACHE_SIZE};
    use prototype_rtx::bridge::vram_guard::select_lru_evict_slot;
    use std::collections::HashSet;

    // Hard bounded pool size <= 64 slots (~85 MiB max).
    assert!(FACADE_CACHE_SIZE <= 64);

    // LRU selector prefers empty slots first.
    let occ = [true, false, true, true];
    let used = [100, 0, 90, 95];
    assert_eq!(select_lru_evict_slot(&occ, &used, 105, 5), Some(1));

    // When all slots are recently active (< min_age_frames), refuse to evict in-flight resource!
    let occ_all = [true, true, true, true];
    let used_hot = [103, 104, 102, 105];
    assert_eq!(select_lru_evict_slot(&occ_all, &used_hot, 105, 5), None);

    // Once age >= 5 frames, evict strictly the oldest (least recently used) slot.
    let used_aged = [100, 92, 99, 98];
    assert_eq!(select_lru_evict_slot(&occ_all, &used_aged, 105, 5), Some(1));

    // Facade control quantization collapses 10,000 raw LOD offsets into <= 8 stable camera-invariant buckets!
    let mut lod_offsets = HashSet::new();
    for i in 1..=10_000 {
        let off = (i as f32) * 0.731;
        let q = quantize_facade_controls(0.74, 1.12, off, true);
        lod_offsets.insert(q[2].to_bits());
        assert!(q[2] > 0.0, "Non-zero LOD offset must stay non-zero");
    }
    assert!(
        lod_offsets.len() <= 8,
        "LOD offsets must collapse into <= 8 buckets, got {}",
        lod_offsets.len()
    );
    assert_eq!(quantize_facade_controls(0.75, 1.0, 0.0, true)[2], 0.0);
}

#[test]
fn v59_smart360_morgue_interior_and_road_protection() {
    use prototype_rtx::policy::visibility_policy::Smart360Camera;

    let cfg = Smart360Config::default();
    let cam = Smart360Camera {
        eye: [0.0, 2.0, 0.0],
        forward: [0.0, 0.0, 1.0],
        near_z: 0.2,
        far_z: 1000.0,
        planes: [
            [-1.0, 0.0, -1.0, 0.0],
            [1.0, 0.0, -1.0, 0.0],
            [0.0, -1.0, -1.0, 2.0],
            [0.0, 1.0, -1.0, -2.0],
            [0.0, 0.0, -1.0, 0.2],
            [0.0, 0.0, 1.0, -1000.0],
        ],
    };
    let sun_outdoor = Some(Smart360Sun {
        ray: [0.0, -0.8, -0.6],
        elevation_deg: 53.0,
    });

    // 4 candidates ALL strictly behind camera (-Z), outside native frustum:
    // [0] Small morgue ceiling lamp (radius=0.18m) at 15m behind player
    // [1] Small interior fixture (radius=0.22m) at 32m behind player
    // [2] Large road slab (32m x 0.4m x 32m) at 80m behind player
    // [3] Distant horizon block (radius=52m) at 600m behind player
    let bounds: [f32; 24] = [
        -0.1, 2.5, -15.1, 0.1, 2.7, -14.9,
        -0.12, 2.5, -32.12, 0.12, 2.74, -31.88,
        -16.0, -0.2, -96.0, 16.0, 0.2, -64.0,
        -30.0, 0.0, -660.0, 30.0, 60.0, -600.0,
    ];
    let input = [0b1111u32];
    let native = [0u32];

    // Morgue / room mode (`sun = None`, `preserve_lights = true`):
    // [0] 15m ceiling lamp (inside 16m bubble), [2] road slab, and [3] horizon kept;
    // [1] tiny 32m clutter outside room bubble is culled by minR.
    let mut out_comb = [0u32];
    let mut out_extra = [0u32];
    evaluate_smart360_candidates(
        &input,
        &native,
        &bounds,
        4,
        &cam,
        None,
        &cfg,
        None,
        1,
        100,
        &mut out_comb,
        &mut out_extra,
    );
    assert_ne!(out_comb[0] & 0b0001, 0, "Morgue 15m USD lamp anchor must never turn off");
    assert_eq!(out_comb[0] & 0b0010, 0, "Tiny 32m clutter outside room bubble should cull");
    assert_ne!(out_comb[0] & 0b0100, 0, "Road slab behind camera must never disappear");
    assert_ne!(out_comb[0] & 0b1000, 0, "Large horizon block must never disappear");

    // Outdoor mode (`sun = Some`): identical protection for close 15m anchor, road slab, and horizon.
    let mut out_comb_out = [0u32];
    let mut out_extra_out = [0u32];
    evaluate_smart360_candidates(
        &input,
        &native,
        &bounds,
        4,
        &cam,
        sun_outdoor,
        &cfg,
        None,
        1,
        100,
        &mut out_comb_out,
        &mut out_extra_out,
    );
    assert_ne!(out_comb_out[0] & 0b0001, 0, "Close 15m anchor must stay protected outdoors");
    assert_eq!(out_comb_out[0] & 0b0010, 0, "Tiny 32m outdoor clutter should still be culled");
    assert_ne!(out_comb_out[0] & 0b0100, 0, "Road slab behind camera must never disappear");
    assert_ne!(out_comb_out[0] & 0b1000, 0, "Large horizon block must never disappear");
}

#[test]
fn v59_particles_policy_filters_budgets_and_ini() {
    use prototype_rtx::policy::particles_policy::{
        classify_particle_pair, evaluate_particle_draw, parse_particles_ini, ParticleCategory,
        ParticleSkipReason, ParticlesConfig,
    };

    // Classification preserves window glow and cleanly separates smoke, fire, dust/sprites.
    assert_eq!(
        classify_particle_pair(0xFC63_1B22_7FDD_F45E, 0x5BD6_1BB0_6A9A_F760),
        ParticleCategory::Smoke
    );
    assert_eq!(
        classify_particle_pair(0x2075_EF9E_C6AB_975A, 0x4BC8_BC9B_F3F4_BF99),
        ParticleCategory::Fire
    );
    assert_eq!(
        classify_particle_pair(0xDC2F_77B9_2AA0_81C8, 0x69EC_92AC_E408_E2FA),
        ParticleCategory::DustAndSprite
    );
    assert_eq!(
        classify_particle_pair(0x1B6A_8783_2A52_6035, 0x6703_5272_E57C_73C5),
        ParticleCategory::None
    );

    let mut cfg = ParticlesConfig::default();
    let eye = Some([0.0, 0.0, 0.0]);
    let near = Some([0.0, 0.0, 30.0]);
    let far = Some([0.0, 0.0, 150.0]);

    assert_eq!(
        evaluate_particle_draw(ParticleCategory::Fire, near, eye, 10, &cfg),
        ParticleSkipReason::Keep
    );
    assert_eq!(
        evaluate_particle_draw(ParticleCategory::Fire, far, eye, 10, &cfg),
        ParticleSkipReason::OverDistance
    );
    assert_eq!(
        evaluate_particle_draw(ParticleCategory::Fire, near, eye, 96, &cfg),
        ParticleSkipReason::OverFrameBudget
    );

    cfg.set_disable_all_heavy(true);
    assert!(cfg.all_heavy_disabled());
    assert_eq!(
        evaluate_particle_draw(ParticleCategory::Smoke, near, eye, 0, &cfg),
        ParticleSkipReason::DisabledCategory
    );

    let parsed = parse_particles_ini(
        "[Particles]\nDisableSmoke=1\nDisableFire=0\nDisableDustAndSprites=true\nDisableParticleQueryReplay=1\nParticleMaxDistance=72.5\nParticleMaxDrawsPerFrame=48\n",
    );
    assert!(parsed.disable_smoke);
    assert!(!parsed.disable_fire);
    assert!(parsed.disable_dust_and_sprites);
    assert!(parsed.disable_particle_query_replay);
    assert!((parsed.particle_max_distance - 72.5).abs() < 1e-4);
    assert_eq!(parsed.particle_max_draws_per_frame, 48);
}

#[test]
fn v59_vertex_range_fast_pass_cache_invalidation() {
    use prototype_rtx::policy::vertex_range_policy::{FastPassCache, FastPassKey};

    let mut cache = FastPassCache::new();
    let key = FastPassKey {
        decl: 0x1000,
        tci0: 0,
        ib: 0x2000,
        ib_ver: 5,
        vb0: 0x3000,
        vb0_off: 0,
        vb0_stride: 32,
        vb0_ver: 7,
        vb1: 0,
        vb1_off: 0,
        vb1_stride: 0,
        vb1_ver: 0,
        prim_type: 4,
        base_vertex: 0,
        min_vertex: 0,
        num_vertices: 256,
        start_index: 0,
        prim_count: 120,
    };
    assert!(!cache.lookup(&key, 1));
    cache.insert(key, 1);
    assert!(cache.lookup(&key, 1));

    // Version bump on IB invalidates immediately.
    let mut ib_bumped = key;
    ib_bumped.ib_ver = 6;
    assert!(!cache.lookup(&ib_bumped, 1));

    // Version bump on VB0 invalidates immediately.
    let mut vb_bumped = key;
    vb_bumped.vb0_ver = 8;
    assert!(!cache.lookup(&vb_bumped, 1));

    // TCI0 / offset / global generation bump invalidates immediately.
    let mut tci_changed = key;
    tci_changed.tci0 = 1;
    assert!(!cache.lookup(&tci_changed, 1));
    assert!(!cache.lookup(&key, 2));
}

#[test]
fn v59_ini_roundtrip_preserves_comments_and_shader_rules() {
    use prototype_rtx::policy::ini_codec::{update_ini_text, IniSettingsBundle};
    use prototype_rtx::policy::particles_policy::parse_particles_ini;

    let base_ini = concat!(
        "[Textures]\r\n",
        "Enabled=1\r\n",
        "; user comment must survive\r\n",
        "[PS_0123456789ABCDEF]\r\n",
        "AlbedoSampler=2\r\n",
        "[Sun]\r\n",
        "SyncNumos=1\r\n",
        "[Visibility]\r\n",
        "Mode=0\r\n",
    );

    let mut bundle = IniSettingsBundle::default();
    bundle.visibility_mode = 4;
    bundle.particles.disable_smoke = true;
    bundle.particles.particle_max_distance = 65.0;
    bundle.particles.particle_max_draws_per_frame = 40;
    bundle.remix_api.lights_max_count = 72;
    bundle.remix_api.point_light_intensity_scale = 1.65;
    bundle.smart360.far_distance = 420.0;
    bundle.route_facade_glow = false;

    let saved = update_ini_text(base_ini, &bundle);
    assert!(saved.contains("; user comment must survive"));
    assert!(saved.contains("[PS_0123456789ABCDEF]"));
    assert!(saved.contains("AlbedoSampler=2"));
    assert!(saved.contains("SyncNumos=1"));
    assert!(saved.contains("Mode=4"));
    assert!(saved.contains("RouteFacadeGlow=0"));
    assert!(saved.contains("Smart360FarDistance=420.00"));

    let reparsed_particles = parse_particles_ini(&saved);
    assert_eq!(reparsed_particles, bundle.particles);
    let reparsed_api = parse_remix_api_ini(&saved);
    assert_eq!(reparsed_api.lights_max_count, 72);
    assert!((reparsed_api.point_light_intensity_scale - 1.65).abs() < 1e-4);
}

#[test]
fn v60_static_ffp_classifier_and_ini() {
    use prototype_rtx::ffi::d3d9::{
        D3DDECLMETHOD_DEFAULT, D3DDECLTYPE_FLOAT16_4, D3DDECLTYPE_FLOAT2, D3DDECLTYPE_FLOAT4,
        D3DDECLTYPE_UBYTE4N, D3DDECLUSAGE_NORMAL, D3DUSAGE_DYNAMIC, D3DUSAGE_WRITEONLY,
        D3DVERTEXELEMENT9,
    };
    use prototype_rtx::ffi::d3d9::{
        D3DCMP_ALWAYS, D3DCMP_EQUAL, D3DCMP_GREATER, D3DCMP_GREATEREQUAL, D3DCMP_LESS,
        D3DCMP_LESSEQUAL, D3DPT_TRIANGLELIST, D3DZB_FALSE, D3DZB_TRUE,
    };
    use prototype_rtx::policy::ini_codec::{update_ini_text, IniSettingsBundle};
    use prototype_rtx::policy::static_ffp_policy::{
        classify_decl_for_static_ffp, evaluate_static_ffp_candidate, format_vs_hash_list,
        is_buffer_dynamic, is_sky_like_depth_state, parse_vs_hash_list, StaticFfpCandidate,
        StaticFfpReject,
    };
    use prototype_rtx::policy::vertex_range_policy::{
        clamp_indexed_primitives_to_ib, sanitize_declared_vertex_range,
    };
    use prototype_rtx::shaders::shader_fixes::{is_sky_material, is_sky_or_backdrop_material};

    // Prototype 2-stream static Manhattan building declaration:
    // Stream 0: POSITION FLOAT4 + NORMAL FLOAT4; Stream 1: COLOR0 UBYTE4N + TEXCOORD0 FLOAT2.
    let city_decl = [
        D3DVERTEXELEMENT9 {
            stream: 0,
            offset: 0,
            type_: D3DDECLTYPE_FLOAT4,
            method: D3DDECLMETHOD_DEFAULT,
            usage: D3DDECLUSAGE_POSITION,
            usage_index: 0,
        },
        D3DVERTEXELEMENT9 {
            stream: 0,
            offset: 16,
            type_: D3DDECLTYPE_FLOAT4,
            method: D3DDECLMETHOD_DEFAULT,
            usage: D3DDECLUSAGE_NORMAL,
            usage_index: 0,
        },
        D3DVERTEXELEMENT9 {
            stream: 1,
            offset: 0,
            type_: D3DDECLTYPE_UBYTE4N,
            method: D3DDECLMETHOD_DEFAULT,
            usage: D3DDECLUSAGE_COLOR,
            usage_index: 0,
        },
        D3DVERTEXELEMENT9 {
            stream: 1,
            offset: 4,
            type_: D3DDECLTYPE_FLOAT2,
            method: D3DDECLMETHOD_DEFAULT,
            usage: D3DDECLUSAGE_TEXCOORD,
            usage_index: 0,
        },
    ];
    let info = classify_decl_for_static_ffp(&city_decl);
    assert!(info.has_ffp_position);
    assert!(info.has_color0);
    assert!(!info.is_skinned);
    assert!(!info.has_positiont);
    assert_eq!(info.float_texcoord_mask, 0b1);
    assert_eq!(info.active_stream_mask, 0b11);

    // Skinned mesh declaration (BLENDWEIGHT=1, BLENDINDICES=2) must be rejected.
    let skinned_decl = [
        city_decl[0],
        D3DVERTEXELEMENT9 {
            stream: 0,
            offset: 16,
            type_: D3DDECLTYPE_UBYTE4N,
            method: D3DDECLMETHOD_DEFAULT,
            usage: 1,
            usage_index: 0,
        },
    ];
    let skin_info = classify_decl_for_static_ffp(&skinned_decl);
    assert!(skin_info.is_skinned);

    // Non-float position (FLOAT16_4) cannot use D3D9 FFP directly.
    let half_pos = [D3DVERTEXELEMENT9 {
        stream: 0,
        offset: 0,
        type_: D3DDECLTYPE_FLOAT16_4,
        method: D3DDECLMETHOD_DEFAULT,
        usage: D3DDECLUSAGE_POSITION,
        usage_index: 0,
    }];
    assert!(!classify_decl_for_static_ffp(&half_pos).has_ffp_position);

    let excluded = [0xDEAD_BEEF_1234_5678u64];
    let base_cand = StaticFfpCandidate {
        bypass_enabled: true,
        world: true,
        capturing: false,
        indexed: true,
        user_memory: false,
        special_pass: false,
        sky_or_backdrop: false,
        non_scene_camera: false,
        sky_depth_state: false,
        non_2d_texture: false,
        vs_hash: 0x26FA_B85C_4DCE_B08E,
        has_world_and_wvp: true,
        alpha_blend_enabled: false,
        texcoord_index: 0,
        decl: Some(info),
        any_buffer_dynamic: false,
    };
    assert_eq!(evaluate_static_ffp_candidate(&base_cand, &excluded), StaticFfpReject::None);

    // V60.1 Sky / backdrop / non-scene / depth-state / cubemap exclusions:
    assert!(is_sky_material(0x1559_FD7C_EBA2_424E, 0));
    assert!(is_sky_material(0, 0x7213_F080_B725_08C8));
    assert!(is_sky_or_backdrop_material(0x1559_FD7C_EBA2_424E, 0x7213_F080_B725_08C8));
    assert!(is_sky_or_backdrop_material(0x8F29_7D90_5593_7476, 0x7800_59C2_ECAF_5BBE));
    assert!(!is_sky_or_backdrop_material(0x60F8_D280_1374_E3BB, 0x04BF_8D05_C322_A0D6));

    // Prototype zfill-tested opaque buildings use ZENABLE=1, ZWRITE=0, ZFUNC=EQUAL -> MUST pass!
    assert!(!is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_EQUAL));
    assert!(!is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_LESSEQUAL));
    assert!(!is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_LESS));
    assert!(!is_sky_like_depth_state(D3DZB_TRUE, 1, D3DCMP_ALWAYS));
    // Sky / background depth states -> MUST reject!
    assert!(is_sky_like_depth_state(D3DZB_FALSE, 0, D3DCMP_LESSEQUAL));
    assert!(is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_ALWAYS));
    assert!(is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_GREATER));
    assert!(is_sky_like_depth_state(D3DZB_TRUE, 0, D3DCMP_GREATEREQUAL));

    let mut c = base_cand;
    c.sky_or_backdrop = true;
    assert_eq!(
        evaluate_static_ffp_candidate(&c, &excluded),
        StaticFfpReject::SkyOrDepthState
    );
    c = base_cand;
    c.non_scene_camera = true;
    assert_eq!(
        evaluate_static_ffp_candidate(&c, &excluded),
        StaticFfpReject::SkyOrDepthState
    );
    c = base_cand;
    c.sky_depth_state = true;
    assert_eq!(
        evaluate_static_ffp_candidate(&c, &excluded),
        StaticFfpReject::SkyOrDepthState
    );
    c = base_cand;
    c.non_2d_texture = true;
    assert_eq!(
        evaluate_static_ffp_candidate(&c, &excluded),
        StaticFfpReject::SkyOrDepthState
    );

    // V60.1 VertexRangeGuard IB bounds clamping & declared vertex range tightening:
    assert_eq!(clamp_indexed_primitives_to_ib(D3DPT_TRIANGLELIST, 0, 10, 60, 2), 10);
    assert_eq!(clamp_indexed_primitives_to_ib(D3DPT_TRIANGLELIST, 0, 10, 24, 2), 4);
    assert_eq!(clamp_indexed_primitives_to_ib(D3DPT_TRIANGLELIST, 12, 5, 24, 2), 0);
    assert_eq!(
        sanitize_declared_vertex_range(0, 0, 100, 99, Some((0, 99))),
        (0, 100, false)
    );
    assert_eq!(
        sanitize_declared_vertex_range(0, 0, 200, 99, Some((10, 80))),
        (10, 71, true)
    );
    assert_eq!(
        sanitize_declared_vertex_range(0, 50, 200, 99, None),
        (50, 50, true)
    );

    c = base_cand;
    c.bypass_enabled = false;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::Disabled);
    c = base_cand;
    c.special_pass = true;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::SpecialPass);
    c = base_cand;
    c.vs_hash = excluded[0];
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::ExcludedVs);
    c = base_cand;
    c.has_world_and_wvp = false;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::NoWorldMatrix);
    c = base_cand;
    c.alpha_blend_enabled = true;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::AlphaBlend);
    c = base_cand;
    c.decl = None;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::MissingDecl);
    c = base_cand;
    c.decl = Some(skin_info);
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::SkinnedOrUi);
    c = base_cand;
    c.texcoord_index = 2; // missing float TEXCOORD2
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::UnsupportedDecl);
    c = base_cand;
    c.any_buffer_dynamic = true;
    assert_eq!(evaluate_static_ffp_candidate(&c, &excluded), StaticFfpReject::DynamicBuffer);

    // Dynamic buffer heuristics
    assert!(is_buffer_dynamic(D3DUSAGE_DYNAMIC, 0, false, 100));
    assert!(!is_buffer_dynamic(D3DUSAGE_WRITEONLY, 10, false, 15));
    assert!(is_buffer_dynamic(D3DUSAGE_WRITEONLY, 90, true, 100));
    assert!(!is_buffer_dynamic(D3DUSAGE_WRITEONLY, 50, true, 100));

    // INI default & round-trip for StaticFfpBypass + StaticFfpExcludeVs
    let def = RemixApiConfig::default();
    assert!(!def.static_ffp_bypass, "StaticFfpBypass must default to OFF for A/B testing");
    assert_eq!(def.static_ffp_exclude_vs_count, 0);

    let (parsed_hashes, count) = parse_vs_hash_list("0x1122334455667788, AABBCCDDEEFF0011; 1122334455667788");
    assert_eq!(count, 2);
    assert_eq!(parsed_hashes[0], 0x1122_3344_5566_7788);
    assert_eq!(parsed_hashes[1], 0xAABB_CCDD_EEFF_0011);
    assert_eq!(
        format_vs_hash_list(&parsed_hashes, count),
        "1122334455667788, AABBCCDDEEFF0011"
    );

    let mut bundle = IniSettingsBundle::default();
    bundle.remix_api.static_ffp_bypass = true;
    bundle.remix_api.static_ffp_exclude_vs = parsed_hashes;
    bundle.remix_api.static_ffp_exclude_vs_count = count;
    let ini_txt = update_ini_text("[RemixApi]\r\nStaticFfpBypass=0\r\n", &bundle);
    let reparsed = parse_remix_api_ini(&ini_txt);
    assert!(reparsed.static_ffp_bypass);
    assert_eq!(reparsed.static_ffp_exclude_vs_count, 2);
    assert_eq!(reparsed.static_ffp_exclude_vs[1], 0xAABB_CCDD_EEFF_0011);
}

#[test]
fn v60_overlay_ttf_font_and_input_policy() {
    use prototype_rtx::overlay::input_hook::{scale_client_to_backbuffer, virtual_show_cursor_step};
    use prototype_rtx::overlay::ttf_font::{
        bake_ttf_atlas_cpu, overlay_font_charset, DEFAULT_FONT_PIXEL_HEIGHT, FONT_ATLAS_HEIGHT,
        FONT_ATLAS_WIDTH,
    };

    // ShowCursor virtual counter guarantees `while (ShowCursor(FALSE) >= 0) {}` terminates immediately.
    assert_eq!(virtual_show_cursor_step(5, false), -1);
    assert_eq!(virtual_show_cursor_step(0, false), -1);
    assert_eq!(virtual_show_cursor_step(-1, false), -2);
    assert_eq!(virtual_show_cursor_step(-1, true), 0);

    // Client-to-backbuffer cursor scaling (1080p client -> 1440p backbuffer).
    let (bx, by) = scale_client_to_backbuffer(960.0, 540.0, 1920.0, 1080.0, 2560.0, 1440.0);
    assert!((bx - 1280.0).abs() < 1e-3 && (by - 720.0).abs() < 1e-3);

    // TTF charset covers ASCII + Cyrillic + symbols and bakes crisply via GDI.
    let charset = overlay_font_charset();
    assert!(charset.contains(&'A') && charset.contains(&'z') && charset.contains(&'0'));
    assert!(charset.contains(&'А') && charset.contains(&'Я') && charset.contains(&'я'));
    assert!(charset.contains(&'Ё') && charset.contains(&'ё') && charset.contains(&'°'));

    let atlas = bake_ttf_atlas_cpu(DEFAULT_FONT_PIXEL_HEIGHT)
        .expect("System TTF (Segoe UI / Arial) must bake cleanly on Windows");
    assert_eq!(atlas.width, FONT_ATLAS_WIDTH);
    assert_eq!(atlas.height, FONT_ATLAS_HEIGHT);
    assert!(atlas.line_height >= 14.0 && atlas.line_height <= 32.0);
    assert!(atlas.glyphs.contains_key(&'A'));
    assert!(atlas.glyphs.contains_key(&'Ж'));
    assert!(atlas.glyphs.contains_key(&'я'));
    assert!(atlas.glyphs.contains_key(&'Ё'));
    assert!(atlas.glyphs.contains_key(&'°'));
    let nonzero_alpha = atlas.pixels_argb.iter().filter(|&&p| (p >> 24) > 0).count();
    assert!(nonzero_alpha > 2000, "TTF atlas must have rendered antialiased glyph pixels");
}
