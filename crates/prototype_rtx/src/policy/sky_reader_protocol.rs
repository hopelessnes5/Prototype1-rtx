use std::sync::atomic::AtomicI32;

/// Fixed-width IPC shared by the x86 ASI and the read-only x64 helper.
#[repr(C)]
pub struct SkyReaderState {
    pub magic: u32,
    pub sequence: AtomicI32,
    pub client_tick: AtomicI32,
    pub tick: u32,
    pub status: u32, // 0 waiting, 1 verified, 2 unsupported DLL, 3 ambiguous, 4 inaccessible
    pub sky_mode: i32,
    pub server_pid: u32,
}

const _: () = assert!(std::mem::size_of::<SkyReaderState>() == 28);

#[derive(Clone, Copy, Debug, Default)]
pub struct SkyReaderSnapshot {
    pub magic: u32,
    pub tick: u32,
    pub status: u32,
    pub sky_mode: i32,
    pub server_pid: u32,
}

pub const SKY_READER_MAGIC: u32 = 0x1953_5950;
pub(crate) const SKY_READER_LIFETIME_SUFFIX: &str = "_lifetime";
pub(crate) const SKY_READER_STOP: i32 = -1;
const SKY_READER_RETRY_MS: u32 = 5000;

pub(crate) fn can_start_sky_reader(last_start: Option<u32>, now: u32) -> bool {
    last_start.is_none_or(|last| now.wrapping_sub(last) >= SKY_READER_RETRY_MS)
}

pub(crate) fn verified_sky_mode(snapshot: SkyReaderSnapshot, now: u32) -> Option<i32> {
    (snapshot.magic == SKY_READER_MAGIC
        && snapshot.status == 1
        && snapshot.sky_mode >= 0
        && now.wrapping_sub(snapshot.tick) <= 1500)
        .then_some(snapshot.sky_mode)
}

#[inline]
pub fn is_original_sky(status: u32, mode: i32, age: u32) -> bool {
    status == 1 && mode == 0 && age <= 1500
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_can_restart_after_any_number_of_pauses() {
        let mut last = None;
        let mut now = u32::MAX - 3000;
        for _ in 0..8 {
            assert!(can_start_sky_reader(last, now));
            last = Some(now);
            assert!(!can_start_sky_reader(last, now.wrapping_add(4999)));
            assert!(can_start_sky_reader(last, now.wrapping_add(5000)));
            now = now.wrapping_add(16_000);
        }
    }
}
