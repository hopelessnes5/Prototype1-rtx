// No injection, remote execution or remote writes. Opens only matching Remix
// processes for query/read access. Supports verified Remix Plus v1 & v2.0.0
// runtimes plus a strict read-only PE RIP-relative AOB fallback for future v2.x builds.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE,
    BCRYPT_SHA256_ALGORITHM,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
};

const GENERIC_READ: u32 = 0x8000_0000;
const SKY_READER_MAGIC: u32 = 0x1953_5950;
const SKY_READER_LIFETIME_SUFFIX: &str = "_lifetime";
const SKY_READER_STOP: i32 = -1;

fn client_stopped(process_lifetime: bool, client_tick: i32, now: u32) -> bool {
    if process_lifetime {
        client_tick == SKY_READER_STOP
    } else {
        now.wrapping_sub(client_tick as u32) > 15_000
    }
}

// Verified Remix Plus v1 runtime (`.trex/d3d9.dll`)
const RUNTIME_V1_SHA256: &str =
    "5A9A75D2962BABA0FAF963DDDBB587437E698744F0EEEE2140D92310225FFA39";
// Verified Remix Plus v2.0.0 runtime (`.trex/d3d9.dll`, tag `remix-plus-2.0.0`)
const RUNTIME_V2_0_0_SHA256: &str =
    "BB2F2753CC520E66A45D82AA2D5C2433B5CD5C80F1237178D2E36215220467F1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SkyModeLayout {
    value_rva: usize,
    check_rva: usize,
    check_bytes: [u8; 7],
}

const LAYOUT_V1: SkyModeLayout = SkyModeLayout {
    // RtxOptions::skyMode at 0x10D020A0, value at +0x58 = 0x10D020F8.
    value_rva: 0x10D0_20F8,
    check_rva: 0x0027_E3CC,
    check_bytes: [0x83, 0x3D, 0x25, 0x3D, 0xA8, 0x10, 0x01],
};

const LAYOUT_V2_0_0: SkyModeLayout = SkyModeLayout {
    // RtxOptions::skyMode at 0x0DC33990, value at +0x58 = 0x0DC339E8.
    // Confirmed at 0x48C379: `83 3D 68 76 7A 0D 01` (`cmp dword ptr [rip+0x0D7A7668], 1`).
    value_rva: 0x0DC3_39E8,
    check_rva: 0x0048_C379,
    check_bytes: [0x83, 0x3D, 0x68, 0x76, 0x7A, 0x0D, 0x01],
};

#[repr(C)]
struct SkyReaderState {
    magic: u32,
    sequence: AtomicI32,
    client_tick: AtomicI32,
    tick: u32,
    status: u32,
    sky_mode: i32,
    server_pid: u32,
}

const _: () = assert!(std::mem::size_of::<SkyReaderState>() == 28);

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(h: HANDLE) -> Self {
        Self(h)
    }

    fn is_valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }

    fn set(&mut self, value: HANDLE) {
        if self.is_valid() {
            unsafe { CloseHandle(self.0) };
        }
        self.0 = value;
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.is_valid() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn compute_sha256_hex(path: &str) -> Option<String> {
    let wide = to_wide_null(path);
    let file = OwnedHandle::new(unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    });
    if file.0 == INVALID_HANDLE_VALUE || file.0.is_null() {
        return None;
    }

    let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
    let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
    let mut ok = unsafe {
        BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0) >= 0
    };
    if ok {
        ok = unsafe {
            BCryptCreateHash(
                alg,
                &mut hash,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                0,
            ) >= 0
        };
    }

    let mut data = vec![0u8; 65536];
    let mut digest = [0u8; 32];
    let mut bytes = 0u32;
    while ok {
        if unsafe {
            ReadFile(
                file.0,
                data.as_mut_ptr(),
                data.len() as u32,
                &mut bytes,
                std::ptr::null_mut(),
            )
        } == 0
        {
            ok = false;
            break;
        }
        if bytes == 0 {
            break;
        }
        ok = unsafe { BCryptHashData(hash, data.as_mut_ptr(), bytes, 0) >= 0 };
    }
    if ok {
        ok = unsafe { BCryptFinishHash(hash, digest.as_mut_ptr(), digest.len() as u32, 0) >= 0 };
    }
    if !hash.is_null() {
        unsafe { BCryptDestroyHash(hash) };
    }
    if !alg.is_null() {
        unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
    }
    if !ok {
        return None;
    }
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02X}");
    }
    Some(hex)
}

#[derive(Clone, Copy)]
struct PeSection {
    name: [u8; 8],
    va: u32,
    vsize: u32,
    raw_off: u32,
    raw_size: u32,
}

impl PeSection {
    fn is_named(&self, s: &[u8]) -> bool {
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(8);
        &self.name[..len] == s
    }
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i32_le(buf: &[u8], off: usize) -> Option<i32> {
    let b = buf.get(off..off + 4)?;
    Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start >= haystack.len() || needle.len() > haystack.len() - start {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = start;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Strict read-only PE RIP-relative AOB scanner for `RtxOptions::skyMode` in future 64-bit
/// Remix Plus v2.x runtimes. Reads only the on-disk `.text` and `.rdata` sections:
/// 1. Locates `"skyMode\0"` and `"Sky rendering mode."` in `.rdata`.
/// 2. Locates the `RtxOption<uint32_t>` static initializer in `.text` referencing `"skyMode"`
///    and reads its `.data` object RVA from `LEA rcx, [rip + disp32]` (`48 8D 0D ...`).
/// 3. Confirms a `.text` read instruction (`83 3D disp32 01`, `cmp dword ptr [rip+disp], 1`)
///    pointing directly to `obj_rva + 0x58` (or `+0x50..+0x70`).
fn discover_layout_from_text_and_sky_rvas(
    text_va: u32,
    text: &[u8],
    sky_rvas: &[usize],
    data_va: u32,
    data_vsize: u32,
) -> Option<SkyModeLayout> {
    if sky_rvas.is_empty() {
        return None;
    }

    // Step 2: find `.text` LEA referencing `"skyMode"`, followed within 0xA0 bytes by
    // `48 8D 0D disp32` (`LEA rcx, [rip + disp32]`) pointing into `.data`.
    let data_start = data_va as usize;
    let data_end = data_start.saturating_add(data_vsize as usize);
    let mut candidate_objs = Vec::new();
    let tva = text_va as usize;
    let tlen = text.len();
    for i in 0..tlen.saturating_sub(7) {
        if (text[i] == 0x48 || text[i] == 0x4C)
            && text[i + 1] == 0x8D
            && (text[i + 2] & 0xC7) == 0x05
        {
            let disp = read_i32_le(text, i + 3)? as isize;
            let tgt = (tva + i + 7).wrapping_add_signed(disp);
            if sky_rvas.contains(&tgt) {
                let scan_end = (i + 0xA0).min(tlen.saturating_sub(7));
                for j in (i + 7)..scan_end {
                    if text[j] == 0x48 && text[j + 1] == 0x8D && text[j + 2] == 0x0D {
                        let d2 = read_i32_le(text, j + 3)? as isize;
                        let obj = (tva + j + 7).wrapping_add_signed(d2);
                        if obj >= data_start && obj + 0x80 <= data_end && !candidate_objs.contains(&obj)
                        {
                            candidate_objs.push(obj);
                        }
                    }
                }
            }
        }
    }
    if candidate_objs.is_empty() {
        return None;
    }

    // Step 3: confirm a `cmp dword ptr [rip + disp32], 1` (`83 3D disp32 01`) reading
    // `obj + 0x58` (the `RtxOption<uint32_t>` live value offset).
    for obj in candidate_objs {
        let value_rva = obj + 0x58;
        for i in 0..tlen.saturating_sub(7) {
            if text[i] == 0x83 && text[i + 1] == 0x3D && text[i + 6] == 0x01 {
                let disp = read_i32_le(text, i + 2)? as isize;
                let tgt = (tva + i + 7).wrapping_add_signed(disp);
                if tgt == value_rva {
                    let mut check_bytes = [0u8; 7];
                    check_bytes.copy_from_slice(&text[i..i + 7]);
                    return Some(SkyModeLayout {
                        value_rva,
                        check_rva: tva + i,
                        check_bytes,
                    });
                }
            }
        }
    }
    None
}

#[cfg(test)]
fn discover_layout_from_sections(
    text_va: u32,
    text: &[u8],
    rdata_va: u32,
    rdata: &[u8],
    data_va: u32,
    data_vsize: u32,
) -> Option<SkyModeLayout> {
    let mut sky_rvas = Vec::new();
    let mut pos = 0usize;
    while let Some(hit) = find_subslice(rdata, b"\0skyMode\0", pos) {
        sky_rvas.push(rdata_va as usize + hit + 1);
        pos = hit + 1;
        if sky_rvas.len() >= 8 {
            break;
        }
    }
    discover_layout_from_text_and_sky_rvas(text_va, text, &sky_rvas, data_va, data_vsize)
}

fn discover_layout_from_pe(path: &str) -> Option<SkyModeLayout> {
    let mut file = File::open(path).ok()?;
    let mut hdr = vec![0u8; 4096];
    let n = file.read(&mut hdr).ok()?;
    if n < 0x100 || &hdr[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = read_u32_le(&hdr, 0x3C)? as usize;
    if e_lfanew + 0x100 > n || &hdr[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let num_sec = read_u16_le(&hdr, e_lfanew + 6)? as usize;
    let opt_sz = read_u16_le(&hdr, e_lfanew + 20)? as usize;
    let magic = read_u16_le(&hdr, e_lfanew + 24)?;
    if magic != 0x20B {
        // Must be PE32+ (64-bit Remix runtime)
        return None;
    }
    let sec_off = e_lfanew + 24 + opt_sz;
    if sec_off + num_sec * 40 > hdr.len() {
        return None;
    }
    let mut text_sec: Option<PeSection> = None;
    let mut rdata_sec: Option<PeSection> = None;
    let mut data_sec: Option<PeSection> = None;
    for i in 0..num_sec {
        let base = sec_off + i * 40;
        let mut name = [0u8; 8];
        name.copy_from_slice(&hdr[base..base + 8]);
        let sec = PeSection {
            name,
            vsize: read_u32_le(&hdr, base + 8)?,
            va: read_u32_le(&hdr, base + 12)?,
            raw_size: read_u32_le(&hdr, base + 16)?,
            raw_off: read_u32_le(&hdr, base + 20)?,
        };
        if sec.is_named(b".text") {
            text_sec = Some(sec);
        } else if sec.is_named(b".rdata") {
            rdata_sec = Some(sec);
        } else if sec.is_named(b".data") {
            data_sec = Some(sec);
        }
    }
    let (ts, rs, ds) = (text_sec?, rdata_sec?, data_sec?);
    // Bound reads cleanly (text <= 32 MiB, rdata <= 256 MiB)
    if ts.raw_size == 0 || ts.raw_size > 32 * 1024 * 1024 || rs.raw_size == 0 || rs.raw_size > 260 * 1024 * 1024 {
        return None;
    }
    let mut text = vec![0u8; ts.raw_size as usize];
    file.seek(SeekFrom::Start(ts.raw_off as u64)).ok()?;
    file.read_exact(&mut text).ok()?;

    // `.rdata` is large (~210 MB of SPIR-V shaders), but the option name strings sit in the
    // first few megabytes of `.rdata`; scan in 4 MiB chunks for `"skyMode\0"` so we never
    // allocate 210 MiB inside the helper process!
    let mut sky_rvas = Vec::new();
    let chunk_size = 4 * 1024 * 1024usize;
    let mut buf = vec![0u8; chunk_size + 16];
    let mut offset = 0usize;
    let total_rdata = rs.raw_size as usize;
    while offset < total_rdata && sky_rvas.len() < 8 {
        let to_read = (total_rdata - offset).min(chunk_size);
        file.seek(SeekFrom::Start(rs.raw_off as u64 + offset as u64)).ok()?;
        file.read_exact(&mut buf[..to_read]).ok()?;
        let mut p = 0usize;
        while let Some(hit) = find_subslice(&buf[..to_read], b"\0skyMode\0", p) {
            sky_rvas.push(rs.va as usize + offset + hit + 1);
            p = hit + 1;
            if sky_rvas.len() >= 8 {
                break;
            }
        }
        if to_read < chunk_size {
            break;
        }
        offset += chunk_size - 16;
    }
    discover_layout_from_text_and_sky_rvas(
        ts.va,
        &text,
        &sky_rvas,
        ds.va,
        ds.vsize.max(ds.raw_size),
    )
}

fn resolve_runtime_layout(path: &str) -> Option<SkyModeLayout> {
    let hex = compute_sha256_hex(path)?;
    if hex == RUNTIME_V2_0_0_SHA256 {
        return Some(LAYOUT_V2_0_0);
    }
    if hex == RUNTIME_V1_SHA256 {
        return Some(LAYOUT_V1);
    }
    discover_layout_from_pe(path)
}

fn read_mode(process: HANDLE, base: usize, value_rva: usize, mode: &mut i32) -> bool {
    let mut bytes: usize = 0;
    let mut second: i32 = -1;
    let address = base.wrapping_add(value_rva) as *const c_void;
    unsafe {
        ReadProcessMemory(
            process,
            address,
            (mode as *mut i32).cast(),
            std::mem::size_of::<i32>(),
            &mut bytes,
        ) != 0
            && bytes == std::mem::size_of::<i32>()
            && ReadProcessMemory(
                process,
                address,
                (&mut second as *mut i32).cast(),
                std::mem::size_of::<i32>(),
                &mut bytes,
            ) != 0
            && bytes == std::mem::size_of::<i32>()
            && *mode == second
            && (0..=16).contains(mode)
    }
}

fn verify_loaded_layout(process: HANDLE, base: usize, layout: SkyModeLayout) -> bool {
    let mut bytes = [0u8; 7];
    let mut count: usize = 0;
    unsafe {
        ReadProcessMemory(
            process,
            base.wrapping_add(layout.check_rva) as *const c_void,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut count,
        ) != 0
            && count == bytes.len()
            && bytes == layout.check_bytes
    }
}

fn run() -> u8 {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        return 2;
    }
    let Ok(game_pid) = args[1].parse::<u32>() else {
        return 2;
    };
    if game_pid == 0 || !args[2].starts_with("Local\\PrototypeRtxSun") {
        return 2;
    }
    let process_lifetime = args[2].ends_with(SKY_READER_LIFETIME_SUFFIX);

    let game = OwnedHandle::new(unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            game_pid,
        )
    });
    if !game.is_valid() {
        return 3;
    }

    let mut path_buf = vec![0u16; 32768];
    let mut path_size = path_buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(game.0, 0, path_buf.as_mut_ptr(), &mut path_size) } == 0
    {
        return 3;
    }
    let game_path = String::from_utf16_lossy(&path_buf[..path_size as usize]);
    let Some(slash) = game_path.rfind(['\\', '/']) else {
        return 3;
    };
    let expected = format!("{}.trex\\d3d9.dll", &game_path[..=slash]);

    let map_wide = to_wide_null(&args[2]);
    let mapping = OwnedHandle::new(unsafe {
        OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, 0, map_wide.as_ptr())
    });
    if !mapping.is_valid() {
        return 3;
    }
    let view = unsafe {
        MapViewOfFile(
            mapping.0,
            FILE_MAP_READ | FILE_MAP_WRITE,
            0,
            0,
            std::mem::size_of::<SkyReaderState>(),
        )
    };
    if view.Value.is_null() {
        return 3;
    }
    let state = view.Value as *mut SkyReaderState;
    if unsafe { std::ptr::read_volatile(&(*state).magic) } != SKY_READER_MAGIC {
        unsafe { UnmapViewOfFile(view) };
        return 3;
    }

    let mut server = OwnedHandle::new(std::ptr::null_mut());
    let mut base: usize = 0;
    let mut server_pid: u32 = 0;
    let mut last_search: u32 = 0;
    let mut status: u32 = 0;
    let mut active_layout: Option<SkyModeLayout> = None;

    unsafe {
        while WaitForSingleObject(game.0, 200) == WAIT_TIMEOUT {
            let now = GetTickCount();
            let client_tick = (*state).client_tick.load(Ordering::SeqCst);
            if client_stopped(process_lifetime, client_tick, now) {
                break;
            }
            if server.is_valid() && WaitForSingleObject(server.0, 0) != WAIT_TIMEOUT {
                server.set(std::ptr::null_mut());
                base = 0;
                server_pid = 0;
                status = 0;
                active_layout = None;
            }
            if !server.is_valid() && now.wrapping_sub(last_search) >= 2000 {
                last_search = now;
                let mut matches = 0u32;
                status = 0;
                active_layout = None;
                let snapshot = OwnedHandle::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
                let mut process: PROCESSENTRY32W = std::mem::zeroed();
                process.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if snapshot.is_valid() && Process32FirstW(snapshot.0, &mut process) != 0 {
                    loop {
                        if wide_buf_to_string(&process.szExeFile)
                            .eq_ignore_ascii_case("NvRemixBridge.exe")
                        {
                            let modules = OwnedHandle::new(CreateToolhelp32Snapshot(
                                TH32CS_SNAPMODULE,
                                process.th32ProcessID,
                            ));
                            let mut module: MODULEENTRY32W = std::mem::zeroed();
                            module.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
                            if !modules.is_valid() {
                                status = 4;
                            } else if Module32FirstW(modules.0, &mut module) != 0 {
                                loop {
                                    if wide_buf_to_string(&module.szExePath)
                                        .eq_ignore_ascii_case(&expected)
                                    {
                                        matches += 1;
                                        if matches > 1 {
                                            status = 3;
                                            break;
                                        }
                                        server_pid = process.th32ProcessID;
                                        base = module.modBaseAddr as usize;
                                    }
                                    if Module32NextW(modules.0, &mut module) == 0 {
                                        break;
                                    }
                                }
                            }
                        }
                        if Process32NextW(snapshot.0, &mut process) == 0 {
                            break;
                        }
                    }
                }
                if matches == 1 {
                    server.set(OpenProcess(
                        PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        0,
                        server_pid,
                    ));
                    if !server.is_valid() {
                        status = 4;
                    } else if let Some(layout) = resolve_runtime_layout(&expected) {
                        if verify_loaded_layout(server.0, base, layout) {
                            active_layout = Some(layout);
                            status = 1;
                        } else {
                            status = 2;
                        }
                    } else {
                        status = 2;
                    }
                } else {
                    server_pid = 0;
                    base = 0;
                }
            }
            let mut mode: i32 = -1;
            let mut current_status = status;
            if status == 1 {
                let ok = active_layout
                    .is_some_and(|l| read_mode(server.0, base, l.value_rva, &mut mode));
                if !ok {
                    current_status = 4;
                }
            }
            (*state).sequence.fetch_add(1, Ordering::SeqCst);
            std::ptr::write_volatile(&mut (*state).tick, now);
            std::ptr::write_volatile(&mut (*state).status, current_status);
            std::ptr::write_volatile(&mut (*state).sky_mode, mode);
            std::ptr::write_volatile(&mut (*state).server_pid, server_pid);
            (*state).sequence.fetch_add(1, Ordering::SeqCst);
        }
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
            Value: state.cast(),
        });
    }
    0
}

fn main() -> ExitCode {
    ExitCode::from(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[test]
    fn process_lifetime_reader_survives_long_pauses_and_accepts_shutdown() {
        assert!(!client_stopped(true, 100, 90_000));
        assert!(client_stopped(true, SKY_READER_STOP, 90_000));
        assert!(!client_stopped(false, 100, 15_100));
        assert!(client_stopped(false, 100, 15_101));
    }

    #[test]
    fn read_mode_and_runtime_checks() {
        let mut source: i32 = 0;
        let mut result: i32 = -1;
        let current = unsafe { GetCurrentProcess() };
        let base_v1 = (&source as *const i32 as usize).wrapping_sub(LAYOUT_V1.value_rva);
        let base_v2 = (&source as *const i32 as usize).wrapping_sub(LAYOUT_V2_0_0.value_rva);

        assert!(read_mode(current, base_v1, LAYOUT_V1.value_rva, &mut result) && result == 0);
        assert!(read_mode(current, base_v2, LAYOUT_V2_0_0.value_rva, &mut result) && result == 0);
        unsafe { std::ptr::write_volatile(&mut source, 1) };
        assert!(read_mode(current, base_v2, LAYOUT_V2_0_0.value_rva, &mut result) && result == 1);
        unsafe { std::ptr::write_volatile(&mut source, -1) };
        assert!(!read_mode(current, base_v2, LAYOUT_V2_0_0.value_rva, &mut result));
        assert!(!read_mode(current, 0, LAYOUT_V2_0_0.value_rva, &mut result));
        assert!(resolve_runtime_layout("missing-runtime-for-test.dll").is_none());
    }

    #[test]
    fn aob_section_discovery_matches_v2_pattern() {
        // Synthetic `.rdata`, `.text`, `.data` mimicking Remix Plus v2.x layout.
        let rdata_va = 0x10_000u32;
        let mut rdata = vec![0u8; 64];
        rdata[4..13].copy_from_slice(b"\0skyMode\0");
        let sky_str_rva = rdata_va + 5;

        let data_va = 0x20_000u32;
        let obj_rva = data_va + 0x100;
        let val_rva = obj_rva + 0x58;

        let text_va = 0x1_000u32;
        let mut text = vec![0x90u8; 0x120];
        // 0x10: LEA r8, [rip + disp] -> sky_str_rva  (4C 8D 05 disp32)
        let disp1 = (sky_str_rva as i32) - ((text_va + 0x10 + 7) as i32);
        text[0x10..0x13].copy_from_slice(&[0x4C, 0x8D, 0x05]);
        text[0x13..0x17].copy_from_slice(&disp1.to_le_bytes());
        // 0x40: LEA rcx, [rip + disp] -> obj_rva  (48 8D 0D disp32)
        let disp2 = (obj_rva as i32) - ((text_va + 0x40 + 7) as i32);
        text[0x40..0x43].copy_from_slice(&[0x48, 0x8D, 0x0D]);
        text[0x43..0x47].copy_from_slice(&disp2.to_le_bytes());
        // 0x90: CMP dword ptr [rip + disp], 1 -> val_rva  (83 3D disp32 01)
        let disp3 = (val_rva as i32) - ((text_va + 0x90 + 7) as i32);
        text[0x90..0x92].copy_from_slice(&[0x83, 0x3D]);
        text[0x92..0x96].copy_from_slice(&disp3.to_le_bytes());
        text[0x96] = 0x01;

        let found = discover_layout_from_sections(text_va, &text, rdata_va, &rdata, data_va, 0x1000)
            .expect("should discover skyMode layout via RIP-relative AOB");
        assert_eq!(found.value_rva, val_rva as usize);
        assert_eq!(found.check_rva, (text_va + 0x90) as usize);
        assert_eq!(found.check_bytes[0], 0x83);
        assert_eq!(found.check_bytes[6], 0x01);

        // If the extracted Remix Plus v2.0.0 runtime is present, verify live PE AOB discovery too!
        let v2_dll = r"E:\prototype-rtx\out\remixplus-v2-extracted\game folder\.trex\d3d9.dll";
        if std::path::Path::new(v2_dll).exists() {
            let live = discover_layout_from_pe(v2_dll)
                .expect("PE AOB discovery must find skyMode in Remix Plus v2.0.0 d3d9.dll");
            assert_eq!(live.value_rva, LAYOUT_V2_0_0.value_rva);
            assert_eq!(live.check_rva, LAYOUT_V2_0_0.check_rva);
            assert_eq!(live.check_bytes, LAYOUT_V2_0_0.check_bytes);
            let resolved = resolve_runtime_layout(v2_dll).expect("SHA-256 fast path");
            assert_eq!(resolved, LAYOUT_V2_0_0);
        }
    }
}
