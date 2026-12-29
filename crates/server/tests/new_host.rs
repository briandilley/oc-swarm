//! Alex makes a new computer a host with `deploy/host`, updates and removes it. A virtual machine has all of
//! it: the server, a real systemd and Docker. Only what Docker would build with packages from the internet
//! is there already. `./check-images` builds that.
#![cfg(target_os = "linux")]

#[path = "../../accounts/tests/support/machine.rs"]
mod machine;

use std::{env::consts::ARCH, fs, path::Path};

use machine::{Machine, Size, make_executable, run, text};

const DOCKERFILE: &str = include_str!("new_host.Dockerfile");
const SCRIPT: &str = include_str!("new_host.sh");
/// Usually each start of the computer takes about two minutes.
const SIZE: Size = Size {
    memory_mb: 4096,
    processors: 4,
    disk_gb: 12,
    longest: 480,
};

#[test]
#[ignore = "needs /dev/kvm"]
fn one_command_makes_a_host_and_updates_and_removes_it() {
    let machine = Machine::new();
    let files = machine.files();
    let programs = Path::new(env!("CARGO_BIN_EXE_swarm-server"))
        .parent()
        .unwrap();
    let next = files.join("next");
    let project = files.join("project");
    for folder in [
        &next,
        &project.join("deploy"),
        &project.join("crates/worker/systemd"),
    ] {
        fs::create_dir_all(folder).unwrap();
    }
    for (name, to) in [("swarm-server", &files), ("swarm-worker", &next)] {
        let to = to.join(name);
        // Without what only debuggers need, which is most of them.
        let from = programs.join(name);
        run("strip", &["--strip-debug", "-o", text(&to), text(&from)]);
        make_executable(&to);
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for name in [
        &format!("swarm-helper-{ARCH}"),
        &format!("rg-{ARCH}"),
        "agent-daemon.mjs",
    ] {
        fs::copy(source.join("target/sandbox").join(name), next.join(name)).unwrap();
    }
    for name in [
        "update",
        "version",
        "deploy/host",
        "deploy/host-linux.sh",
        "deploy/start",
        "deploy/backup",
        "deploy/restore",
        "deploy/download",
        "deploy/upgrade",
        "deploy/common.sh",
        "deploy/ready-made.sh",
        "deploy/Dockerfile",
        "deploy/tools.Dockerfile",
        "crates/worker/systemd/swarm-worker.service",
    ] {
        fs::copy(source.join(name), project.join(name)).unwrap();
    }
    let program = files.join("oc-swarm");
    let from = programs.join("oc-swarm");
    assert!(
        from.exists(),
        "cargo build -p swarm-program has to run first"
    );
    run(
        "strip",
        &["--strip-debug", "-o", text(&program), text(&from)],
    );
    make_executable(&program);
    let images = files.join("images.tar");
    let registry = "docker image inspect registry:2 > /dev/null 2>&1 || docker pull -q registry:2";
    run("sh", &["-c", registry]);
    let names = ["node:24-alpine", "registry:2"];
    run("docker", &["save", "-o", text(&images), names[0], names[1]]);
    fs::write(files.join("all"), SCRIPT).unwrap();

    let said = machine.run("swarm-test-new-host", DOCKERFILE, "sh /tests/all", &SIZE);
    println!("{said}");
    assert!(said.ends_with("\nended with 0\n"), "a step failed");
    let said = machine.start(&SIZE);
    println!("{said}");
    assert!(said.contains("# done after"), "a step failed");
}
