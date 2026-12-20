## Priority isolation experiment

On Windows, build the read-only reproduction tool with `rustc -O --edition 2024 tools/isolate.rs -o target/isolate.exe`. Use a local test file of at least 512 MiB on the target drive. Close DiskGuard and other benchmarks. Run `target/isolate.exe FILE normal` and `target/isolate.exe FILE low` separately, then reverse the order. The second mode deliberately reproduces possible worker starvation. Only a child created for this test receives the temporary Low request. Run unelevated. This is a stress test.

Each pass runs ten synchronous readers for 32 seconds across the first 448 MiB and a separate 4 KiB probe in a disjoint range. Both use unbuffered I/O. The parent pauses for 8 ms at 6, 15 and 24 seconds in both modes. Low mode checks the child's priority before and after each transition. The parent stops the child on a probe above one second or a duration above 45 seconds once the current probe returns.

- `count` reports operations per worker. `slow` gives worker ID, start and completion in performance counter microseconds for reads longer than 50 ms.
- `window` gives start and end on the same clock, inside the priority changes. Compare read starts strictly inside these intervals with starts outside. The normal control prints equivalent timing windows.
- Compare independent passes, keep the full range and report the fraction above a fixed threshold alongside percentiles. Thousands of requests on one device are correlated observations.

### One SATA SSD investigation

Eight DiskSpd passes used a common scratch file, random 64 KiB requests, queue depth 10, one thread, 6% writes, no software cache, 32 seconds and a separate read probe. The sequence was normal, Low, ETW with Low, ETW alone, ETW alone, ETW with Low, Low, normal. Low was requested for 8 ms three times per pass using the same process I/O priority API as the desktop controller. The controller itself was absent in this part.

| Mode | Worst worker request per pass (ms) | MiB/s per pass |
| --- | --- | --- |
| Neither | 343, 704 | 245, 114 |
| Priority only | 4073, 864 | 239, 57 |
| ETW only | 654, 510 | 107, 217 |
| Both | 2760, 4581 | 78, 207 |

ETW was unnecessary for reproduction. ETW was grouped in the middle, so device drift confounds an estimate of its overhead. In two additional Low passes with the read-only Rust worker, all 43 reads longer than one second began during the six brief changes. The first experiment used wall-clock bounds around transitions. The repeat used the stricter performance counter windows in the published tool and confirmed 21 of 21. Neither normal pass had a read over 87 ms. These are application timings and cannot locate the exact kernel queue or identify firmware behavior.

### Controller validation

The revised app held priority normal during this workload. Four 32-second passes with the controller running measured 206, 63, 210 and 61 MiB/s. Four controls measured 215, 119, 206 and 199 MiB/s. A compiler build overlapped the second guarded pass. No request reached a second. Throughput cliffs also occurred without any controller in the isolation experiment.

For a closer comparison, a single 128-second DiskSpd run used the same mix with one-second XML buckets and eight pairs of eight-second blocks. DiskGuard was started and closed in benchmark mode, with ETW off and only DiskSpd eligible. The sequence was `0110100110010110` with 1 meaning running. Grouping by elapsed seconds from launch gives approximate boundaries. The test confirmed zero interventions.

| Metric | Off | Revised |
| --- | ---: | ---: |
| Mean MiB/s | 197.68 | 204.50 |
| Probe reads over 20 ms | 62 / 5213 | 42 / 5336 |
| Probe p99 ms | 32.53 | 13.68 |
| Worst probe ms | 202.12 | 216.73 |
| Worst worker read ms | 202.96 | 147.74 |
| Worst worker write ms | 485.10 | 723.29 |

Four of eight pairs favored each condition. Removing the first and last second of every block gave 196.77 and 202.14 MiB/s. This supports avoiding the observed starvation trigger. It does not demonstrate a speedup, a guaranteed throughput floor or a cure for slow writes. The shallow write-led workload remains unvalidated.

## Investigating slow writes

**Write queue delay** indicates a mean write latency of at least 80 ms, average write depth of at least one, and writes accounting for at least two thirds of the average queue. DiskGuard holds off priority changes until five samples after detection or longer if another cooldown applies. This is a conservative heuristic. Separate logical disk counters are optional and require no ETW session. The last five CSV fields contain read and write means in ms, read and write queue depth, and writes per second. Empty fields mean unavailable counters.

### 96-second mixed-load trial

One SATA SSD, same 512 MiB scratch file, 448 MiB working set, one DiskSpd thread, depth 10, 64 KiB random unbuffered I/O with 6% writes, one-second XML buckets. An independent normal-priority 4 KiB probe read a separate range. Use per-phase rates because the drive varied across runs.

| Condition | First 40 s MiB/s | Last 48 s MiB/s | Overall MiB/s | Probe p99 ms |
| --- | ---: | ---: | ---: | ---: |
| Off, first pass | 243.01 | 245.42 | 245.13 | 9.08 |
| Off, repeat | 67.42 | 244.59 | 166.91 | 15.02 |
| Revised controller | 66.13 | 242.92 | 158.24 | 16.42 |

The controller recorded zero priority changes. A separate attempt with a faulty external sampler was excluded. The guarded run included temperature sampling during its last 66 seconds. These sequential runs do not establish equivalence or improvement. On the repeated off run the physical drive reported 977 MiB written and the benchmark accounted for 967 MiB. During the first 40 seconds, mean write latency in eight-second windows ranged from 117 to 149 ms while reads averaged 1.2 to 1.5 ms. Completed write count times mean duration divided by window length suggests roughly 8 to 9 outstanding writes. Window boundaries make this estimate approximate.

A separate queue-depth-one test alternated 16 MiB batches of random and sequential 64 KiB writes and sequential 1 MiB writes. Both access patterns ran below 6 MiB/s during the slowdown. The same file later exceeded 300 MiB/s. Sync after each unbuffered batch took less than 1 ms. The slowdown did not require a deep queue. A cooperative two-writer limit also failed to prevent approximately 200 ms probe stalls and was dropped. These observations cannot distinguish firmware behavior from driver or other storage path delay.
