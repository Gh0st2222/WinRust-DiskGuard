# Flash and write history experiments

## Measurements on one SATA SSD

A fresh file was initialized at 46 °C after idle time. Initial creation timings are excluded because file growth adds work. All overwrite tests used the same 64 MiB scratch file, one unbuffered 64 KiB write at a time, and a sync after each 16 MiB. Rates use total bytes divided by elapsed time including sync. SMART temperature was sampled approximately every five seconds, so values near short bursts are approximate.

| Phase | Nearby °C | Written | MiB/s |
| --- | ---: | ---: | ---: |
| After 55 seconds of random reads at 345.72 MiB/s | 57–61 | 64 MiB | 211.36 |
| Cooler overwrite | 52 | 64 MiB | 269.37 |
| Sustained overwrite | 51–57 | 1536 MiB | 243.69 |
| Next two batches | 58–60 | 32 MiB | 5.40 |
| After about 19 seconds idle | 51 | 32 MiB | 5.66 |
| After another two minutes idle | 48 | 32 MiB | 5.78 |

Read heating did not reproduce the collapse. Recent writes mattered even at a lower reported temperature. The experiment cannot see NAND operations, controller cache occupancy, thermal history inside the drive or driver delays. Do not infer a cache size or a specific throttle threshold from these data.

## Host library

For complete page replacements, applications can stage the last version of each page, apply in offset order and explicitly sync the file. Keep the destination exclusively owned. Never cross a required ordering, visibility or durability boundary. Partial failures are possible. The caller must handle errors. The batch borrows buffers, performs no background writes, and has no implicit commit on drop.

```rust
use winrust_diskguard::PageBatch;
fn update(file: &mut std::fs::File, old: &[u8;4096], new: &[u8;4096]) -> std::io::Result<()> {
    let mut batch = PageBatch::new(4096, 32);
    batch.stage(0, old)?;
    batch.stage(0, new)?;
    batch.apply(file)?;
    file.sync_all()
}
```

Four runs of eight batches in direct/batched order 01101001 used 128 logical updates to 32 distinct 64 KiB pages per batch. A sync ended each timed batch. Unbuffered readback verified all final pages. Median elapsed time across 16 batches per mode fell from 25.65 to 6.72 ms. Worst times were 1281 and 838 ms. The submitted data fell from 8 to 2 MiB per batch. These counts are host writes, not physical NAND writes. With 128 unique pages all 128 writes remained necessary and all eight runs still took 1.30–1.77 seconds. This trial does not predict speedups for downloads writing unique bytes.

## RAM-only model

Run `cargo test --example flash_lab` and `cargo run --release --example flash_lab`. The model uses 12 blocks of 16 pages, 128 logical addresses, a spare block, versioned mappings and a simulated atomic relocation record. A victim with few live pages is copied and verified before erase. Injected failures include an invalid new page, interrupted relocation, corrupt destination and a cut after commit. Recovery assumes atomic metadata and erase operations. No hardware-specific geometry, timing, ECC, controller boot process or real power-loss guarantee is modeled.

The synthetic trace uses 8192 updates with frequent repeated addresses. At equal 64-update checkpoints, the one-page and 32-page configurations produced identical logical data. Simulated programs fell from 20848 to 3884 and block erases from 1292 to 232. The separate thermal demo defers writes at 64 °C or missing telemetry until 56 °C or below. Those are illustrative simulation settings only. Host applications must retain uncommitted data. No thermal policy is applied to Windows or the physical SSD.
