use std::{
    io::{Read, Seek, Write},
    os::windows::fs::OpenOptionsExt,
    time::Instant,
};
use winrust_diskguard::PageBatch;
#[repr(align(4096))]
struct Block([u8; 262144]);
fn main() {
    if std::env::args().nth(1).as_deref() != Some("--scratch") {
        eprintln!("Supply --scratch to run a 256 MiB write test in this directory.");
        return;
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(0x20000000 | 0x04000000)
        .open("diskguard-group-test.tmp")
        .unwrap();
    let mut data = Vec::new();
    for i in 0..32 {
        let mut p = Block([0; 262144]);
        let mut seed = i as u64 + 932;
        for b in p.0.as_chunks_mut::<8>().0 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            b.copy_from_slice(&seed.to_ne_bytes());
        }
        data.push(p);
    }
    let mut tmp = Block([0; 262144]);
    for p in &data {
        f.write_all(&p.0).unwrap();
    }
    f.sync_all().unwrap();
    for size in [4096, 65536] {
        for (i, m) in b"1001011001101001".iter().enumerate() {
            let mut stage = PageBatch::new(size, 8388608 / size);
            let mut pos = 0;
            // Change the whole payload between passes, outside the timer.
            for (j, p) in data.iter_mut().enumerate() {
                let mut seed = ((size + i) * 32 + j + 1) as u64;
                for bytes in p.0.as_chunks_mut::<8>().0 {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    bytes.copy_from_slice(&seed.to_ne_bytes());
                }
            }
            let now = Instant::now();
            for p in &data {
                for c in p.0.chunks_exact(size) {
                    stage.stage(pos, c).unwrap();
                    pos += size as u64;
                }
            }
            if *m == b'1' {
                stage.apply_grouped(&mut f, &mut tmp.0).unwrap();
            } else {
                stage.apply(&mut f).unwrap();
            }
            f.sync_all().unwrap();
            let ms = now.elapsed().as_secs_f64() * 1000.;
            f.rewind().unwrap();
            for p in &data {
                f.read_exact(&mut tmp.0).unwrap();
                assert!(p.0 == tmp.0);
            }
            println!("{size} {i} {} {ms:.3}", *m as char);
            if ms > 3500. {
                return;
            }
        }
    }
}
