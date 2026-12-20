use crate::windows::wide;
use std::{
    collections::HashMap,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock},
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            Diagnostics::{Etw::*, ToolHelp::*},
            IO::DeviceIoControl,
            Ioctl::*,
        },
    },
    core::GUID,
};

type Counts = HashMap<u32, [u64; 2]>;
static COUNTS: OnceLock<(u32, Mutex<Counts>)> = OnceLock::new();
fn disk_number(drive: &str) -> Result<u32, u32> {
    unsafe {
        let file = CreateFileW(
            wide(&format!(r"\\.\{drive}")).as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let mut number = STORAGE_DEVICE_NUMBER::default();
        let mut bytes = 0;
        let ok = DeviceIoControl(
            file,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            null(),
            0,
            (&raw mut number).cast(),
            size_of_val(&number) as u32,
            &mut bytes,
            null_mut(),
        );
        let error = GetLastError();
        CloseHandle(file);
        if ok == 0 {
            Err(error)
        } else {
            Ok(number.DeviceNumber)
        }
    }
}
fn decode(data: &[u8], disk: u32, wide_ptr: bool) -> Option<(u32, u32)> {
    let field = |i: usize| Some(u32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?));
    if field(0)? != disk {
        return None;
    }
    Some((field(if wide_ptr { 48 } else { 40 })?, field(8)?))
}
use std::sync::atomic::{AtomicU64, Ordering};
static PEAKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
pub fn peaks() -> [u64; 3] {
    let mut hz = 0;
    unsafe {
        windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut hz);
    }
    std::array::from_fn(|i| {
        PEAKS[i]
            .swap(0, Ordering::Relaxed)
            .saturating_mul(1_000_000)
            / hz.max(1) as u64
    })
}
fn response(data: &[u8], disk: u32, wide_ptr: bool, opcode: u8) -> Option<(usize, u64)> {
    if u32::from_le_bytes(data.get(0..4)?.try_into().ok()?) != disk {
        return None;
    }
    let (kind, offset) = match opcode {
        10 | 11 => ((opcode - 10) as usize, if wide_ptr { 40 } else { 32 }),
        14 => (2, 8),
        _ => return None,
    };
    Some((
        kind,
        u64::from_le_bytes(data.get(offset..offset + 8)?.try_into().ok()?),
    ))
}
unsafe extern "system" fn record(event: *mut EVENT_RECORD) {
    unsafe {
        let Some((disk, totals)) = COUNTS.get() else {
            return;
        };
        let ev = &*event;
        let h = &ev.EventHeader;
        let g = h.ProviderId;
        let d = DiskIoGuid;
        if (g.data1, g.data2, g.data3, g.data4) != (d.data1, d.data2, d.data3, d.data4)
            || ev.UserData.is_null()
        {
            return;
        }
        let data = std::slice::from_raw_parts(ev.UserData.cast::<u8>(), ev.UserDataLength as usize);
        if let Some((kind, ticks)) = response(
            data,
            *disk,
            h.Flags & EVENT_HEADER_FLAG_32_BIT_HEADER as u16 == 0,
            h.EventDescriptor.Opcode,
        ) {
            PEAKS[kind].fetch_max(ticks, Ordering::Relaxed);
        }
        let direction = match h.EventDescriptor.Opcode {
            10 => 0,
            11 => 1,
            _ => return,
        };

        if let Some((tid, bytes)) = decode(
            data,
            *disk,
            h.Flags & EVENT_HEADER_FLAG_32_BIT_HEADER as u16 == 0,
        ) && tid != u32::MAX
            && let Ok(mut totals) = totals.lock()
            && totals.len() < 65536
        {
            totals.entry(tid).or_default()[direction] += u64::from(bytes);
        }
    }
}
#[repr(C)]
struct Properties {
    p: EVENT_TRACE_PROPERTIES,
    space: [u16; 256],
}
impl Properties {
    fn new() -> Self {
        let mut p = EVENT_TRACE_PROPERTIES::default();
        p.Wnode.BufferSize = size_of::<Self>() as u32;
        p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        p.Wnode.ClientContext = 1;
        p.Wnode.Guid =
            GUID::from_u128(0xa641c099_0bc5_4907_a101_e31388fe9300 | std::process::id() as u128);
        p.EnableFlags = EVENT_TRACE_FLAG_DISK_IO;
        p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        p.FlushTimer = 1;
        p.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        Self { p, space: [0; 256] }
    }
}
pub struct Trace {
    session: CONTROLTRACE_HANDLE,
    reader: PROCESSTRACE_HANDLE,
    worker: Option<thread::JoinHandle<()>>,
}
impl Trace {
    pub fn start(drive: &str) -> Result<Self, u32> {
        unsafe {
            let disk = disk_number(drive)?;
            let mut name = wide(&format!("WinRust-DiskGuard-{}", std::process::id()));
            let mut props = Properties::new();
            let mut session = CONTROLTRACE_HANDLE::default();
            let error = StartTraceW(&mut session, name.as_ptr(), &mut props.p);
            if error != 0 {
                return Err(error);
            }
            let mut trace = Self {
                session,
                reader: PROCESSTRACE_HANDLE { Value: u64::MAX },
                worker: None,
            };
            COUNTS
                .set((disk, Mutex::default()))
                .map_err(|_| ERROR_ALREADY_EXISTS)?;
            let mut log = EVENT_TRACE_LOGFILEW {
                LoggerName: name.as_mut_ptr(),
                ..Default::default()
            };
            log.Anonymous1.ProcessTraceMode =
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            log.Anonymous2.EventRecordCallback = Some(record);
            let reader = OpenTraceW(&mut log);
            if reader.Value == u64::MAX {
                return Err(GetLastError());
            }
            trace.reader = reader;
            trace.worker = Some(thread::spawn(move || {
                let _keep_alive = name;
                ProcessTrace(&reader, 1, null(), null());
            }));
            Ok(trace)
        }
    }
    pub fn sample(&self) -> Counts {
        unsafe {
            let mut result = Counts::new();
            let Some((_, lock)) = COUNTS.get() else {
                return result;
            };
            let Ok(mut map) = lock.lock() else {
                return result;
            };
            let threads = std::mem::take(&mut *map);
            drop(map);
            if threads.is_empty() {
                return result;
            }
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return result;
            }
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut ok = Thread32First(snap, &mut entry);
            while ok != 0 {
                if let Some([r, w]) = threads.get(&entry.th32ThreadID) {
                    let sum = result.entry(entry.th32OwnerProcessID).or_default();
                    sum[0] += r;
                    sum[1] += w;
                }
                ok = Thread32Next(snap, &mut entry);
            }
            CloseHandle(snap);
            result
        }
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        unsafe {
            ControlTraceW(
                self.session,
                null(),
                &mut Properties::new().p,
                EVENT_TRACE_CONTROL_STOP,
            );
            if self.reader.Value != u64::MAX {
                CloseTrace(self.reader);
            }
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}
#[test]
fn disk_layout() {
    let mut data = [0u8; 52];
    data[0] = 3;
    data[9] = 16;
    data[48] = 42;
    data[40] = 9;
    assert_eq!(decode(&data, 3, true), Some((42, 4096)));
    assert_eq!(decode(&data, 3, false), Some((9, 4096)));
    assert_eq!(decode(&data, 2, true), None);
    assert_eq!(decode(&data[..48], 3, true), None);
}
#[test]
fn session_access() {
    let t = Trace::start("C:");
    println!("ETW status {:?}, disk {:?}", t.err(), disk_number("C:"));
}

#[test]
fn response_layout() {
    let mut sample = [0u8; 56];
    sample[0] = 4;
    sample[8] = 42;
    sample[32] = 11;
    sample[40] = 7;
    assert_eq!(response(&sample, 4, true, 14), Some((2, 42)));
    assert_eq!(response(&sample, 4, true, 10), Some((0, 7)));
    assert_eq!(response(&sample, 4, false, 11), Some((1, 11)));
    assert_eq!(response(&sample, 3, false, 14), None);
    assert_eq!(response(&sample[..8], 4, true, 14), None);
}
/// Read the disk class driver's single failure-prediction flag. Never interpret
/// vendor-specific SMART bytes or send operations that change device settings.
pub fn prediction(drive: &str) -> Option<bool> {
    unsafe {
        let disk = disk_number(drive).ok()?;
        let device = CreateFileW(
            wide(&format!(r"\\.\PhysicalDrive{disk}")).as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if device == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut output = STORAGE_PREDICT_FAILURE::default();
        let mut bytes = 0;
        let ok = DeviceIoControl(
            device,
            IOCTL_STORAGE_PREDICT_FAILURE,
            null(),
            0,
            (&raw mut output).cast(),
            size_of_val(&output) as u32,
            &mut bytes,
            null_mut(),
        );
        CloseHandle(device);
        (ok != 0 && bytes >= 4).then_some(output.PredictFailure != 0)
    }
}
