//! A bounded comparison of the Windows file cache and direct I/O.
use std::{
    fs::OpenOptions,
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING};

#[repr(align(4096))]
struct Block([u8; 65536]);

fn main() -> io::Result<()> {
    if std::env::args().nth(1).as_deref() != Some("--test-8mib") {
        println!(
            "Use --test-8mib to write four temporary 2 MiB files in the current folder. Save your work first."
        );
        return Ok(());
    }
    let mut buf = Block([0; 65536]);
    let mut seed = 12345678u64;
    println!("cache,write_ms,sync_ms,slowest_write_ms,total_ms");
    for (n, direct) in [false, true, true, false].into_iter().enumerate() {
        let path = format!(".dg-probe-{}-{n}.tmp", std::process::id());
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .custom_flags(
                FILE_FLAG_DELETE_ON_CLOSE | if direct { FILE_FLAG_NO_BUFFERING } else { 0 },
            )
            .open(path)?;
        let mut slowest = Duration::ZERO;
        let mut writes = Duration::ZERO;
        for _ in 0..32 {
            for bytes in buf.0.as_chunks_mut::<8>().0 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                bytes.copy_from_slice(&seed.to_ne_bytes());
            }
            let t = Instant::now();
            f.write_all(&buf.0)?;
            let dt = t.elapsed();
            slowest = slowest.max(dt);
            writes += dt;
            if dt > Duration::from_secs(1) {
                eprintln!("Stopping on slow write.");
                return Ok(());
            }
        }
        let t = Instant::now();
        f.sync_all()?;
        let flush = t.elapsed();
        drop(f);
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        println!(
            "{},{:.3},{:.3},{:.3},{:.3}",
            if direct { "bypassed" } else { "normal" },
            ms(writes),
            ms(flush),
            ms(slowest),
            ms(writes + flush)
        );
        if flush > Duration::from_secs(1) {
            eprintln!("Stopping on slow flush.");
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}
