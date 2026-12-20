//! Capture a trusted producer's stdout to a new file without changing global cache policy.
use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT,
    },
    System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_COMPRESSION},
};

fn text_folder(path: &Path) -> io::Result<()> {
    // Never modify an existing directory or traverse a substituted link.
    fs::create_dir(path)?;
    let dir = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("expected an ordinary new directory"));
    }
    let format = 1u16; // COMPRESSION_FORMAT_DEFAULT
    let mut returned = 0;
    if unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_COMPRESSION,
            (&format as *const u16).cast(),
            2,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if dir.metadata()?.file_attributes() & FILE_ATTRIBUTE_COMPRESSED == 0 {
        return Err(io::Error::other("compression was not enabled"));
    }
    eprintln!("New files inherit NTFS compression in {}", path.display());
    Ok(())
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}
fn publish(stage: &Path, dest: &Path) -> io::Result<()> {
    // Move within the same directory. Never request replace or cross-volume copying.
    if unsafe {
        MoveFileExW(
            wide(stage).as_ptr(),
            wide(dest).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(test)]
const PAGE: usize = 4096;
const GROUP: usize = 256 * 1024;
fn capture(input: &mut impl Read, file: &mut impl Write) -> io::Result<u64> {
    let mut buffer = vec![0u8; GROUP];

    let mut offset = 0u64;
    loop {
        let mut n = 0;
        while n < GROUP {
            match input.read(&mut buffer[n..]) {
                Ok(0) => break,
                Ok(count) => n += count,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        // A pipe is already ordered and contiguous. Bypass the page map and
        // submit the filled buffer directly, including any final short group.
        file.write_all(&buffer[..n])?;
        offset += n as u64;
        if n < GROUP {
            return Ok(offset);
        }
    }
}
fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let usage = || {
        io::Error::other(
            "usage: dgstream NEW_FILE PATH_TO_PRODUCER.exe [ARGS...] or dgstream --text-folder NEW_DIRECTORY",
        )
    };
    let first = args.next().ok_or_else(usage)?;
    if first == "--text-folder" {
        let folder = PathBuf::from(args.next().ok_or_else(usage)?);
        if args.next().is_some() {
            return Err(usage());
        }
        return text_folder(&folder);
    }
    let dest = std::path::absolute(PathBuf::from(first))?;
    let exe = PathBuf::from(args.next().ok_or_else(usage)?).canonicalize()?;
    if !exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        || !exe.is_file()
    {
        return Err(usage());
    }
    if dest.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination exists",
        ));
    }
    if dest
        .file_name()
        .is_none_or(|s| s.to_string_lossy().contains(':'))
    {
        return Err(usage());
    }
    let stage = dest.with_file_name(format!(
        ".diskguard-{}-{}.part",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&stage)?;
    let result = (|| {
        let mut child = Command::new(exe)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()?;
        let copied = capture(&mut child.stdout.take().unwrap(), &mut file);
        if copied.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        let n = copied?;
        if !status.success() {
            return Err(io::Error::other(format!("producer failed ({status})")));
        }
        file.sync_all()?;
        Ok(n)
    })();
    drop(file);
    match result {
        Ok(n) => {
            if let Err(e) = publish(&stage, &dest) {
                return Err(io::Error::other(format!(
                    "publish failed ({e}), complete output retained in {}",
                    stage.display()
                )));
            }
            eprintln!("Saved {n} bytes");
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(stage);
            Err(e)
        }
    }
}
fn main() -> io::Result<()> {
    run()
}
#[test]
fn exact_and_partial() {
    for n in [
        0,
        1,
        PAGE - 1,
        PAGE,
        PAGE + 1,
        GROUP - 1,
        GROUP,
        GROUP + 11,
        2 * GROUP + PAGE,
    ] {
        let bytes: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
        let mut out = io::Cursor::new(Vec::new());
        assert_eq!(capture(&mut &bytes[..], &mut out).unwrap(), n as u64);
        assert_eq!(out.into_inner(), bytes);
    }
}
