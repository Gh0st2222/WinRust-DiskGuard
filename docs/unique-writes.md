# Unique writes on Windows

## Pick the appropriate path

- Rust integrations can use `PageBatch::apply_grouped` within one visibility and durability boundary. A caller-owned scratch buffer packs neighboring pages into larger requests. Gaps remain untouched. Direct I/O needs aligned sizes, offsets and buffers. As with apply, handle errors, flush buffered adapters and sync the underlying file when required. Reordering is only suitable for independent full-page replacements on exclusively owned files.
- For a trusted executable producing a single binary stream on stdout, build with `cargo build --release --locked --bin dgstream`. Run from a trusted local directory with a new destination. Pass the executable path and its arguments directly. Use no elevation. For example, this captures the listing of a ZIP without extracting it.

```powershell
.\target\release\dgstream.exe listing.txt "$env:SystemRoot\System32\tar.exe" -tf archive.zip
```

The pipe already provides ordered contiguous bytes. The tool gathers up to 256 KiB and writes each group directly. It does not populate the random-access page map. Stderr remains separate. Only successful child exit, EOF and file sync permit a same-directory move without replacement. Failed capture attempts remove their own partial output. Publication conflicts leave the complete staging file for recovery. A crash can leave a partial file. This is neither a backup nor a power-loss guarantee. Use producers that report errors on exit and tolerate piped output. The tool cannot undo side effects of the producer or preserve individual producer flush boundaries. Do not pipe the only copy of critical data through it.

- For compressible text, `dgstream.exe --text-folder NEW_DIRECTORY` sets NTFS compression on a newly created directory only. If enabling compression fails an empty directory may remain. New files created there by ordinary applications can inherit compression. Existing paths are refused. Direct applications back to their original output directory to stop using this mode. This is an optional storage-saving feature. Do not use it as a general speed optimization for downloads, videos, games or archives. See [Microsoft compression attributes](https://learn.microsoft.com/en-us/windows/win32/fileio/compression-attribute).

No driver, global policy change or system-wide interception is installed. Windows controls caching and write-through behavior for other applications. See [Windows file caching](https://learn.microsoft.com/en-us/windows/win32/fileio/file-caching).

## Measurements on one SATA SSD

Run `cargo run --release --example group_test -- --scratch` only on a test volume. It creates a new delete-on-close 8 MiB file and writes 256 MiB of test data plus initialization. Each timed pass uses an entirely refreshed payload with distinct contiguous offsets, no duplicate page replacements, unbuffered I/O, a final sync and separate full readback. Eight batches per mode alternate in balanced order. Rates divide bytes by combined elapsed time. The tool prints page bytes, trial, grouping flag and milliseconds. A slow batch can stop the run early.

| Page size | Mode | Median ms per 8 MiB | Worst ms | MiB/s |
| --- | --- | ---: | ---: | ---: |
| 4 KiB | Plain PageBatch | 105.30 | 190.99 | 68.28 |
| 4 KiB | 256 KiB groups | 19.53 | 38.03 | 353.71 |
| 64 KiB | Plain PageBatch | 29.89 | 152.29 | 127.06 |
| 64 KiB | 256 KiB groups | 27.04 | 118.74 | 144.98 |

Every final readback matched. These are short trials, and the SSD varied between runs. They do not measure prolonged cache exhaustion or power failure.

A separate Python producer test used 8 MiB plus a three-byte tail, eight trials per mode, including process startup and sync, followed by byte comparison. For 4 KiB output the direct baseline reached 56.03 MiB/s and dgstream reached 59.76. For 64 KiB output the baseline reached 80.49 and dgstream reached 78.48. Use normal output for already large writes unless a measurement supports changing it.

A third-party file writer using the text folder reduced allocated space from 8 to 1.5 MiB for synthetic logs. Its median elapsed time improved in one run and regressed in a repeat. Random binary data used the full 8 MiB and took about 94 ms compressed versus 23 ms plain in the repeat. Allocation is not a measurement of NAND writes.
