use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;
const BLOCK: u64 = 65536;
const BLOCKS: u64 = 8192;
#[repr(align(4096))]
struct Buffer([u8; BLOCK as usize]);
fn open(path: &str, write: bool) -> File {
    OpenOptions::new()
        .read(true)
        .write(write)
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
fn worker(path: &str, secs: u64, mixed: bool, cooperative: bool) {
    let start = Instant::now();
    let queue = cooperative.then(|| std::sync::Arc::new(winrust_diskguard::Queue::new(10)));
    let jobs: Vec<_> = (0..10)
        .map(|id| {
            let queue = queue.clone();
            let mut file = open(path, mixed);
            thread::spawn(move || {
                let mut seed = 98761 + id * 135791;
                let mut buf = Buffer([0; BLOCK as usize]);
                for c in buf.0.as_chunks_mut::<8>().0 {
                    c.copy_from_slice(&next(&mut seed).to_ne_bytes())
                }
                let mut count = 0u64;
                let mut writes = 0;
                while start.elapsed().as_secs() < secs {
                    let slot = queue.as_ref().map(|q| q.acquire());
                    let index = 1 + next(&mut seed) % ((BLOCKS - 513) / 10) * 10 + id;
                    file.seek(SeekFrom::Start(index * BLOCK)).unwrap();
                    if mixed
                        && count.is_multiple_of(if secs == 14 {
                            4
                        } else if secs == 120 {
                            16
                        } else {
                            8
                        })
                        && writes < if secs == 120 { 4000 } else { 1600 }
                    {
                        file.write_all(&buf.0).unwrap();
                        writes += 1
                    } else {
                        file.read_exact(&mut buf.0).unwrap()
                    }
                    if let Some(slot) = slot {
                        slot.complete(BLOCK)
                    }
                    count += 1;
                }
                (count, writes)
            })
        })
        .collect();
    let mut n = 0;
    let mut writes = 0;
    for job in jobs {
        let (a, b) = job.join().unwrap();
        n += a;
        writes += b
    }
    println!(
        "{:.2},{}",
        n as f64 * BLOCK as f64 / 1e6 / start.elapsed().as_secs_f64(),
        writes * BLOCK
    );
}
struct Temp(String);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 1 {
        println!("Usage: dgload external | continuous | suite | cross | mixed read");
        return;
    }
    if args[1] == "worker" {
        let id = args[2]
            .strip_prefix("diskguard-load-")
            .unwrap()
            .strip_suffix(".tmp")
            .unwrap()
            .parse::<u32>()
            .unwrap();
        assert_eq!(args[2], format!("diskguard-load-{id}.tmp"));
        let meta = std::fs::symlink_metadata(&args[2]).unwrap();
        assert!(meta.is_file() && meta.len() == BLOCK * BLOCKS);
        assert!(matches!(args[3].as_str(), "14" | "36" | "10" | "120"));
        let mut signature = [0u8; 16];
        File::open(&args[2])
            .unwrap()
            .read_exact(&mut signature)
            .unwrap();
        assert_eq!(&signature, b"DG-BENCH-SCRATCH");
        worker(
            &args[2],
            args[3].parse().unwrap(),
            args[4] == "mixed" || args[4] == "cooperative",
            args[4] == "cooperative",
        );
        return;
    }
    let path = format!("diskguard-load-{}.tmp", std::process::id());
    let setup_start = Instant::now();
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let _cleanup = Temp(path.clone());
    let mut buf = Buffer([0; BLOCK as usize]);
    let mut seed = 76135;
    for i in 0..BLOCKS {
        if i % 16 == 0 {
            for c in buf.0.as_chunks_mut::<8>().0 {
                c.copy_from_slice(&next(&mut seed).to_ne_bytes())
            }
        }
        f.write_all(&buf.0).unwrap()
    }
    f.rewind().unwrap();
    f.write_all(b"DG-BENCH-SCRATCH").unwrap();
    let flush_start = Instant::now();
    f.sync_all().unwrap();
    eprintln!(
        "Setup write {:.2}s, flush {:.2}s",
        flush_start.duration_since(setup_start).as_secs_f64(),
        flush_start.elapsed().as_secs_f64()
    );
    drop(f);
    let mut probe = open(&path, false);
    if matches!(args[1].as_str(), "continuous" | "external") {
        continuous(&path, &mut probe, &mut buf.0[..4096], args[1] == "external");
        return;
    }
    let extended = args[1] == "suite";
    let cross = args[1] == "cross";
    let secs = if cross {
        10
    } else if extended {
        36
    } else {
        14
    };
    println!(
        "mode,guard,samples,p50_ms,p95_ms,p99_ms,max_ms,over20ms,low_pct,MBps,write_bytes,install_ms,launch_ms,launch_max_ms"
    );
    for mode in &args[1..] {
        let mut order = vec![false, true, true, false];
        if extended {
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64;
            eprintln!("Randomization seed {seed}");
            order.clear();
            for _ in 0..3 {
                let on = next(&mut seed) & 1 == 1;
                order.extend([on, !on]);
            }
        }
        let mut arms: Vec<_> = order
            .into_iter()
            .map(|on| if on { "pulse" } else { "off" })
            .collect();
        if cross {
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64;
            eprintln!("Block seed {seed}");
            let mut permutations = [
                [0, 1, 2],
                [0, 2, 1],
                [1, 0, 2],
                [1, 2, 0],
                [2, 0, 1],
                [2, 1, 0],
            ];
            for i in (1..6).rev() {
                let j = next(&mut seed) as usize % (i + 1);
                permutations.swap(i, j);
            }
            arms = permutations
                .into_iter()
                .flatten()
                .map(|i| ["off", "pulse", "cooperative"][i])
                .collect();
        }
        for arm in arms {
            let on = arm == "pulse";
            let mode = if cross { arm } else { mode.as_str() };
            let mut guard = on.then(|| {
                Command::new(std::env::current_dir().unwrap().join("DiskGuard.exe"))
                    .args(["--benchmark", "C:"])
                    .spawn()
                    .unwrap()
            });
            thread::sleep(Duration::from_millis(if cross { 500 } else { 3000 }));
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "worker",
                    &path,
                    &secs.to_string(),
                    if arm == "cooperative" {
                        "cooperative"
                    } else if extended || cross {
                        "mixed"
                    } else {
                        mode
                    },
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let start = Instant::now();
            let apps = extended.then(|| thread::spawn(launch_tests));
            let mut times = vec![];
            let mut low = 0;
            let mut rng = 37191;
            while child.try_wait().unwrap().is_none() {
                let t = Instant::now();
                probe
                    .seek(SeekFrom::Start(
                        (BLOCKS - 512) * BLOCK + (next(&mut rng) % 8192) * 4096,
                    ))
                    .unwrap();
                probe.read_exact(&mut buf.0[..4096]).unwrap();
                let ms = t.elapsed().as_secs_f64() * 1000.;
                if start.elapsed().as_secs() >= 3 {
                    times.push(ms);
                    let mut p = 99u32;
                    unsafe {
                        use std::os::windows::io::AsRawHandle;
                        #[link(name = "ntdll")]
                        unsafe extern "system" {
                            fn NtQueryInformationProcess(
                                h: *mut std::ffi::c_void,
                                c: u32,
                                v: *mut u32,
                                n: u32,
                                r: *mut u32,
                            ) -> i32;
                        }
                        if NtQueryInformationProcess(
                            child.as_raw_handle(),
                            33,
                            &mut p,
                            4,
                            std::ptr::null_mut(),
                        ) == 0
                            && p < 2
                        {
                            low += 1
                        }
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            let result = child.wait_with_output().unwrap();
            assert!(result.status.success());
            if let Some(ref mut g) = guard {
                assert!(g.try_wait().unwrap().is_none());
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::*;
                    let class: Vec<_> = "WinRustDiskGuard-C:-true"
                        .encode_utf16()
                        .chain([0])
                        .collect();
                    let h = FindWindowW(class.as_ptr(), std::ptr::null());
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, &mut pid);
                    assert_eq!(pid, g.id());
                    PostMessageW(h, WM_CLOSE, 0, 0);
                }
                g.wait().unwrap();
            }
            let (install, mean, max) = apps.map_or((0., 0., 0.), |t| t.join().unwrap());
            times.sort_by(f64::total_cmp);
            let n = times.len();
            let pct = |p| times[(n - 1) * p / 100];
            println!(
                "{mode},{on},{n},{:.3},{:.3},{:.3},{:.3},{},{:.1},{},{install:.1},{mean:.1},{max:.1}",
                pct(50usize),
                pct(95),
                pct(99),
                times[n - 1],
                times.iter().filter(|&&m| m > 20.).count(),
                100. * low as f64 / n as f64,
                String::from_utf8_lossy(&result.stdout).trim()
            );
        }
    }
}

fn launch_tests() -> (f64, f64, f64) {
    let start = Instant::now();
    let times = thread::spawn(move || {
        let mut values = vec![];
        for i in 1..=7 {
            thread::sleep(Duration::from_secs(i * 4).saturating_sub(start.elapsed()));
            let t = Instant::now();
            let output = Command::new("powershell.exe")
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Get-Date -Format o",
                ])
                .output()
                .unwrap();
            assert!(output.status.success());
            values.push(t.elapsed().as_secs_f64() * 1000.);
        }
        values
    });
    thread::sleep(Duration::from_secs(8));
    let output=Command::new("python").args(["-I","-c",r#"
import tempfile,subprocess,sys,sysconfig,pathlib,time
wheel=next((pathlib.Path(sysconfig.get_path('stdlib'))/'ensurepip'/'_bundled').glob('pip-*.whl'))
with tempfile.TemporaryDirectory(dir='.') as folder:
 t=time.perf_counter()
 subprocess.run([sys.executable,'-I','-m','pip','--isolated','install','--disable-pip-version-check','--no-index','--no-deps','--no-cache-dir','--target',folder,str(wheel)],stdout=subprocess.DEVNULL,check=True)
 assert (pathlib.Path(folder)/'pip'/'__init__.py').is_file()
 print((time.perf_counter()-t)*1000)
"#]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let install = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap();
    let values = times.join().unwrap();
    (
        install,
        values.iter().sum::<f64>() / 7.,
        values.into_iter().fold(0., f64::max),
    )
}

fn continuous(path: &str, probe: &mut File, buf: &mut [u8], external: bool) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        System::Threading::{GetProcessIoCounters, IO_COUNTERS},
        UI::WindowsAndMessaging::*,
    };
    let mut guard = Command::new(std::env::current_dir().unwrap().join("DiskGuard.exe"))
        .args([
            "--benchmark",
            "C:",
            if external { "--external" } else { "--internal" },
        ])
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_secs(3));
    let class: Vec<_> = "WinRustDiskGuard-C:-true"
        .encode_utf16()
        .chain([0])
        .collect();
    let h = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(h, &mut pid);
    }
    assert_eq!(pid, guard.id());
    let status = |pause: bool| {
        unsafe {
            PostMessageW(h, WM_APP + 3, pause as usize, 0);
        }
        let t = Instant::now();
        loop {
            let mut title = [0u16; 80];
            let n = unsafe { GetWindowTextW(h, title.as_mut_ptr(), 80) };
            let line = String::from_utf16_lossy(&title[..n as usize]);
            if let Some((state, n)) = line.split_once(' ')
                && state == pause.to_string()
            {
                let v: Vec<u64> = n.split_whitespace().map(|s| s.parse().unwrap()).collect();
                break [v[0], v[1], v[2]];
            }
            assert!(t.elapsed().as_secs() < 10);
            thread::sleep(Duration::from_millis(2));
        }
    };
    status(true);
    let mut child = if external {
        Command::new(
            std::env::current_dir()
                .unwrap()
                .join("target/diskspd/amd64/diskspd.exe"),
        )
        .args([
            "-b64K", "-r64K", "-o10", "-t1", "-w6", "-d110", "-Su", "-W0", "-C0", "-f448M", "-L",
            path,
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
    } else {
        Command::new(std::env::current_exe().unwrap())
            .args(["worker", path, "120", "mixed"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let bytes = || {
        let mut io = IO_COUNTERS::default();
        assert_ne!(
            unsafe { GetProcessIoCounters(child.as_raw_handle(), &mut io) },
            0
        );
        (
            io.ReadTransferCount + io.WriteTransferCount,
            io.WriteTransferCount,
        )
    };
    thread::sleep(Duration::from_secs(5));
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    eprintln!("Continuous seed {seed}");
    let mut rng = 37191;
    let mut first = [
        true, false, true, false, true, false, true, false, true, false,
    ];
    for i in (1..10).rev() {
        first.swap(i, next(&mut seed) as usize % (i + 1));
    }
    println!(
        "pair,active,pulses,MBps,samples,p50_ms,p95_ms,p99_ms,max_ms,over20ms,writes,seconds,etw_ticks,etw_pulses"
    );
    for (pair, on) in first.into_iter().enumerate() {
        for active in [on, !on] {
            let mut values = Vec::new();
            let prior = status(!active);
            let (b0, w0) = bytes();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                let t = Instant::now();
                probe
                    .seek(SeekFrom::Start(
                        (BLOCKS - 512) * BLOCK + (next(&mut rng) % 8192) * 4096,
                    ))
                    .unwrap();
                probe.read_exact(buf).unwrap();
                values.push(t.elapsed().as_secs_f64() * 1000.);
                thread::sleep(Duration::from_millis(10));
            }
            let dt = start.elapsed().as_secs_f64();
            let (b1, w1) = bytes();
            let after = status(true);
            let pulses = after[0] - prior[0];
            let ticks = after[1] - prior[1];
            let traced = after[2] - prior[2];
            values.sort_by(f64::total_cmp);
            let n = values.len();
            let p = |i: usize| values[(n - 1) * i / 100];
            println!(
                "{},{active},{pulses},{:.2},{n},{:.3},{:.3},{:.3},{:.3},{},{},{dt:.3},{ticks},{traced}",
                pair + 1,
                (b1 - b0) as f64 / 1e6 / dt,
                p(50),
                p(95),
                p(99),
                p(100),
                values.iter().filter(|&&m| m > 20.).count(),
                w1 - w0
            );
        }
    }
    unsafe {
        PostMessageW(h, WM_CLOSE, 0, 0);
    }
    guard.wait().unwrap();
    if external {
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        eprintln!("{}", String::from_utf8_lossy(&result.stdout));
    } else {
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
