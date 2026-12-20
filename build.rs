use std::{env, fs, path::PathBuf, process::Command};

fn icon() -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64];
    let mut data = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut images = vec![];
    for n in sizes {
        let mut bmp = vec![];
        let mask_stride = n.div_ceil(32) * 4;
        for d in [40, n, 2 * n, 0x00200001, 0, 4 * n * n, 0, 0, 0, 0] {
            bmp.extend_from_slice(&d.to_le_bytes());
        }
        for y in (0..n).rev() {
            for x in 0..n {
                let x = (x as f32 + 0.5) / n as f32;
                let y = (y as f32 + 0.5) / n as f32;
                let corner = |u: f32| (u - 0.5).abs().max(0.28) - 0.28;
                let opaque = corner(x).hypot(corner(y)) <= 0.22;
                let ink = [(0.27, 0.54), (0.5, 0.21), (0.73, 0.39)]
                    .iter()
                    .any(|&(mid, top)| (x - mid).abs() <= 0.068 && y >= top && y <= 0.78);
                let pixel = if !opaque {
                    [0, 0, 0, 0]
                } else if ink {
                    [30, 19, 13, 255]
                } else {
                    [191, 225, 80, 255]
                };
                bmp.extend_from_slice(&pixel);
            }
        }
        bmp.resize(bmp.len() + (mask_stride * n) as usize, 0);
        data.extend_from_slice(&[n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
        data.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        data.extend_from_slice(&((6 + sizes.len() * 16 + images.len()) as u32).to_le_bytes());
        images.extend(bmp);
    }
    data.extend(images);
    data
}
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("app.ico"), icon()).unwrap();
    fs::write(dir.join("app.rc"), "101 ICON \"app.ico\"\r\n").unwrap();
    let root = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default())
        .join(r"Windows Kits\10\bin");
    let rc = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path().join(r"x64\rc.exe"))
        .filter(|p| p.is_file())
        .max();
    if let Some(rc) = rc
        && Command::new(rc)
            .args(["/nologo", "/fo", "app.res", "app.rc"])
            .current_dir(&dir)
            .status()
            .is_ok_and(|s| s.success())
    {
        println!(
            "cargo:rustc-link-arg-bin=winrust-diskguard={}",
            dir.join("app.res").display()
        );
    } else {
        println!(
            "cargo:warning=No compatible Windows SDK resource compiler. Using the default icon."
        )
    }
}
