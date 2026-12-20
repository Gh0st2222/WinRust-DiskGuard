use std::{
    collections::HashMap,
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::GetDiskFreeSpaceExW,
    System::{Diagnostics::ToolHelp::*, Performance::*, Threading::*},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn space(drive: &str) -> Option<(f64, f64)> {
    let (mut free, mut total) = (0, 0);
    (unsafe {
        GetDiskFreeSpaceExW(
            wide(&format!("{drive}\\")).as_ptr(),
            &mut free,
            &mut total,
            null_mut(),
        )
    } != 0
        && total > 0)
        .then_some((free as f64 / 1e9, 100. * free as f64 / total as f64))
}

pub struct Query(PDH_HQUERY, [PDH_HCOUNTER; 5]);
impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.0);
        }
    }
}
impl Query {
    pub fn directional(drive: &str) -> Result<Self, String> {
        Self::paths(
            [
                "Avg. Disk sec/Read",
                "Avg. Disk sec/Write",
                "Avg. Disk Read Queue Length",
                "Avg. Disk Write Queue Length",
                "Disk Writes/sec",
            ]
            .map(|name| format!(r"\LogicalDisk({drive})\{name}")),
        )
    }
    pub fn open(drive: &str) -> Result<Self, String> {
        Self::paths(
            [
                "% Idle Time",
                "Avg. Disk sec/Transfer",
                "Avg. Disk Queue Length",
                "Disk Read Bytes/sec",
                "Disk Write Bytes/sec",
            ]
            .map(|name| format!(r"\LogicalDisk({drive})\{name}")),
        )
    }
    pub fn memory() -> Result<Self, String> {
        Self::paths(
            [
                r"\Memory\Available MBytes",
                r"\Memory\Page Reads/sec",
                r"\Memory\Modified Page List Bytes",
                r"\Cache\Lazy Write Flushes/sec",
                r"\Memory\Pages Input/sec",
            ]
            .map(String::from),
        )
    }
    fn paths(paths: [String; 5]) -> Result<Self, String> {
        unsafe {
            let mut q = null_mut();
            if PdhOpenQueryW(null(), 0, &mut q) != 0 {
                return Err("Cannot open performance counters".into());
            }
            let mut s = Self(q, [null_mut(); 5]);
            for (c, name) in s.1.iter_mut().zip(paths) {
                let path = wide(&name);
                let err = PdhAddEnglishCounterW(q, path.as_ptr(), 0, c);
                if err != 0 {
                    return Err(format!("{name} unavailable ({err:X})"));
                }
            }
            PdhCollectQueryData(q);
            Ok(s)
        }
    }
    pub fn values(&self) -> Option<[f64; 5]> {
        unsafe {
            if PdhCollectQueryData(self.0) != 0 {
                return None;
            }
            let mut out = [0.; 5];
            for (v, c) in out.iter_mut().zip(self.1) {
                let mut x = PDH_FMT_COUNTERVALUE::default();
                if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | 0x8000, null_mut(), &mut x) != 0
                    || x.CStatus > 1
                {
                    return None;
                }
                *v = x.Anonymous.doubleValue;
                if !v.is_finite() {
                    return None;
                }
            }
            Some(out)
        }
    }
    pub fn read(&self) -> Option<[f64; 5]> {
        let [idle, sec, q, r, w] = self.values()?;
        Some([
            (100. - idle).clamp(0., 100.),
            sec * 1000.,
            q,
            r / 1e6,
            w / 1e6,
        ])
    }
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        h: HANDLE,
        class: u32,
        data: *mut u32,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn NtSetInformationProcess(h: HANDLE, class: u32, data: *const u32, len: u32) -> i32;
}
const PROCESS_IO_PRIORITY: u32 = 33;
fn check(status: i32) -> Result<(), String> {
    if status < 0 {
        Err(format!(
            "I/O priority request failed (NTSTATUS 0x{status:08X})"
        ))
    } else {
        Ok(())
    }
}
impl Handle {
    fn open(pid: u32, rights: u32) -> Result<Self, String> {
        let h = unsafe { OpenProcess(rights, 0, pid) };
        if h.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Self(h))
        }
    }
    fn birth(&self) -> Option<u64> {
        unsafe {
            let mut t = [FILETIME::default(); 4];
            if GetProcessTimes(self.0, &mut t[0], &mut t[1], &mut t[2], &mut t[3]) == 0 {
                return None;
            }
            Some((t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
        }
    }
    fn priority(&self) -> Result<u32, String> {
        let mut p = 0;
        check(unsafe {
            NtQueryInformationProcess(self.0, PROCESS_IO_PRIORITY, &mut p, 4, null_mut())
        })?;
        Ok(p)
    }
    fn set(&self, p: u32) -> Result<(), String> {
        check(unsafe { NtSetInformationProcess(self.0, PROCESS_IO_PRIORITY, &p, 4) })
    }
}
const BACKGROUND: u32 = 1;
pub struct Guard {
    h: Handle,
    pub name: String,
    pub lowered: bool,
}
impl Guard {
    pub fn new(pid: u32, row: &Row) -> Result<Self, String> {
        let h = Handle::open(
            pid,
            PROCESS_QUERY_INFORMATION | PROCESS_SET_INFORMATION | PROCESS_SYNCHRONIZE,
        )?;
        if h.birth() != Some(row.birth) {
            return Err("Process changed".into());
        }
        if !safe_target(pid, &h) {
            return Err("Protected process".into());
        }
        if h.priority()? != 2 {
            return Err("Only normal I/O priority processes are eligible".into());
        }
        Ok(Self {
            h,
            name: row.name.clone(),
            lowered: false,
        })
    }
    pub fn ended(&self) -> bool {
        unsafe { WaitForSingleObject(self.h.0, 0) == WAIT_OBJECT_0 }
    }
    pub fn update(&mut self, lower: bool) -> Result<(), String> {
        if lower == self.lowered {
            return Ok(());
        }
        let expected = if self.lowered { BACKGROUND } else { 2 };
        if self.h.priority()? != expected {
            self.lowered = false;
            return Err("Priority changed externally".into());
        }
        self.h.set(if lower { BACKGROUND } else { 2 })?;
        self.lowered = lower;
        Ok(())
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.update(false);
    }
}
pub struct Row {
    pub name: String,
    birth: u64,
    bytes: u64,
    writes: u64,
    pub write_rate: f64,
    pub streak: u8,
    pub rate: f64,
}
#[derive(Default)]
pub struct Scan {
    pub rows: HashMap<u32, Row>,
    last: Option<Instant>,
}
impl Scan {
    pub fn refresh(&mut self) {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                self.rows.clear();
                return;
            }
            let snap = Handle(snap);
            let now = Instant::now();
            let dt = self
                .last
                .replace(now)
                .map_or(1., |t| now.duration_since(t).as_secs_f64().max(0.001));
            let old = std::mem::take(&mut self.rows);
            let mut e = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(snap.0, &mut e);
            while ok != 0 {
                let pid = e.th32ProcessID;
                if pid > 4
                    && pid != std::process::id()
                    && let Ok(h) = Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
                    && let Some(birth) = h.birth()
                {
                    let mut io = IO_COUNTERS::default();
                    if GetProcessIoCounters(h.0, &mut io) != 0 {
                        let bytes = io.ReadTransferCount.saturating_add(io.WriteTransferCount);
                        let rate = old
                            .get(&pid)
                            .filter(|r| r.birth == birth)
                            .map_or(0., |r| bytes.saturating_sub(r.bytes) as f64 / dt / 1e6);
                        let previous = old.get(&pid).filter(|r| r.birth == birth);
                        let writes = io.WriteTransferCount;
                        let write_rate = previous
                            .map_or(0., |r| writes.saturating_sub(r.writes) as f64 / dt / 1e6);
                        let name = String::from_utf16_lossy(
                            &e.szExeFile[..e.szExeFile.iter().position(|&x| x == 0).unwrap_or(260)],
                        );
                        self.rows.insert(
                            pid,
                            Row {
                                name,
                                birth,
                                bytes,
                                writes,
                                write_rate,
                                streak: previous.map_or(0, |r| r.streak),
                                rate,
                            },
                        );
                    }
                }
                ok = Process32NextW(snap.0, &mut e);
            }
        }
    }
}
#[test]
fn round_trip() {
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "windows::child_wait", "--ignored"])
        .stdout(Stdio::null())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut scan = Scan::default();
    scan.refresh();
    let pid = child.id();
    let mut guard = Guard::new(pid, &scan.rows[&pid]).unwrap();
    for _ in 0..100 {
        guard.update(true).unwrap();
        assert_eq!(guard.h.priority().unwrap(), BACKGROUND);
        guard.update(false).unwrap();
        assert_eq!(guard.h.priority().unwrap(), 2);
    }
    guard.update(true).unwrap();
    assert_eq!(guard.h.priority().unwrap(), BACKGROUND);
    drop(guard);
    assert_eq!(
        Handle::open(pid, PROCESS_QUERY_INFORMATION)
            .unwrap()
            .priority()
            .unwrap(),
        2
    );
    child.kill().unwrap();
    child.wait().unwrap();
}
#[test]
fn live_disk() {
    let q = Query::open("C:").unwrap();
    let directional = Query::directional("C:").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    println!("{:?}", q.read().unwrap());
    println!("{:?}", directional.values().unwrap());
}

fn safe_target(pid: u32, h: &Handle) -> bool {
    unsafe {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let (mut mine, mut session, mut critical) = (0, 0, 1);
        if ProcessIdToSessionId(std::process::id(), &mut mine) == 0
            || mine == 0
            || ProcessIdToSessionId(pid, &mut session) == 0
            || session != mine
            || IsProcessCritical(h.0, &mut critical) == 0
            || critical != 0
        {
            return false;
        }
        let mut path = [0u16; 2048];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(h.0, 0, path.as_mut_ptr(), &mut len) == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&path[..len as usize]).to_lowercase();
        let Ok(root) = std::env::var("SystemRoot") else {
            return false;
        };
        !path.starts_with(&root.to_lowercase()) && !path.contains("windows defender")
    }
}

#[test]
#[ignore = "subprocess fixture"]
fn child_wait() {
    std::thread::sleep(std::time::Duration::from_secs(10));
}
