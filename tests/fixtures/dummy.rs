// Integration fixture: never opens a network filter. A locked file represents the filter.
use std::os::windows::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
fn main() {
    let a: Vec<_> = std::env::args().collect();
    assert!(a[1].starts_with("--wf-test-only="));
    let duplicate = || {
        eprintln!("A copy of winws2 is already running with the same filter");
        std::process::exit(1)
    };
    match a[2].as_str() {
        "parent" => {
            Command::new(&a[0])
                .args([&a[1], "holder"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            return;
        }
        "unrelated" => {
            eprintln!("invalid test argument");
            std::process::exit(2)
        }
        "transient" => {
            if std::fs::File::create_new("tried").is_ok() {
                duplicate()
            }
        }
        _ => {}
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .share_mode(0)
        .open("test-filter");
    if file.is_err() {
        duplicate()
    }
    std::thread::sleep(std::time::Duration::from_secs(35));
}
