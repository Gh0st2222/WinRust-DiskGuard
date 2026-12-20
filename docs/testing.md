# Diagnostics and benchmarks

Start with passive monitoring. Do not stress a drive showing unexplained extended stalls or signs of failure. Keep backups. Benchmark only a dedicated test machine with free space, saved work and no other DiskGuard instance.

## Small cache comparison

Build with `cargo build --release --locked --bin dgprobe`. Run the resulting `dgprobe.exe --test-8mib` from the directory on the volume to check. The program creates four new, delete-on-close 2 MiB files, in buffered, direct, direct, buffered order. Each uses 64 KiB writes followed by sync_all. A write or flush exceeding one second stops further trials after the operation returns. Bypassing software caching does not bypass NTFS, drivers or the drive's internal cache. A comparison cannot by itself diagnose a failed SSD.

## Optional heavy tests

Run `cargo build --release --locked` and copy winrust-diskguard.exe to DiskGuard.exe in the checkout root on C:. The separate dgload.exe harness starts a guard limited to the intended worker executable. Each series creates a new 512 MiB scratch file. These tests can make Windows unresponsive. They are never run at startup or in CI.

| Argument | Workload |
| --- | --- |
| continuous | Ten paired windows, one continuous worker, monitoring versus automatic mode. Worker writes capped at 2,621,440,000 bytes. |
| external | Same window design using [Microsoft DiskSpd](https://github.com/microsoft/diskspd/releases) 2.3. Put its signed amd64 binary at target/diskspd/amd64/diskspd.exe and verify its publisher. The 110-second worker has no fixed write byte cap. |
| cross | All six permutations of baseline, priority control and cooperative queue. Eighteen 10-second runs. |
| suite | Three randomized pairs of 36-second runs. Includes PowerShell launch timings and isolated offline installations of the wheel bundled with Python. Requires Python, pip and ensurepip. |

Cross and suite cap worker writes at 1,048,576,000 bytes per trial. Setup and installation writes are additional. Use one argument at a time. For tracing in the lab, run DiskGuard.exe --etw-relay elevated. The standalone relay stops after eight minutes. DiskGuard.exe --etw-check returns zero once the relay attributes at least 64 KiB of uncached reads to itself.

Measure throughput and latency together. Show every run and identify windows where no priority change occurred. Compare both average and median window percentiles. Report the slowest requests. Short probes do not measure GUI freezes.
