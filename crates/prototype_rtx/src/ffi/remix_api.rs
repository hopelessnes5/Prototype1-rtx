// Remix Plus v2 (RemixProjGroup/dxvk-remix) C API 1.0.0 FFI definitions.
// Exact ABI match for `public/include/remix/remix_c.h` (version 1.0.0) and binary-verified
// against the installed 32-bit Remix Plus v2.0.0 bridge (`d3d9.dll`, SHA-256 DE1A57DC...).
// Calling convention: `__stdcall` (`extern "system"` on x86/x64 Windows).

use crate::engine::identity::RemixBridgeIdentity;
use std::ffi::{c_char, c_void};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

pub const REMIXAPI_VERSION_MAJOR: u64 = 1;
pub const REMIXAPI_VERSION_MINOR: u64 = 0;
pub const REMIXAPI_VERSION_PATCH: u64 = 0;

#[inline]
pub const fn remixapi_version_make(major: u64, minor: u64, patch: u64) -> u64 {
    ((major & 0xFFFF) << 48) | ((minor & 0xFFFF_FFFF) << 16) | (patch & 0xFFFF)
}

pub const REMIXAPI_VERSION_1_0_0: u64 = remixapi_version_make(
    REMIXAPI_VERSION_MAJOR,
    REMIXAPI_VERSION_MINOR,
    REMIXAPI_VERSION_PATCH,
);
pub const REMIXAPI_VERSION_LEGACY_0_1000_0: u64 = remixapi_version_make(0, 1000, 0);

// Struct types (`remixapi_StructType`)
pub const REMIXAPI_STRUCT_TYPE_NONE: u32 = 0;
pub const REMIXAPI_STRUCT_TYPE_INITIALIZE_LIBRARY_INFO: u32 = 1;
pub const REMIXAPI_STRUCT_TYPE_MATERIAL_INFO: u32 = 2;
pub const REMIXAPI_STRUCT_TYPE_MATERIAL_INFO_OPAQUE_EXT: u32 = 3;
pub const REMIXAPI_STRUCT_TYPE_MATERIAL_INFO_OPAQUE_SUBSURFACE_EXT: u32 = 4;
pub const REMIXAPI_STRUCT_TYPE_MATERIAL_INFO_TRANSLUCENT_EXT: u32 = 5;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO: u32 = 6;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_DISTANT_EXT: u32 = 7;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_CYLINDER_EXT: u32 = 8;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_DISK_EXT: u32 = 9;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_RECT_EXT: u32 = 10;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_SPHERE_EXT: u32 = 11;
pub const REMIXAPI_STRUCT_TYPE_MESH_INFO: u32 = 12;
pub const REMIXAPI_STRUCT_TYPE_INSTANCE_INFO: u32 = 13;
pub const REMIXAPI_STRUCT_TYPE_INSTANCE_INFO_BONE_TRANSFORMS_EXT: u32 = 14;
pub const REMIXAPI_STRUCT_TYPE_INSTANCE_INFO_BLEND_EXT: u32 = 15;
pub const REMIXAPI_STRUCT_TYPE_CAMERA_INFO: u32 = 16;
pub const REMIXAPI_STRUCT_TYPE_CAMERA_INFO_PARAMETERIZED_EXT: u32 = 17;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_DOME_EXT: u32 = 20;
pub const REMIXAPI_STRUCT_TYPE_LIGHT_INFO_USD_EXT: u32 = 21;
pub const REMIXAPI_STRUCT_TYPE_MESH_INFO_REFRESH_GEOMETRY_EXT: u32 = 29;
pub const REMIXAPI_STRUCT_TYPE_INSTANCE_INFO_MATERIAL_OVERRIDE_EXT: u32 = 32;
pub const REMIXAPI_STRUCT_TYPE_CAMERA_INFO_FRAME_EVENTS_EXT: u32 = 0x4E56_0001;
pub const REMIXAPI_STRUCT_TYPE_ASSET_KEY_EXT: u32 = 0x4E56_0002;
pub const REMIXAPI_STRUCT_TYPE_EXTERNAL_FRAME_EXT: u32 = 0x4E56_0003;
pub const REMIXAPI_STRUCT_TYPE_COLOR_GRADE_EXT: u32 = 0x4E56_0004;

// Camera types (`remixapi_CameraType`)
pub const REMIXAPI_CAMERA_TYPE_WORLD: u32 = 0;
pub const REMIXAPI_CAMERA_TYPE_VIEW_MODEL: u32 = 1;
pub const REMIXAPI_CAMERA_TYPE_SKY: u32 = 2;

// Color grade struct version (`remixapi_ColorGradeEXT::version`)
pub const REMIXAPI_COLOR_GRADE_VERSION: u32 = 1;

// Error codes (`remixapi_ErrorCode`)
pub const REMIXAPI_ERROR_CODE_SUCCESS: i32 = 0;
pub const REMIXAPI_ERROR_CODE_GENERAL_FAILURE: i32 = 1;
pub const REMIXAPI_ERROR_CODE_INVALID_ARGUMENTS: i32 = 3;
pub const REMIXAPI_ERROR_CODE_INCOMPATIBLE_VERSION: i32 = 8;
pub const REMIXAPI_ERROR_CODE_NOT_INITIALIZED: i32 = 11;
pub const REMIXAPI_ERROR_CODE_FEATURE_UNAVAILABLE: i32 = 0x4E56_0001;

// Camera frame events (`remixapi_CameraInfoFrameEventsEXT::flags`)
pub const REMIXAPI_CAMERA_FRAME_EVENT_CAMERA_CUT: u32 = 0x1;
pub const REMIXAPI_CAMERA_FRAME_EVENT_HISTORY_INVALID: u32 = 0x2;
pub const REMIXAPI_CAMERA_FRAME_EVENT_ORIGIN_SHIFT: u32 = 0x8;

// Retained instance update flags
pub const REMIXAPI_RETAINED_UPDATE_TRANSFORM: u32 = 0x1;
pub const REMIXAPI_RETAINED_UPDATE_VISIBILITY: u32 = 0x2;

// Memory pressure levels
pub const REMIXAPI_MEMORY_PRESSURE_NONE: u32 = 0;
pub const REMIXAPI_MEMORY_PRESSURE_ELEVATED: u32 = 1;
pub const REMIXAPI_MEMORY_PRESSURE_HIGH: u32 = 2;
pub const REMIXAPI_MEMORY_PRESSURE_CRITICAL: u32 = 3;

pub type RemixApiBool = u32;
pub type RemixApiErrorCode = i32;
pub type RemixApiMaterialHandle = *mut c_void;
pub type RemixApiMeshHandle = *mut c_void;
pub type RemixApiLightHandle = *mut c_void;
pub type RemixApiTextureHandle = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RemixApiFloat3D {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RemixApiTransform {
    pub matrix: [[f32; 4]; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiInitializeLibraryInfo {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub version: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiCameraInfoFrameEventsEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub flags: u32,
    pub origin_shift: RemixApiFloat3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiCameraInfoParameterizedEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub position: RemixApiFloat3D,
    pub forward: RemixApiFloat3D,
    pub up: RemixApiFloat3D,
    pub right: RemixApiFloat3D,
    pub fov_y_in_degrees: f32,
    pub aspect: f32,
    pub near_plane: f32,
    pub far_plane: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiCameraInfo {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub camera_type: u32,
    pub view: [[f32; 4]; 4],
    pub projection: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiInstanceInfo {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub category_flags: u32,
    pub mesh: RemixApiMeshHandle,
    pub transform: RemixApiTransform,
    pub double_sided: RemixApiBool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiRetainedInstanceUpdate {
    pub handle: u64,
    pub transform: RemixApiTransform,
    pub flags: u32,
    pub visible: RemixApiBool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiLightInfo {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub hash: u64,
    pub radiance: RemixApiFloat3D,
    pub is_dynamic: RemixApiBool,
    pub ignore_view_model: RemixApiBool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiLightInfoDistantEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub direction: RemixApiFloat3D,
    pub angular_diameter_degrees: f32,
    pub volumetric_radiance_scale: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiLightInfoSphereEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub position: RemixApiFloat3D,
    pub radius: f32,
    pub shaping_hasvalue: RemixApiBool,
    pub shaping_direction: RemixApiFloat3D,
    pub shaping_cone_angle_degrees: f32,
    pub shaping_cone_softness: f32,
    pub shaping_focus_exponent: f32,
    pub volumetric_radiance_scale: f32,
}

/// Binary-verified against 32-bit Remix Plus v2.0.0 `remixapi_SetColorGrade` (`RVA 0x66E00`):
/// checks `s_type == 0x4E560004`, `version == 1`, and copies 0x40 bytes starting at offset 0x0C.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RemixApiColorGradeEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub version: u32,
    pub matrix: [f32; 9],
    pub balance: [f32; 3],
    pub saturation: f32,
    pub contrast: f32,
    pub anchor: f32,
    pub shoulder: f32,
}

impl Default for RemixApiColorGradeEXT {
    fn default() -> Self {
        Self::neutral()
    }
}

impl RemixApiColorGradeEXT {
    pub const fn neutral() -> Self {
        Self {
            s_type: REMIXAPI_STRUCT_TYPE_COLOR_GRADE_EXT,
            p_next: std::ptr::null_mut(),
            version: REMIXAPI_COLOR_GRADE_VERSION,
            matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            balance: [1.0, 1.0, 1.0],
            saturation: 1.0,
            contrast: 1.0,
            anchor: 0.18,
            shoulder: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RemixApiMemoryPressureInfo {
    pub struct_size: u32,
    pub level: u32,
    pub request_host_release: u32,
    pub frame: u32,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
    pub bytes_to_release: u64,
}

// Compile-time i686 (32-bit Windows MSVC) ABI assertions verified against `d3d9.dll` disassembly.
#[cfg(target_pointer_width = "32")]
const _: () = {
    assert!(std::mem::size_of::<RemixApiInitializeLibraryInfo>() == 16);
    assert!(std::mem::offset_of!(RemixApiInitializeLibraryInfo, version) == 8);
    assert!(std::mem::size_of::<RemixApiLightInfo>() == 40);
    assert!(std::mem::offset_of!(RemixApiLightInfo, hash) == 8);
    assert!(std::mem::offset_of!(RemixApiLightInfo, radiance) == 16);
    assert!(std::mem::offset_of!(RemixApiLightInfo, is_dynamic) == 28);
    assert!(std::mem::offset_of!(RemixApiLightInfo, ignore_view_model) == 32);
    assert!(std::mem::size_of::<RemixApiLightInfoSphereEXT>() == 56);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, position) == 8);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, radius) == 20);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, shaping_hasvalue) == 24);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, shaping_direction) == 28);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, shaping_cone_angle_degrees) == 40);
    assert!(std::mem::offset_of!(RemixApiLightInfoSphereEXT, volumetric_radiance_scale) == 52);
    assert!(std::mem::size_of::<RemixApiLightInfoDistantEXT>() == 28);
    assert!(std::mem::size_of::<RemixApiColorGradeEXT>() == 76);
    assert!(std::mem::offset_of!(RemixApiColorGradeEXT, version) == 8);
    assert!(std::mem::offset_of!(RemixApiColorGradeEXT, matrix) == 12);
    assert!(std::mem::offset_of!(RemixApiColorGradeEXT, balance) == 48);
    assert!(std::mem::offset_of!(RemixApiColorGradeEXT, saturation) == 60);
    assert!(std::mem::offset_of!(RemixApiColorGradeEXT, shoulder) == 72);
    assert!(std::mem::size_of::<RemixApiCameraInfo>() == 140);
    assert!(std::mem::offset_of!(RemixApiCameraInfo, view) == 12);
    assert!(std::mem::offset_of!(RemixApiCameraInfo, projection) == 76);
    assert!(std::mem::size_of::<RemixApiCameraInfoParameterizedEXT>() == 72);
    assert!(std::mem::size_of::<RemixApiCameraInfoFrameEventsEXT>() == 24);
    assert!(std::mem::size_of::<RemixApiMemoryPressureInfo>() == 40);
};

// Core function pointer typedefs (stdcall via `extern "system"`)
pub type PfnInitializeLibrary = unsafe extern "system" fn(
    *const RemixApiInitializeLibraryInfo,
    *mut RemixApiInterface,
) -> RemixApiErrorCode;
pub type PfnSetConfigVariable =
    unsafe extern "system" fn(*const c_char, *const c_char) -> RemixApiErrorCode;
pub type PfnSetupCamera =
    unsafe extern "system" fn(*const RemixApiCameraInfo) -> RemixApiErrorCode;
pub type PfnDrawInstance =
    unsafe extern "system" fn(*const RemixApiInstanceInfo) -> RemixApiErrorCode;
pub type PfnCreateLight = unsafe extern "system" fn(
    *const RemixApiLightInfo,
    *mut RemixApiLightHandle,
) -> RemixApiErrorCode;
pub type PfnDestroyLight = unsafe extern "system" fn(RemixApiLightHandle) -> RemixApiErrorCode;
pub type PfnDrawLightInstance =
    unsafe extern "system" fn(RemixApiLightHandle) -> RemixApiErrorCode;
pub type PfnUpdateLightDefinition = unsafe extern "system" fn(
    RemixApiLightHandle,
    *const RemixApiLightInfo,
) -> RemixApiErrorCode;
pub type PfnSetGameValue =
    unsafe extern "system" fn(*const c_char, *const c_char) -> RemixApiErrorCode;
pub type PfnGetGameValue = unsafe extern "system" fn(
    *const c_char,
    *mut c_char,
    u32,
    *mut u32,
) -> RemixApiErrorCode;
pub type PfnBridgeCallback = unsafe extern "system" fn();
pub type PfnRegisterCallbacks = unsafe extern "system" fn(
    Option<PfnBridgeCallback>,
    Option<PfnBridgeCallback>,
    Option<PfnBridgeCallback>,
) -> RemixApiErrorCode;

// Optional API 1.0.0 named-export function pointers
pub type PfnCreateRetainedInstance =
    unsafe extern "system" fn(*const RemixApiInstanceInfo, *mut u64) -> RemixApiErrorCode;
pub type PfnCreateRetainedInstances =
    unsafe extern "system" fn(*const RemixApiInstanceInfo, u32, *mut u64) -> RemixApiErrorCode;
pub type PfnUpdateRetainedInstances =
    unsafe extern "system" fn(*const RemixApiRetainedInstanceUpdate, u32) -> RemixApiErrorCode;
pub type PfnDestroyRetainedInstances =
    unsafe extern "system" fn(*const u64, u32) -> RemixApiErrorCode;
pub type PfnDrawRetainedInstances =
    unsafe extern "system" fn(*const f32) -> RemixApiErrorCode;
pub type PfnGetMemoryPressure =
    unsafe extern "system" fn(*mut RemixApiMemoryPressureInfo) -> RemixApiErrorCode;
pub type PfnSetColorGrade =
    unsafe extern "system" fn(*const RemixApiColorGradeEXT) -> RemixApiErrorCode;
pub type PfnSetColorGradePreset =
    unsafe extern "system" fn(*const c_char, f32) -> RemixApiErrorCode;
pub type PfnMixColorGradePresets =
    unsafe extern "system" fn(*const c_char, *const c_char, f32) -> RemixApiErrorCode;
pub type PfnGetColorGrade =
    unsafe extern "system" fn(*mut RemixApiColorGradeEXT) -> RemixApiErrorCode;
pub type PfnSaveColorGradePreset =
    unsafe extern "system" fn(*const c_char, *const RemixApiColorGradeEXT) -> RemixApiErrorCode;
pub type PfnRegisterHostSetting =
    unsafe extern "system" fn(*const c_void) -> RemixApiErrorCode;

/// Exact 41-slot `remixapi_Interface` table from Remix Plus v2.0.0 (`remix_c.h`).
/// Slot 12 is `set_config_variable` (both on 32-bit bridge and 64-bit runtime).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemixApiInterface {
    pub shutdown: *mut c_void,                             // 0
    pub create_material: *mut c_void,                      // 1
    pub destroy_material: *mut c_void,                     // 2
    pub create_mesh: *mut c_void,                          // 3
    pub create_mesh_batched: *mut c_void,                  // 4
    pub destroy_mesh: *mut c_void,                         // 5
    pub setup_camera: Option<PfnSetupCamera>,              // 6 (NULL on 32-bit bridge v2.0.0)
    pub draw_instance: Option<PfnDrawInstance>,            // 7
    pub create_light: Option<PfnCreateLight>,              // 8
    pub create_light_batched: *mut c_void,                 // 9
    pub destroy_light: Option<PfnDestroyLight>,            // 10
    pub draw_light_instance: Option<PfnDrawLightInstance>, // 11
    pub set_config_variable: Option<PfnSetConfigVariable>, // 12
    pub add_texture_hash: *mut c_void,                     // 13
    pub remove_texture_hash: *mut c_void,                  // 14
    pub create_texture: *mut c_void,                       // 15
    pub destroy_texture: *mut c_void,                      // 16
    pub dxvk_create_d3d9: *mut c_void,                     // 17
    pub dxvk_register_d3d9_device: *mut c_void,            // 18
    pub dxvk_get_external_swapchain: *mut c_void,          // 19
    pub dxvk_get_vk_image: *mut c_void,                    // 20
    pub dxvk_copy_rendering_output: *mut c_void,           // 21
    pub dxvk_set_default_output: *mut c_void,              // 22
    pub dxvk_get_texture_hash: *mut c_void,                // 23
    pub dxvk_get_shared_d3d11_texture_handle: *mut c_void, // 24
    pub pick_request_object_picking: *mut c_void,          // 25
    pub pick_highlight_objects: *mut c_void,               // 26
    pub startup: *mut c_void,                              // 27
    pub present: *mut c_void,                              // 28
    pub set_camera_medium_material: *mut c_void,           // 29
    pub get_ui_state: *mut c_void,                         // 30 (stub on 32-bit bridge v2.0.0)
    pub set_ui_state: *mut c_void,                         // 31 (stub on 32-bit bridge v2.0.0)
    pub register_callbacks: Option<PfnRegisterCallbacks>,  // 32 (NULL on 32-bit bridge v2.0.0)
    pub auto_instance_persistent_lights: *mut c_void,      // 33 (stub on 32-bit bridge v2.0.0)
    pub update_light_definition: Option<PfnUpdateLightDefinition>, // 34 (stub on 32-bit bridge v2.0.0)
    pub draw_screen_overlay: *mut c_void,                  // 35
    pub set_game_value: Option<PfnSetGameValue>,           // 36
    pub request_vram_compaction: *mut c_void,              // 37
    pub get_vram_stats: *mut c_void,                       // 38
    pub request_texture_vram_free: *mut c_void,            // 39
    pub get_game_value: Option<PfnGetGameValue>,           // 40
}

const _: () =
    assert!(std::mem::size_of::<RemixApiInterface>() == 41 * std::mem::size_of::<*mut c_void>());
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterface, setup_camera) == 6 * std::mem::size_of::<*mut c_void>()
);
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterface, create_light) == 8 * std::mem::size_of::<*mut c_void>()
);
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterface, set_config_variable)
        == 12 * std::mem::size_of::<*mut c_void>()
);
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterface, set_game_value)
        == 36 * std::mem::size_of::<*mut c_void>()
);
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterface, get_game_value)
        == 40 * std::mem::size_of::<*mut c_void>()
);

impl Default for RemixApiInterface {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

/// Receive space for known extended bridge tables. Only the 41-slot prefix is used.
/// A future bridge with more than 64 slots would need a larger buffer or a sized API.
#[repr(C)]
pub struct RemixApiInterfaceBuffer {
    pub interface: RemixApiInterface,
    reserved: [*mut c_void; 23],
}

impl Default for RemixApiInterfaceBuffer {
    fn default() -> Self {
        Self {
            interface: RemixApiInterface::default(),
            reserved: [std::ptr::null_mut(); 23],
        }
    }
}

const _: () = assert!(
    std::mem::size_of::<RemixApiInterfaceBuffer>() == 64 * std::mem::size_of::<*mut c_void>()
);
const _: () = assert!(
    std::mem::offset_of!(RemixApiInterfaceBuffer, reserved) == std::mem::size_of::<RemixApiInterface>()
);

#[cfg(test)]
mod interface_buffer_tests {
    use super::*;

    #[test]
    fn extended_bridge_table_fits_and_preserves_core_slots() {
        unsafe extern "system" fn fake_set(_: *const c_char, _: *const c_char) -> RemixApiErrorCode {
            0
        }
        unsafe extern "system" fn fake_init(
            _: *const RemixApiInitializeLibraryInfo,
            table: *mut RemixApiInterface,
        ) -> RemixApiErrorCode {
            (*table).set_config_variable = Some(fake_set);
            for slot in 41..46 {
                table.cast::<*mut c_void>().add(slot).write(std::ptr::dangling_mut::<c_void>());
            }
            0
        }
        let mut buffer = RemixApiInterfaceBuffer::default();
        let initialize: PfnInitializeLibrary = fake_init;
        assert_eq!(unsafe { initialize(std::ptr::null(), std::ptr::addr_of_mut!(buffer).cast()) }, 0);
        assert!(buffer.interface.set_config_variable.is_some());
        assert!(buffer.reserved[..5].iter().all(|p| !p.is_null()));
        assert!(buffer.reserved[5..].iter().all(|p| p.is_null()));
    }
}

/// Optional Remix Plus API 1.0.0 named exports probed dynamically via `GetProcAddress`.
#[derive(Clone, Copy, Default)]
pub struct RemixApiExtensions {
    pub create_retained_instance: Option<PfnCreateRetainedInstance>,
    pub create_retained_instances: Option<PfnCreateRetainedInstances>,
    pub update_retained_instances: Option<PfnUpdateRetainedInstances>,
    pub destroy_retained_instances: Option<PfnDestroyRetainedInstances>,
    pub draw_retained_instances: Option<PfnDrawRetainedInstances>,
    pub get_memory_pressure: Option<PfnGetMemoryPressure>,
    pub set_color_grade: Option<PfnSetColorGrade>,
    pub set_color_grade_preset: Option<PfnSetColorGradePreset>,
    pub mix_color_grade_presets: Option<PfnMixColorGradePresets>,
    pub get_color_grade: Option<PfnGetColorGrade>,
    pub save_color_grade_preset: Option<PfnSaveColorGradePreset>,
    pub register_host_setting: Option<PfnRegisterHostSetting>,
    pub register_callbacks: Option<PfnRegisterCallbacks>,
}

impl RemixApiExtensions {
    pub unsafe fn probe(module: HMODULE) -> Self {
        if module.is_null() {
            return Self::default();
        }
        macro_rules! load {
            ($name:literal, $ty:ty) => {
                GetProcAddress(module, concat!($name, "\0").as_ptr())
                    .map(|p| std::mem::transmute::<_, $ty>(p))
            };
        }
        Self {
            create_retained_instance: load!(
                "remixapi_CreateRetainedInstance",
                PfnCreateRetainedInstance
            ),
            create_retained_instances: load!(
                "remixapi_CreateRetainedInstances",
                PfnCreateRetainedInstances
            ),
            update_retained_instances: load!(
                "remixapi_UpdateRetainedInstances",
                PfnUpdateRetainedInstances
            ),
            destroy_retained_instances: load!(
                "remixapi_DestroyRetainedInstances",
                PfnDestroyRetainedInstances
            ),
            draw_retained_instances: load!(
                "remixapi_DrawRetainedInstances",
                PfnDrawRetainedInstances
            ),
            get_memory_pressure: load!("remixapi_GetMemoryPressure", PfnGetMemoryPressure),
            set_color_grade: load!("remixapi_SetColorGrade", PfnSetColorGrade),
            set_color_grade_preset: load!(
                "remixapi_SetColorGradePreset",
                PfnSetColorGradePreset
            ),
            mix_color_grade_presets: load!(
                "remixapi_MixColorGradePresets",
                PfnMixColorGradePresets
            ),
            get_color_grade: load!("remixapi_GetColorGrade", PfnGetColorGrade),
            save_color_grade_preset: load!(
                "remixapi_SaveColorGradePreset",
                PfnSaveColorGradePreset
            ),
            register_host_setting: load!(
                "remixapi_RegisterHostSetting",
                PfnRegisterHostSetting
            ),
            register_callbacks: load!("remixapi_RegisterCallbacks", PfnRegisterCallbacks),
        }
    }

    pub fn has_retained_instances(&self) -> bool {
        self.create_retained_instance.is_some() && self.draw_retained_instances.is_some()
    }

    pub fn has_host_settings(&self) -> bool {
        self.register_host_setting.is_some()
    }

    pub fn has_color_grade(&self) -> bool {
        self.set_color_grade.is_some()
    }
}

/// Real runtime capability flags after probing both `RemixApiInterface` and named exports.
/// Distinguishes genuine IPC implementations from known 32-bit bridge no-op stubs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemixApiCapabilities {
    pub connected: bool,
    pub api_major: u16,
    pub api_minor: u32,
    pub api_patch: u16,
    pub set_config: bool,
    pub set_game_value: bool,
    pub get_game_value: bool,
    pub create_light: bool,
    pub destroy_light: bool,
    pub draw_light_instance: bool,
    /// `false` on the audited 32-bit v2.0.0 bridge (`RVA 0x673D0` is a warning-only no-op stub).
    pub update_light_definition_real: bool,
    pub setup_camera: bool,
    pub camera_cut_ext: bool,
    pub draw_instance: bool,
    pub retained: bool,
    pub host_settings: bool,
    pub color_grade: bool,
    pub color_grade_preset: bool,
    pub mem_pressure: bool,
    pub vram_compaction: bool,
}

impl RemixApiCapabilities {
    pub fn from_probed(
        api: &RemixApiInterface,
        ext: &RemixApiExtensions,
        bridge: RemixBridgeIdentity,
        version: u64,
    ) -> Self {
        let is_known_32bit_stub_bridge = matches!(
            bridge,
            RemixBridgeIdentity::VerifiedV1 | RemixBridgeIdentity::VerifiedV2
        );
        Self {
            connected: api.set_config_variable.is_some(),
            api_major: ((version >> 48) & 0xFFFF) as u16,
            api_minor: ((version >> 16) & 0xFFFF_FFFF) as u32,
            api_patch: (version & 0xFFFF) as u16,
            set_config: api.set_config_variable.is_some(),
            set_game_value: api.set_game_value.is_some(),
            get_game_value: api.get_game_value.is_some(),
            create_light: api.create_light.is_some(),
            destroy_light: api.destroy_light.is_some(),
            draw_light_instance: api.draw_light_instance.is_some(),
            update_light_definition_real: api.update_light_definition.is_some()
                && !is_known_32bit_stub_bridge,
            setup_camera: api.setup_camera.is_some(),
            camera_cut_ext: api.setup_camera.is_some(),
            draw_instance: api.draw_instance.is_some(),
            retained: ext.has_retained_instances(),
            host_settings: ext.has_host_settings(),
            color_grade: ext.has_color_grade(),
            color_grade_preset: ext.set_color_grade_preset.is_some(),
            mem_pressure: ext.get_memory_pressure.is_some(),
            vram_compaction: !api.request_vram_compaction.is_null(),
        }
    }
}
