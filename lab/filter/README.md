# DiskGuard minifilter laboratory

Experimental Windows PE observer for a disposable VM. This is separate from the desktop app. No production altitude has been assigned. Never install it on a physical or shared system. There is no installer or boot-start service.

## What runs

The native WDK layer counts requests crossing an attached NTFS volume. Rust analyzes the guest logs. Current code refuses to start without MiniNT, refuses automatic attachments and collects no file names or data. The runner requires an NTFS scratch drive at T with the label DGLAB. Only the runner opens the stats port in the experiment. The transient service has a demand start and is unloaded and removed at the end of a normal trial.

The default filter is a shadow model. It does not pend, replay, replace or complete writes. A nonpaged context records the previous end offset and modeled group size per writable open. Flush requests invalidate grouping across the instance. Fast I/O can be reissued as an IRP. Candidates are pre-operation observations and can fail, retry or overlap between handles. Statistics are approximate during concurrent traffic. Never use these counts as authority to suppress writes.

The nine reported fields in v2 and v3 are total write callbacks, requested bytes, candidates, adjacent candidates, flushes, bypasses, missing contexts, Fast I/O callbacks and hypothetical groups. The group limit is 256 KiB. V1 lacks the final two fields. V3 skips paging writes and noncached nonpaging IRPs at registration, so counts are not directly comparable between versions.

## Reproducing in a disposable lab

Use an x64 Visual Studio developer prompt, Windows SDK 26100 and WDK 26100. Run `lab\filter\build.cmd <WDK-root>` from the repository root. The root must contain Include and Lib, such as the c directory of Microsoft.Windows.WDK.x64 10.0.26100.6584. The build only produces an unsigned SYS and a runner under target/filter-out.

Use isolated Windows PE media with Filter Manager and a guest-only test certificate and boot policy. Never enable test signing on the host. This experiment used QEMU with WHPX, two virtual CPUs, 4 GiB RAM, no NIC, no shares, read-only media and one disposable 8 GiB QCOW2 with a 1 GiB NTFS partition. Use a fresh checkpoint for each independent trial. The local guest boot image, keys, OS files and guest disk are excluded from this repository.

Place the test-signed driver in the guest RAM system's drivers directory. The runner is a VM-only harness. A plain invocation performs the timed and concurrent trials. In a separate disposable checkpoint the cut argument writes a new 4 MiB prefix, requests a flush after every 64 pages and then appends a disposable tail. Stop the VM at the checkpoint notice. On a subsequent boot, verify checks the prefix without loading the driver. This models an abrupt loss of the guest OS. The host, virtual storage layer and hardware still have power.

## Timings

Each timed pass creates six independent 2 MiB files, measures writes through final flush and close, then reopens them without buffering and compares all bytes before deletion. Workloads use 4 KiB requests except for the 256 KiB case. The permutation visits each page once. Frequent sync requests a flush every 64 KiB. File creation and verification are outside the timer. Adjacent pass pairs use identical payloads with opposite attachment states. Extra concurrent stress uses eight workers, outside the timings. Detached means the driver is loaded but its instance is detached.

The final runner uses 48 passes and eight concurrent rounds. Run the analyzer with `cargo run --example filter_report -- lab/filter/results/v3.log`. Rates are total bytes divided by summed times. Pair wins count lower elapsed times with the observer attached. Virtualized storage, disk history and host activity limit generalization. These rates are not measurements of the physical SSD or a write-back cache.

## Separate create-hint experiment

Build with `lab\filter\build.cmd <WDK-root> hint` for the create-only experiment. The optional driver has no write or flush callback. For exclusive, synchronous, write-only user-mode FILE_CREATE requests it asks the filesystem for sequential access, preserving all other options. It skips explicit random, sequential, write-through, unbuffered and several special opens. This changes a cache hint for all matching applications on the test volume. The driver cannot know future offsets. Out-of-order traffic is a deliberate negative control. Do not treat this heuristic as a guarantee of sequential access.

The hint build reports only create callbacks and applied hints in the first and third counters. It does not own dirty data, acknowledge file writes, modify Windows boot settings or replace the Windows Cache Manager. The only modified boot configuration used during testing was in a disposable copy of the guest's boot media. See Microsoft's [create options](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwcreatefile) and [callback parameter rules](https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/modifying-the-parameters-for-an-i-o-operation).


## Results on December 20, 2026

| Trial | Files verified | Detached MiB/s | Attached MiB/s | Aggregate change | Pairs faster attached |
| --- | ---: | ---: | ---: | ---: | ---: |
| v1 IRP observer | 96 | 8.83 | 7.92 | -10.33% | 1/8 |
| v2 including Fast I/O | 160 | 20.68 | 19.23 | -7.00% | 3/8 |
| v3 narrower observer | 352 | 14.47 | 12.19 | -15.72% | 12/24 |
| v4 create hint | 352 | 19.85 | 19.20 | -3.25% | 11/24 |
| v4 reverse order | 352 | 14.32 | 14.05 | -1.91% | 17/24 |

V1 ran the first four workloads. V2 added the two remaining workloads. V1 and v2 ran 16 passes plus 32 and 64 concurrent files respectively. V3 and v4 used 48 passes plus 64 concurrent files. The repeat reversed which condition ran first in each pair. The two v4 runs counted 139 hints each. The v3 observer estimated 21,813 groups from 55,903 candidates, but performed no grouping. The forced VM stop used v2 and all 1,024 explicitly flushed pages matched on restart before v3 loaded. It did not test a private dirty cache. Results were collected with QEMU 11.2.0 and Windows PE build 26100.32230. All timing columns in the raw logs are microseconds.

The two hint trials had median paired changes of -0.30% and +2.31%. Large variation between passes and occasional long delays make causal attribution uncertain. Neither trial met the aggregate throughput target. No build is recommended for deployment. No test here validates a private write-back cache, physical power loss, mapped views, cross-handle ordering, cancellation, oplock interaction, disk-full recovery, or coexistence with production security filters. The Windows PE guest is a smaller environment than a full Windows desktop.
