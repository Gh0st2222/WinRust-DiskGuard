use std::{fs, process::Command};

#[test]
fn producer() {
    let Some(dest) = std::env::var_os("DG_TEST_CREATE") else {
        return;
    };
    println!("partial bytes");
    if std::env::var_os("DG_TEST_FAIL").is_some() {
        std::process::exit(13)
    }
    fs::write(dest, b"existing").unwrap();
}

#[test]
fn no_publish_on_failure_or_collision() {
    let dir = std::env::temp_dir().join(format!(
        "dg-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let dest = dir.join("result.bin");
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dgstream"));
        cmd.arg(&dest)
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "producer", "--nocapture"])
            .env("DG_TEST_CREATE", &dest)
            .env_remove("DG_TEST_FAIL");
        cmd
    };
    assert!(
        !command()
            .env("DG_TEST_FAIL", "1")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert!(!command().output().unwrap().status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"existing");
    let parts: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.extension().is_some_and(|s| s == "part"))
        .collect();
    assert_eq!(parts.len(), 1);
    assert!(
        fs::read_to_string(&parts[0])
            .unwrap()
            .contains("partial bytes")
    );
    assert!(!command().output().unwrap().status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"existing");
    fs::remove_file(dest).unwrap();
    fs::remove_file(&parts[0]).unwrap();
    fs::remove_dir(dir).unwrap();
}
