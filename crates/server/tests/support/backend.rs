//! What runs the sandboxes in tests: containers, or virtual machines with
//! `SWARM_TEST_BACKEND=qemu`.

use std::{fs, os::unix::fs::symlink, path::Path};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::process::Command;

/// Where the images of virtual machines are, which all tests of the server share. Those of
/// the worker have others.
const SHARED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/qemu-sessions");

pub fn on_qemu() -> bool {
    match std::env::var("SWARM_TEST_BACKEND").as_deref() {
        Err(_) | Ok("docker") => false,
        Ok("qemu") => true,
        Ok(other) => panic!("there are no tests for {other}"),
    }
}

/// A folder for a host. Sandboxes have links to their image, so it is on the same disk.
pub fn state_folder() -> TempDir {
    if !on_qemu() {
        return tempfile::tempdir().unwrap();
    }
    let images = Path::new(SHARED).join("qemu/images");
    fs::create_dir_all(&images).unwrap();
    // Without detours, to recognize the files that virtual machines have open.
    let shared = Path::new(SHARED).canonicalize().unwrap();
    let state = tempfile::tempdir_in(shared).unwrap();
    let own = state.path().join("worker/qemu");
    fs::create_dir_all(&own).unwrap();
    symlink(images.canonicalize().unwrap(), own.join("images")).unwrap();
    state
}

/// Settings for sandboxes with the files of a container image.
pub async fn sandboxes(image: &str) -> Value {
    if on_qemu() {
        // Linux itself needs a part of the memory.
        json!({
            "backend": "qemu", "image": virtual_machine_image(image).await,
            "cpuMillis": 500, "memoryMb": 192
        })
    } else {
        json!({ "backend": "docker", "image": image, "cpuMillis": 500, "memoryMb": 128 })
    }
}

async fn virtual_machine_image(image: &str) -> String {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/machine-image.sh"
    );
    let made = Command::new(script).arg(image).output().await.unwrap();
    assert!(made.status.success(), "{made:?}");
    String::from_utf8(made.stdout).unwrap().trim().to_owned()
}

/// The processes that watch over the virtual machines in this folder.
pub fn watchers(folder: &Path) -> Vec<String> {
    let folder = folder.to_string_lossy();
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    let is_one = |process: &fs::DirEntry| {
        let command = fs::read(process.path().join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&command);
        command.contains("\0run-vm\0") && command.contains(&*folder)
    };
    all.filter(is_one)
        .map(|process| process.file_name().into_string().unwrap())
        .collect()
}

/// The processes of the virtual machines that have a file open in this folder.
pub fn virtual_machines(folder: &Path) -> Vec<String> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    let has_file = |process: &fs::DirEntry| {
        let program = fs::read_link(process.path().join("exe")).unwrap_or_default();
        let opened = fs::read_dir(process.path().join("fd"))
            .into_iter()
            .flatten();
        let mut opened = opened
            .flatten()
            .filter_map(|fd| fs::read_link(fd.path()).ok());
        program.to_string_lossy().contains("qemu-system")
            && opened.any(|file| file.starts_with(folder))
    };
    all.filter(has_file)
        .map(|process| process.file_name().into_string().unwrap())
        .collect()
}
