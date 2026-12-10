use crate::log_msg;
use crate::policy::sky_reader_protocol::{
    can_start_sky_reader, SkyReaderSnapshot, SkyReaderState, SKY_READER_LIFETIME_SUFFIX,
    SKY_READER_MAGIC, SKY_READER_STOP,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

struct SkyClientState {
    mapping: HANDLE,
    child: HANDLE,
    shared: *mut SkyReaderState,
    last_start: Option<u32>,
}

unsafe impl Send for SkyClientState {}

impl SkyClientState {
    const fn new() -> Self {
        Self {
            mapping: std::ptr::null_mut(),
            child: std::ptr::null_mut(),
            shared: std::ptr::null_mut(),
            last_start: None,
        }
    }
}

static STATE: Mutex<SkyClientState> = Mutex::new(SkyClientState::new());
static STOPPED: AtomicBool = AtomicBool::new(false);

fn heartbeat_tick(now: u32) -> i32 {
    if now as i32 == SKY_READER_STOP {
        now.wrapping_sub(1) as i32
    } else {
        now as i32
    }
}

unsafe fn release_resources(state: &mut SkyClientState) {
    if !state.child.is_null() {
        CloseHandle(state.child);
        state.child = std::ptr::null_mut();
    }
    if !state.shared.is_null() {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
            Value: state.shared.cast(),
        });
        state.shared = std::ptr::null_mut();
    }
    if !state.mapping.is_null() {
        CloseHandle(state.mapping);
        state.mapping = std::ptr::null_mut();
    }
}

pub(crate) fn shutdown_sky_reader() {
    STOPPED.store(true, Ordering::SeqCst);
    // Explicit DLL unload runs under the loader lock. An in-flight read releases
    // its own resources after dropping the guard if it races this try_lock.
    let Ok(mut state) = STATE.try_lock() else {
        return;
    };
    unsafe {
        if !state.shared.is_null() {
            (*state.shared).client_tick.store(SKY_READER_STOP, Ordering::SeqCst);
        }
        release_resources(&mut state);
    }
}

unsafe fn start(state: &mut SkyClientState) -> bool {
    if !state.child.is_null() && WaitForSingleObject(state.child, 0) == WAIT_TIMEOUT {
        return true;
    }
    release_resources(state);
    let now = GetTickCount();
    if !can_start_sky_reader(state.last_start, now) {
        return false;
    }
    state.last_start = Some(now);

    let mut executable = vec![0u16; 32768];
    let length = GetModuleFileNameW(
        std::ptr::null_mut(),
        executable.as_mut_ptr(),
        executable.len() as u32,
    ) as usize;
    if length == 0 || length >= executable.len() {
        return false;
    }
    let exe_str = String::from_utf16_lossy(&executable[..length]);
    let Some(slash) = exe_str.rfind(['\\', '/']) else {
        return false;
    };
    let helper = format!("{}prototype_sky_reader.exe", &exe_str[..=slash]);
    let helper_wide: Vec<u16> = helper.encode_utf16().chain(std::iter::once(0)).collect();

    let pid = GetCurrentProcessId();
    let map_name = format!("Local\\PrototypeRtxSun_{pid}_{now}{SKY_READER_LIFETIME_SUFFIX}");
    let map_name_wide: Vec<u16> = map_name.encode_utf16().chain(std::iter::once(0)).collect();

    state.mapping = CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        std::ptr::null(),
        PAGE_READWRITE,
        0,
        std::mem::size_of::<SkyReaderState>() as u32,
        map_name_wide.as_ptr(),
    );
    if state.mapping.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
        return false;
    }
    let view = MapViewOfFile(
        state.mapping,
        FILE_MAP_READ | FILE_MAP_WRITE,
        0,
        0,
        std::mem::size_of::<SkyReaderState>(),
    );
    if view.Value.is_null() {
        return false;
    }
    state.shared = view.Value as *mut SkyReaderState;
    std::ptr::write_bytes(state.shared, 0, 1);
    (*state.shared).magic = SKY_READER_MAGIC;
    (*state.shared).client_tick.store(heartbeat_tick(now), Ordering::SeqCst);
    (*state.shared).sky_mode = -1;

    let command = format!("\"{}\" {} \"{}\"", helper, pid, map_name);
    let mut command_wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let mut startup: STARTUPINFOW = std::mem::zeroed();
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.dwFlags = STARTF_USESHOWWINDOW;
    startup.wShowWindow = SW_HIDE as u16;
    let mut process: PROCESS_INFORMATION = std::mem::zeroed();

    if CreateProcessW(
        helper_wide.as_ptr(),
        command_wide.as_mut_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        CREATE_NO_WINDOW,
        std::ptr::null(),
        std::ptr::null(),
        &startup,
        &mut process,
    ) == 0
    {
        log_msg!(
            "[V19-SUN] Sky reader unavailable error={}; will retry\n",
            GetLastError()
        );
        return false;
    }
    CloseHandle(process.hThread);
    state.child = process.hProcess;
    log_msg!(
        "[V19-SUN] Read-only sky reader started pid={}\n",
        process.dwProcessId
    );
    true
}

pub fn read_remix_sky_mode(result: &mut SkyReaderSnapshot) -> bool {
    if STOPPED.load(Ordering::SeqCst) {
        return false;
    }
    let read = {
        let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
        !STOPPED.load(Ordering::SeqCst) && unsafe { read_snapshot(&mut state, result) }
    };
    if STOPPED.load(Ordering::SeqCst) {
        shutdown_sky_reader();
        return false;
    }
    read
}

unsafe fn read_snapshot(state: &mut SkyClientState, result: &mut SkyReaderSnapshot) -> bool {
    unsafe {
        if !start(state) || state.shared.is_null() {
            return false;
        }
        let shared = &*state.shared;
        shared
            .client_tick
            .store(heartbeat_tick(GetTickCount()), Ordering::SeqCst);
        for _ in 0..3 {
            let sequence = shared.sequence.load(Ordering::SeqCst);
            if (sequence & 1) != 0 {
                continue;
            }
            result.magic = std::ptr::read_volatile(&shared.magic);
            result.tick = std::ptr::read_volatile(&shared.tick);
            result.status = std::ptr::read_volatile(&shared.status);
            result.sky_mode = std::ptr::read_volatile(&shared.sky_mode);
            result.server_pid = std::ptr::read_volatile(&shared.server_pid);
            if sequence == shared.sequence.load(Ordering::SeqCst) {
                return result.magic == SKY_READER_MAGIC
                    && GetTickCount().wrapping_sub(result.tick) <= 1500;
            }
        }
        false
    }
}
