//! Session-local, one-way snapshots. The elevated writer accepts no commands.
use crate::{trace::Trace, windows::wide};
use std::{
    collections::HashMap,
    ptr::null,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Memory::*, SystemInformation::GetTickCount64},
};
const MAX: usize = 256;
const WORDS: usize = 9 + MAX * 3;
const SIZE: usize = WORDS * 8;
type Counts = HashMap<u32, [u64; 2]>;
struct Mapping(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS);
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.1);
            CloseHandle(self.0);
        }
    }
}
impl Mapping {
    fn open(drive: &str, write: bool) -> Result<Self, u32> {
        unsafe {
            let name = wide(&format!(
                r"Local\WinRust.DiskGuard.v41.{}",
                drive.as_bytes()[0]
            ));
            let file = if write {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE,
                    0,
                    SIZE as u32,
                    name.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr())
            };
            let err = GetLastError();
            if file.is_null() {
                return Err(err);
            }
            if write && err == ERROR_ALREADY_EXISTS {
                CloseHandle(file);
                return Err(err);
            }
            let view = MapViewOfFile(
                file,
                if write { FILE_MAP_WRITE } else { FILE_MAP_READ },
                0,
                0,
                SIZE,
            );
            if view.Value.is_null() {
                let e = GetLastError();
                CloseHandle(file);
                return Err(e);
            }
            Ok(Self(file, view))
        }
    }
    fn field(&self, i: usize) -> &AtomicU64 {
        assert!(i < WORDS);
        unsafe { &*self.1.Value.cast::<AtomicU64>().add(i) }
    }
    fn publish(&self, rows: &Counts, seq: u64, verified: u64) {
        let store = |i, value| self.field(i).store(value, Ordering::SeqCst);
        store(0, seq * 2 - 1);
        store(1, unsafe { GetTickCount64() });
        store(2, rows.len().min(MAX) as u64);
        store(3, verified);
        store(4, std::process::id() as u64);
        for (i, (&pid, [r, w])) in rows.iter().take(MAX).enumerate() {
            store(5 + i * 3, pid as u64);
            store(6 + i * 3, *r);
            store(7 + i * 3, *w);
        }
        for (i, p) in crate::trace::peaks().into_iter().enumerate() {
            store(WORDS - 3 + i, p)
        }
        store(0, seq * 2);
    }
    fn read(&self) -> Option<(u64, u64, u64, Counts)> {
        let load = |i| self.field(i).load(Ordering::Acquire);
        let seq = load(0);
        let now = unsafe { GetTickCount64() };
        if seq == 0 || seq % 2 != 0 || now.abs_diff(load(1)) > 2500 {
            return None;
        }
        let count = load(2) as usize;
        if count > MAX {
            return None;
        }
        let proof = load(3);
        let owner = load(4);
        let mut rows = Counts::new();
        for i in 0..count {
            let r = load(6 + i * 3);
            let w = load(7 + i * 3);
            if r > 1 << 40 || w > 1 << 40 {
                return None;
            }
            rows.insert(load(5 + i * 3) as u32, [r, w]);
        }
        std::sync::atomic::fence(Ordering::SeqCst);
        (load(0) == seq).then_some((owner, seq, proof, rows))
    }
}
#[derive(Default)]
pub struct Reader {
    last: (u64, u64),
    pub live: bool,
    pub prediction: u64,
    pub peaks: [u64; 3],
}
impl Reader {
    pub fn sample(&mut self, drive: &str) -> Counts {
        self.live = false;
        self.prediction = 0;
        self.peaks = [0; 3];
        if let Ok(map) = Mapping::open(drive, false)
            && let Some((owner, seq, _, rows)) = map.read()
        {
            self.live = true;
            self.prediction = map.field(WORDS - 4).load(Ordering::Acquire);
            if self.last != (owner, seq) {
                let peaks =
                    std::array::from_fn(|i| map.field(WORDS - 3 + i).load(Ordering::Acquire));
                if map.field(0).load(Ordering::Acquire) != seq {
                    return Counts::new();
                }
                self.peaks = peaks;
                self.last = (owner, seq);
                return rows;
            }
        }
        Counts::new()
    }
}
fn probe() {
    use std::{
        io::{Read, Seek},
        os::windows::fs::OpenOptionsExt,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;
    #[repr(align(4096))]
    struct Buf([u8; 65536]);
    let mut buf = Buf([0; 65536]);
    if let Ok(path) = std::env::current_exe()
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING)
            .open(path)
    {
        for _ in 0..8 {
            if f.rewind().and_then(|_| f.read_exact(&mut buf.0)).is_err() {
                break;
            }
        }
    }
}
pub fn run(drive: &str, parent: Option<u32>) -> Result<(), u32> {
    use windows_sys::Win32::System::Threading::*;
    struct Watch(HANDLE);
    impl Drop for Watch {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let watch = if let Some(pid) = parent {
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return Err(GetLastError());
            }
            Some(Watch(h))
        }
    } else {
        None
    };
    let map = Mapping::open(drive, true)?;
    let trace = Trace::start(drive)?;
    let prediction = match crate::trace::prediction(drive) {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    map.field(WORDS - 4).store(prediction, Ordering::Release);
    let start = Instant::now();
    let mut verified = 0;
    for seq in 1..=if watch.is_some() { u64::MAX } else { 480 } {
        if let Some(parent) = &watch
            && unsafe { WaitForSingleObject(parent.0, 0) } != WAIT_TIMEOUT
        {
            break;
        }
        if seq <= 3 {
            probe()
        }
        std::thread::sleep(Duration::from_secs(seq).saturating_sub(start.elapsed()));
        let rows = trace.sample();
        if let Some([r, _]) = rows.get(&std::process::id()) {
            verified += r
        }
        map.publish(&rows, seq, verified);
    }
    Ok(())
}
pub fn check(drive: &str) -> u32 {
    match Mapping::open(drive, false).ok().and_then(|map| map.read()) {
        None => 2,
        Some((_, _, proof, _)) if proof >= 65536 => 0,
        Some((_, _, _, rows)) if !rows.is_empty() => 3,
        _ => 4,
    }
}
#[test]
fn ipc() {
    let map = Mapping::open("!", true).unwrap();
    let mut reader = Reader::default();
    assert!(reader.sample("!").is_empty());
    let rows = Counts::from([(123, [77, 111])]);
    map.publish(&rows, 1, 123);
    assert_eq!(reader.sample("!"), rows);
    assert!(reader.sample("!").is_empty());
    map.field(0).store(3, Ordering::SeqCst);
    assert!(reader.sample("!").is_empty());
    assert!(!reader.live);
}
