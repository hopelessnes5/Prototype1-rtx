#![allow(clippy::missing_safety_doc)]

pub mod bridge;
pub mod engine;
pub mod ffi;
pub mod log;
pub mod math;
pub mod overlay;
pub mod policy;
pub mod scopes;
pub mod shaders;
pub mod sync;

use crate::bridge::hooks::{
    active_device, install_hooks, on_frame_begin, uninstall_hooks,
    G_DEVICE,
};
use crate::bridge::render_performance::{FrameRegion, RenderFrameRegion};
use crate::bridge::submission_diagnostics::submission_order;
use crate::engine::identity::resolve_engine_layout;
use crate::engine::main_camera::install_main_renderer_camera;
use crate::engine::lights::install_engine_lights_hook;
use crate::engine::visibility::install_engine_visibility_hooks;
use crate::ffi::d3d9::{
    com_release, com_vtable, succeeded, D3DDEVTYPE, D3DPRESENT_PARAMETERS, DWORD, HRESULT,
    IDirect3D9, IDirect3DDevice9, D3D_SDK_VERSION, S_OK, UINT,
};
use crate::ffi::minhook::{
    MH_Initialize, MH_RemoveHook, MH_ERROR_ALREADY_INITIALIZED, MH_OK,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HINSTANCE, HMODULE, HWND, RECT, TRUE};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleHandleA, GetProcAddress,
};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows_sys::Win32::System::Threading::{CreateThread, Sleep};

type PresentFn = unsafe extern "system" fn(
    *mut IDirect3DDevice9,
    *const RECT,
    *const RECT,
    HWND,
    *const c_void,
) -> HRESULT;

type CreateDeviceFn = unsafe extern "system" fn(
    *mut IDirect3D9,
    UINT,
    D3DDEVTYPE,
    HWND,
    DWORD,
    *mut D3DPRESENT_PARAMETERS,
    *mut *mut IDirect3DDevice9,
) -> HRESULT;

type Direct3DCreate9Fn = unsafe extern "system" fn(UINT) -> *mut IDirect3D9;

static ORIG_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CREATE_DEVICE_TARGETS: crate::sync::SrwLock<Vec<(usize, usize)>> =
    crate::sync::SrwLock::new(Vec::new());
static ENGINE_DEVICE_SLOT: AtomicPtr<*mut IDirect3DDevice9> = AtomicPtr::new(std::ptr::null_mut());
static DEVICE_INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());
static LAST_ENGINE_DEVICE_ATTEMPT: crate::sync::SrwLock<(usize, u32)> =
    crate::sync::SrwLock::new((0, 0));
static ORIG_CREATE_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_D3D_CREATE9: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

unsafe extern "system" fn hooked_create_window(
    ex_style: u32, class: *const u8, title: *const u8, style: u32,
    x: i32, y: i32, width: i32, height: i32, parent: HWND,
    menu: *mut c_void, instance: *mut c_void, param: *mut c_void,
) -> HWND {
    let original = ORIG_CREATE_WINDOW.load(Ordering::Acquire);
    if original.is_null() { return std::ptr::null_mut(); }
    let create: unsafe extern "system" fn(u32, *const u8, *const u8, u32, i32, i32, i32, i32, HWND, *mut c_void, *mut c_void, *mut c_void) -> HWND =
        std::mem::transmute(original);
    // The verified Prototype engine creates its top-level popup at zero size.
    if ex_style == 4 && style == 0x8000_0000 && parent.is_null() && width == 0 && height == 0 {
        let console = windows_sys::Win32::System::Console::GetConsoleWindow();
        if !console.is_null() {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                console, windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE);
            log_msg!("[STARTUP] Console hidden before CreateWindowExA popup\n");
        }
    }
    create(ex_style, class, title, style, x, y, width, height, parent, menu, instance, param)
}

unsafe extern "system" fn hooked_present(
    p_dev: *mut IDirect3DDevice9,
    a: *const RECT,
    b: *const RECT,
    c: HWND,
    d: *const c_void,
) -> HRESULT {
    let orig_ptr = ORIG_PRESENT.load(Ordering::Acquire);
    if !orig_ptr.is_null() {
        let orig: PresentFn = std::mem::transmute(orig_ptr);
        if p_dev == active_device() {
            static FIRST_PRESENT: std::sync::Once = std::sync::Once::new();
            FIRST_PRESENT.call_once(|| log_msg!("[HOOKS] HIT IDirect3DDevice9::Present (active device)\n"));

            static FIRST_GAME_PRESENT: std::sync::Once = std::sync::Once::new();
            FIRST_GAME_PRESENT.call_once(|| {
                // Do not activate the console over the already-rendering game.
                let console = windows_sys::Win32::System::Console::GetConsoleWindow();
                if !console.is_null() {
                    windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                        console, windows_sys::Win32::UI::WindowsAndMessaging::SW_MINIMIZE);
                }
            });
            crate::overlay::input_hook::confine_fullscreen_cursor();
            let _order = submission_order().lock();
            if crate::bridge::hooks::DEVICE_SUSPENDED.load(Ordering::Acquire) {
                return orig(p_dev, a, b, c, d);
            }
            crate::overlay::imgui_menu::render_overlay_on_present(p_dev);
            on_frame_begin(p_dev);
            let _timer = RenderFrameRegion::new(FrameRegion::Present);
            let hr = orig(p_dev, a, b, c, d);
            if hr as u32 == 0x8876_0868 {
                crate::bridge::hooks::DEVICE_SUSPENDED.store(true, Ordering::Release);
                log_msg!("[D3D9] Present reported DEVICELOST; plugin work suspended until Reset\n");
            }
            return hr;
        }
        return orig(p_dev, a, b, c, d);
    }
    S_OK
}

unsafe fn on_device_created(p_dev: *mut IDirect3DDevice9) {
    if p_dev.is_null() || !active_device().is_null() {
        return;
    }
    // Factory and world-render recovery can arrive together. Reentry just leaves the game native.
    let Ok(_install) = DEVICE_INSTALL.try_lock() else { return };
    if !active_device().is_null() {
        return;
    }
    if install_hooks(p_dev) {
        G_DEVICE.store(p_dev, Ordering::Release);
        log_msg!("[PROTO-RTX] Captured real D3D9 Device: {:p}\n", p_dev);
    } else {
        log_msg!("[V22] Device hook installation failed\n");
    }
}

// Called by the native world-render detour before its original call. Device
// initialization uses D3D9 methods, so keep it off the ASI's startup thread.
pub(crate) fn recover_device_on_world_render() {
    if !active_device().is_null() {
        return;
    }
    let cell = ENGINE_DEVICE_SLOT.load(Ordering::Acquire);
    if cell.is_null() {
        return;
    }
    let device = unsafe { crate::ffi::seh::seh_try(|| {
        let device = cell.read_volatile();
        if device.is_null() {
            return None;
        }
        let table = com_vtable(device.cast());
        if table.is_null() {
            return None;
        }
        let executable = [0, 2, 16, 17, 82].into_iter().all(|index| {
            let target = *table.add(index);
            let mut info = std::mem::zeroed::<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION>();
            use windows_sys::Win32::System::Memory::*;
            !target.is_null()
                && VirtualQuery(target, &mut info, std::mem::size_of_val(&info)) != 0
                && info.State == MEM_COMMIT
                && info.Protect & PAGE_GUARD == 0
                && matches!(info.Protect & 0xff, PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)
        });
        executable.then_some(device)
    }) };
    let Ok(Some(device)) = device else { return };
    {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        let now = unsafe { GetTickCount() };
        let mut last = LAST_ENGINE_DEVICE_ATTEMPT.write();
        if last.0 == device as usize && now.wrapping_sub(last.1) < 1000 {
            return;
        }
        *last = (device as usize, now);
    }
    log_msg!("[HOOKS] RECOVER device {:p} from engine slot on world render\n", device);
    unsafe { on_device_created(device) };
}

unsafe extern "system" fn hooked_create_device(
    p_d3d: *mut IDirect3D9,
    adapter: UINT,
    device_type: D3DDEVTYPE,
    h_focus_window: HWND,
    behavior_flags: DWORD,
    p_presentation_parameters: *mut D3DPRESENT_PARAMETERS,
    pp_returned_device_interface: *mut *mut IDirect3DDevice9,
) -> HRESULT {
    let target = *com_vtable(p_d3d.cast()).add(16) as usize;
    let trampoline = CREATE_DEVICE_TARGETS.read().iter()
        .find_map(|&(address, original)| (address == target).then_some(original));
    let Some(trampoline) = trampoline else {
        log_msg!("[HOOKS] FAIL CreateDevice: no trampoline for target {:#X}\n", target);
        return 0x8876_086C_u32 as HRESULT; // D3DERR_INVALIDCALL
    };
    let orig: CreateDeviceFn = std::mem::transmute(trampoline);
    log_msg!("[HOOKS] HIT IDirect3D9::CreateDevice at {:#X}\n", target);
    let hr = orig(
        p_d3d,
        adapter,
        device_type,
        h_focus_window,
        behavior_flags,
        p_presentation_parameters,
        pp_returned_device_interface,
    );
    if !succeeded(hr) {
        log_msg!("[HOOKS] CreateDevice at {:#X} returned HRESULT {:#010X}\n", target, hr as u32);
    }
    if succeeded(hr)
        && !pp_returned_device_interface.is_null()
        && !(*pp_returned_device_interface).is_null()
    {
        on_device_created(*pp_returned_device_interface);
    }
    hr
}

unsafe extern "system" fn hooked_direct3d_create9(sdk_version: UINT) -> *mut IDirect3D9 {
    static FIRST_FACTORY: std::sync::Once = std::sync::Once::new();
    FIRST_FACTORY.call_once(|| log_msg!("[HOOKS] HIT Direct3DCreate9({})\n", sdk_version));
    let orig: Direct3DCreate9Fn = std::mem::transmute(ORIG_D3D_CREATE9.load(Ordering::Acquire));
    let p_d3d = orig(sdk_version);
    if !p_d3d.is_null() {
        install_create_device_hook(p_d3d);
    }
    p_d3d
}

unsafe fn install_d3d_hook(
    name: &str,
    target: *mut c_void,
    detour: *mut c_void,
    original: &AtomicPtr<c_void>,
) {
    let mut trampoline = std::ptr::null_mut();
    let created = crate::ffi::minhook::create_tracked(name, target, detour, &mut trampoline);
    if created != MH_OK {
        log_msg!("[HOOKS] FAIL {} at {:p}: MH_CreateHook={}\n", name, target, created);
        return;
    }
    original.store(trampoline, Ordering::Release);
    let enabled = crate::ffi::minhook::enable_tracked(name, target);
    if enabled == MH_OK {
        log_msg!("[HOOKS] OK   {} at {:p}\n", name, target);
    } else {
        MH_RemoveHook(target);
        original.store(std::ptr::null_mut(), Ordering::Release);
        log_msg!("[HOOKS] FAIL {} at {:p}: MH_EnableHook={}\n", name, target, enabled);
    }
}

unsafe fn install_create_device_hook(d3d: *mut IDirect3D9) {
    let name = "IDirect3D9::CreateDevice";
    let target = *com_vtable(d3d.cast()).add(16);
    let mut targets = CREATE_DEVICE_TARGETS.write();
    if targets.iter().any(|&(address, _)| address == target as usize) {
        return;
    }
    let mut original = std::ptr::null_mut();
    if crate::ffi::minhook::create_tracked(name, target, hooked_create_device as *mut c_void, &mut original) != MH_OK {
        return;
    }
    // Publish the trampoline before enabling and keep it keyed by the COM slot target.
    targets.push((target as usize, original as usize));
    if crate::ffi::minhook::enable_tracked(name, target) != MH_OK {
        MH_RemoveHook(target);
        targets.pop();
        return;
    }
    log_msg!("[HOOKS] OK   {} at {:p}\n", name, target);
}

fn report_engine_hook(name: &str, installed: Option<bool>) {
    let status = match installed {
        Some(true) => "OK",
        Some(false) => "FAIL",
        None => "SKIP (signatures unresolved)",
    };
    log_msg!("[HOOKS] {} - {}\n", status, name);
}

unsafe fn install_d3d_bootstrap(h_d3d9: HMODULE) {
    log_msg!("[PROTO-RTX] Found d3d9.dll at {:p}\n", h_d3d9);

    if let Some(p_create9_fn) = GetProcAddress(h_d3d9, b"Direct3DCreate9\0".as_ptr()) {
        let p_create9 = p_create9_fn as *mut c_void;
        install_d3d_hook(
            "Direct3DCreate9",
            p_create9,
            hooked_direct3d_create9 as *mut c_void,
            &ORIG_D3D_CREATE9,
        );

        // Pre-hook IDirect3D9::CreateDevice in the vtable.
        let original = ORIG_D3D_CREATE9.load(Ordering::Acquire);
        let fn_create9: Direct3DCreate9Fn = std::mem::transmute(
            if original.is_null() { p_create9 } else { original }
        );
        let p_temp_d3d = fn_create9(D3D_SDK_VERSION);
        if !p_temp_d3d.is_null() {
            install_create_device_hook(p_temp_d3d);
            com_release(p_temp_d3d);
        } else {
            log_msg!("[HOOKS] SKIP IDirect3D9::CreateDevice: Direct3DCreate9 returned null\n");
        }
    } else {
        log_msg!("[HOOKS] FAIL Direct3DCreate9: export not found\n");
    }
}

unsafe extern "system" fn init_hook_thread(_: *mut c_void) -> DWORD {
    if let Err(err) = crate::log::open_hook_console() {
        log_msg!("[PROTO-RTX] Could not open the hook console: {}\n", err);
    }
    log_msg!("[PROTO-RTX] Background initialization thread started.\n");

    let initialize_status = MH_Initialize();
    if initialize_status != MH_OK && initialize_status != MH_ERROR_ALREADY_INITIALIZED {
        log_msg!(
            "[V22] MinHook initialization failed: {}\n",
            initialize_status
        );
        return 1;
    }

    let user32 = GetModuleHandleA(b"user32.dll\0".as_ptr());
    if !user32.is_null() {
        if let Some(target) = GetProcAddress(user32, b"CreateWindowExA\0".as_ptr()) {
            install_d3d_hook("CreateWindowExA", target as *mut c_void,
                hooked_create_window as *mut c_void, &ORIG_CREATE_WINDOW);
        }
    }

    // Arm the device hooks as soon as d3d9 is mapped, before waiting for or scanning the engine.
    let mut h_d3d9: HMODULE = std::ptr::null_mut();
    for _ in 0..1000 {
        h_d3d9 = GetModuleHandleA(b"d3d9.dll\0".as_ptr());
        if !h_d3d9.is_null() {
            install_d3d_bootstrap(h_d3d9);
            break;
        }
        Sleep(1);
    }
    if h_d3d9.is_null() {
        log_msg!("[HOOKS] SKIP Direct3D bootstrap: d3d9.dll not mapped during startup\n");
    }

    let mut h_engine: HMODULE = std::ptr::null_mut();
    for _ in 0..200 {
        h_engine = GetModuleHandleA(b"prototypeenginef.dll\0".as_ptr());
        if !h_engine.is_null() {
            break;
        }
        Sleep(25);
    }

    if !h_engine.is_null() {
        log_msg!(
            "[PROTO-RTX] Found prototypeenginef.dll at {:p}\n",
            h_engine
        );
        let layout = resolve_engine_layout(h_engine);
        if let Some(rva) = layout.d3d_device_slot_rva {
            ENGINE_DEVICE_SLOT.store(
                (h_engine as *mut u8).add(rva).cast(),
                Ordering::Release,
            );
        }
        report_engine_hook("Engine camera", layout.camera_rva
            .map(|rva| install_main_renderer_camera(h_engine, rva)));
        report_engine_hook("Engine visibility", layout.visibility.as_ref()
            .map(|visibility| install_engine_visibility_hooks(h_engine, visibility)));
        report_engine_hook("Engine frame lights", layout.collect_frame_lights_rva
            .map(|rva| install_engine_lights_hook(h_engine, rva)));
    } else {
        log_msg!("[PROTO-RTX] ERROR: prototypeenginef.dll not found!\n");
    }


    0
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    h_inst: HINSTANCE,
    reason: DWORD,
    reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        DisableThreadLibraryCalls(h_inst);
        log_msg!("[PROTO-RTX] DLL attached.\n");
        let thread = CreateThread(
            std::ptr::null(),
            0,
            Some(init_hook_thread),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        );
        if !thread.is_null() {
            CloseHandle(thread);
        }
    } else if reason == DLL_PROCESS_DETACH {
        // COM/runtime teardown order is undefined at process termination.
        // Explicit unloading still restores hooks and releases owned resources.
        if reserved.is_null() {
            uninstall_hooks();
        }
        log_msg!("[PROTO-RTX] DLL detached.\n");
    }
    TRUE
}

#[cfg(test)]
mod startup_hook_tests {
    use super::*;

    unsafe extern "system" fn factory_a(
        _: *mut IDirect3D9, adapter: UINT, _: D3DDEVTYPE, _: HWND, _: DWORD,
        _: *mut D3DPRESENT_PARAMETERS, _: *mut *mut IDirect3DDevice9,
    ) -> HRESULT {
        -100 - std::hint::black_box(adapter) as HRESULT
    }

    unsafe extern "system" fn factory_b(
        _: *mut IDirect3D9, adapter: UINT, _: D3DDEVTYPE, _: HWND, _: DWORD,
        _: *mut D3DPRESENT_PARAMETERS, _: *mut *mut IDirect3DDevice9,
    ) -> HRESULT {
        -200 - std::hint::black_box(adapter) as HRESULT
    }

    #[test]
    fn separate_factory_targets_call_their_own_trampolines() {
        unsafe {
            assert_eq!(MH_Initialize(), MH_OK);
            for (function, expected) in [
                (factory_a as CreateDeviceFn, -103),
                (factory_b as CreateDeviceFn, -203),
                (factory_a as CreateDeviceFn, -103),
            ] {
                let mut table = [std::ptr::null_mut(); 17];
                table[16] = function as *mut c_void;
                let mut object = table.as_mut_ptr();
                let factory = (&mut object as *mut *mut *mut c_void).cast::<IDirect3D9>();
                install_create_device_hook(factory);
                let f: CreateDeviceFn = std::mem::transmute(std::hint::black_box(table[16]));
                assert_eq!(f(factory, 3, 1, std::ptr::null_mut(), 0,
                    std::ptr::null_mut(), std::ptr::null_mut()), expected);
            }
            assert_eq!(CREATE_DEVICE_TARGETS.read().len(), 2);
            assert_eq!(crate::ffi::minhook::MH_Uninitialize(), MH_OK);
            CREATE_DEVICE_TARGETS.write().clear();
        }
    }
}
