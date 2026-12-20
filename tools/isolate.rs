use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    thread,
    time::{Duration, Instant},
};
const FILE_FLAG_NO_BUFFERING: u32 = 0x20000000;
const BLOCK: u64 = 65536;
const BLOCKS: u64 = 8192;
#[repr(align(4096))]
struct Buffer([u8; BLOCK as usize]);
fn open(path: &str) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING)
        .open(path)
        .unwrap()
}
fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
fn main() {
    let args: Vec<_> = std::env::args().collect();

    assert!(
        args.len() == 3 && matches!(args[2].as_str(), "normal" | "low" | "worker"),
        "usage: isolate FILE normal|low"
    );
    let path = args[1].clone();
    let mut f = open(&path);
    let meta = f.metadata().unwrap();
    assert!(meta.is_file() && meta.len() >= BLOCK * BLOCKS);
    let mut buf = Buffer([0; BLOCK as usize]);
    let mut seed = 37191;
    let mut samples = Vec::new();
    if args[2] == "worker" {
        let start = Instant::now();
        let handles: Vec<_> = (1..=10)
            .map(|id| {
                let path = path.clone();
                thread::spawn(move || {
                    let mut seed = 7397 * id;
                    let mut buf = Buffer([id as u8; BLOCK as usize]);
                    let mut file = open(&path);
                    let mut logs = Vec::new();
                    let mut count = 0;
                    while start.elapsed().as_secs() < 32 {
                        file.seek(SeekFrom::Start((next(&mut seed) % 7168) * BLOCK))
                            .unwrap();
                        let now = clock();
                        file.read_exact(&mut buf.0).unwrap();
                        let end = clock();
                        if end - now > 50000 {
                            logs.push((id, now, end));
                        }
                        count += 1;
                    }
                    (logs, count)
                })
            })
            .collect();
        for h in handles {
            let (logs, n) = h.join().unwrap();
            println!("count {n}");
            for (id, a, b) in logs {
                println!("slow {id} {a} {b}");
            }
        }
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&path, "worker"])
        .spawn()
        .unwrap();
    let start = Instant::now();
    let mut next_pulse = 6.;
    let mut changes = Vec::new();
    let pulse = args[2] == "low";
    while child.try_wait().unwrap().is_none() {
        if start.elapsed().as_secs_f64() >= next_pulse && next_pulse <= 24. {
            if pulse {
                set(&child, 2, 1);
            }
            // Count only starts strictly inside the verified Low interval.
            let t = clock();
            thread::sleep(Duration::from_millis(8));
            let end = clock();
            if pulse {
                set(&child, 1, 2);
            }
            changes.push((t, end));
            next_pulse += 9.;
        }
        let now = Instant::now();
        f.seek(SeekFrom::Start(
            (BLOCKS - 512) * BLOCK + (next(&mut seed) % 8192) * 4096,
        ))
        .unwrap();
        f.read_exact(&mut buf.0[..4096]).unwrap();
        let ms = now.elapsed().as_secs_f64() * 1000.;
        samples.push((now.duration_since(start).as_secs_f64(), ms));
        if ms > 1000. || start.elapsed().as_secs() > 45 {
            let _ = child.kill();
            let _ = child.wait();
            std::process::exit(3)
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.wait().unwrap().success());
    for (a, b) in changes {
        println!("window {a} {b}");
    }

    let mut latencies: Vec<_> = samples.iter().map(|(_, m)| *m).collect();
    latencies.sort_by(f64::total_cmp);
    println!(
        "probe_count {} p99_ms {:.3} over_20ms {}",
        latencies.len(),
        latencies[(latencies.len() - 1) * 99 / 100],
        latencies.iter().filter(|&&m| m > 20.).count()
    );
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        h: *mut std::ffi::c_void,
        c: u32,
        v: *mut u32,
        n: u32,
        r: *mut u32,
    ) -> i32;
    fn NtSetInformationProcess(h: *mut std::ffi::c_void, c: u32, v: *const u32, n: u32) -> i32;
}
fn set(child: &std::process::Child, old: u32, new: u32) {
    use std::os::windows::io::AsRawHandle;
    let h = child.as_raw_handle();
    let mut v = 0;
    unsafe {
        assert_eq!(
            NtQueryInformationProcess(h, 33, &mut v, 4, std::ptr::null_mut()),
            0
        );
        assert_eq!(v, old);
        assert_eq!(NtSetInformationProcess(h, 33, &new, 4), 0);
        assert_eq!(
            NtQueryInformationProcess(h, 33, &mut v, 4, std::ptr::null_mut()),
            0
        );
        assert_eq!(v, new);
    }
}

// The performance counter uses a common timeline across processes.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(t: *mut i64) -> i32;
    fn QueryPerformanceFrequency(t: *mut i64) -> i32;
}
fn clock() -> u128 {
    static HZ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let mut n = 0;
        assert_ne!(unsafe { QueryPerformanceFrequency(&mut n) }, 0);
        n
    });
    let mut ticks = 0;
    assert_ne!(unsafe { QueryPerformanceCounter(&mut ticks) }, 0);
    ticks as u128 * 1_000_000 / hz as u128
}
