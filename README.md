# WinRust DiskGuard

**A Windows tray app for finding storage stalls and reducing contention from background transfers.** Built in Rust with native Windows APIs.

[![Windows build](https://github.com/Gh0st2222/WinRust-DiskGuard/actions/workflows/windows.yml/badge.svg)](https://github.com/Gh0st2222/WinRust-DiskGuard/actions/workflows/windows.yml)
[![License](https://img.shields.io/badge/license-MIT-20b69d)](LICENSE)

DiskGuard tracks how long disk requests wait, which processes are active and whether background I/O responds to brief priority changes. It runs locally. No driver, service, network telemetry or permanent storage setting is required.

**Experimental preview.** A shorter queue can help other applications respond sooner. A stalled controller or a slow durable write can still block the machine. Performance depends on the device, workload and Windows storage stack. Use **Pause and restore** to keep monitoring while disabling priority changes.

![DiskGuard dashboard with synthetic latency history and example process names](docs/dashboard.png)

*The preview uses synthetic data rendered by the native dashboard.*

## Getting started

Use Windows x64 with a recent stable Rust MSVC toolchain and the Visual Studio C++ build tools.

~~~powershell
git clone https://github.com/Gh0st2222/WinRust-DiskGuard.git
Set-Location WinRust-DiskGuard
cargo build --release --locked --bin winrust-diskguard
Copy-Item target/release/winrust-diskguard.exe DiskGuard.exe
.\DiskGuard.exe --show
~~~

| Launch | Behavior |
| --- | --- |
| `DiskGuard.exe` | Start in the tray on the system volume. Launch again to open the dashboard. |
| `DiskGuard.exe D: --show` | Monitor another mounted volume. Use one volume at a time. |
| `DiskGuard.exe --with-etw` | Request elevation for the tracing helper. The desktop app can stay unelevated. |

Run `DiskGuard.exe --exit` to close the running instance. Click **Enable ETW** for physical disk attribution. A UAC prompt starts a collector that exits with the app. **Hide to tray** keeps monitoring. Close the dashboard to restore changes and exit. DiskGuard does not add a login entry.

## How to read the data

- **Active time** shows how often the volume is busy. Latency and queue depth help distinguish normal saturation from requests backing up.
- **Process activity** includes reads and writes across devices, including network and cached transfers. With sufficient trace coverage, the controller uses physical disk completion events and issuing thread IDs to rank candidates. Delayed events, other partitions and expired threads can affect attribution.
- **Peak requests** come from ETW disk read, write and flush completions. A file flush can wait for many writes. Its total duration may exceed the duration of any single request.
- **Export CSV** saves up to 600 recent one-second samples to a new file under your temporary directory. Review it before sharing. It contains timestamps, numeric process IDs, memory and storage activity, and controller decisions. No file paths or process names are included.

## What changes on your system

DiskGuard learns separate baselines for read-heavy, mixed and write-heavy traffic. It looks for sustained pressure and a background process contributing a significant share of the traffic. It skips focused applications and processes with the same executable name, critical processes, Windows directory binaries, other sessions and non-normal I/O priorities.

**Priority held** means the app is monitoring congestion while leaving process priority alone. Automatic priority changes require three consecutive samples with average queue depth below four, writes above reads and at least 1 MB/s of writes. A request issued during a brief priority change can remain slow for seconds after restoration. These thresholds are experimental. See the [priority isolation experiment](docs/isolation.md).

A separate thread restores each temporary Low priority request after a requested 5–16 ms. Scheduling delays can extend that interval. Interventions are at least three samples apart. A comparable rate drop over 4% reduces the budget and triggers a cooldown. Repeated losses extend it to 60 samples. These heuristics cannot guarantee a throughput floor.

Priority hints are process-wide. The native priority API is version-sensitive. Force-quitting during a change can leave that application at Low until it restarts. A terminated ETW collector may leave a session until reboot. Use normal exit whenever possible.

## For Rust applications

The library provides a cooperative queue for parallel file transfers. Share one queue per device between workers. The adapter implements Read, Write and Seek for compatible streams.

~~~rust
use std::io::{self, Read};
use winrust_diskguard::Queue;

fn read_chunk(disk: &Queue, file: &mut std::fs::File, buf: &mut [u8]) -> io::Result<usize> {
    disk.wrap(file).read(buf)
}
~~~

Keep buffering outside the adapter. Do not wrap sockets or acquire a second slot inside a managed transfer. The queue only controls software that integrates it. The desktop app uses scheduling hints for third-party applications.

## Testing and contributing

~~~powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
~~~

See [the diagnostic and benchmark guide](docs/testing.md) before generating any load. Please include the Windows build, storage interface, workload, latency percentiles and throughput for both modes in a performance report. Remove identifiers and private logs. Keep controller changes reversible and include a regression test.

This is a standalone project. Integration with the main WinRust suite is undecided. Released under the [MIT license](LICENSE).

## Experimental write batching and flash simulation

The Rust library offers [PageBatch](src/batch.rs) for applications that replace whole pages repeatedly before a single durability boundary. Nothing intercepts third-party writes. See [measurements and limitations](docs/flash-lab.md).

Run `cargo run --release --example flash_lab` for an in-memory flash translation experiment. It does not open a drive, update firmware or change thermal protection.

## Unique writes and third-party programs

[Grouped writes and dgstream](docs/unique-writes.md) covers adjacent-page batching, an opt-in stdout capture tool and experimental NTFS text folders. These features do not intercept arbitrary system-wide writes.

## Windows PE minifilter lab

The [minifilter experiments](lab/filter/README.md) include a request observer, a separate Cache Manager hint experiment and a Rust analyzer. They run only in the disposable Windows PE lab. The desktop app does not load a driver. There is no system-wide write-back cache in this build.
