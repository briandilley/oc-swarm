//! Alex follows the README on a computer with a real systemd, and turns on sandboxes directly on it. A
//! virtual machine has all of it: the server, the worker, Docker and the program with root rights.
#![cfg(target_os = "linux")]

#[path = "../../accounts/tests/support/machine.rs"]
mod machine;

use std::{env::consts::ARCH, fs, path::Path, process::Command};

use machine::{Machine, Size, make_executable, run, text};
use serde_json::Value;

const DOCKERFILE: &str = include_str!("directly_on_a_real_host.Dockerfile");
const SCRIPT: &str = include_str!("directly_on_a_real_host.sh");
const README: &str = include_str!("../../../README.md");
const TEST: &str = "directly::an_agent_works_directly_on_the_host_until_alex_turns_that_off";
/// Stands for `crates/accounts/build`, which needs Rust.
const BUILD: &str = "#!/bin/sh
cp /tests/swarm-accounts \"target/sandbox/swarm-accounts-$(uname -m)\"
";
/// Usually it takes about a minute.
const SIZE: Size = Size {
    memory_mb: 4096,
    processors: 4,
    longest: 300,
};

#[test]
#[ignore = "needs /dev/kvm"]
fn the_readme_is_enough_to_run_sandboxes_directly_on_a_host() {
    let commands = commands(README);
    let [install @ .., update, stop] = &*commands else {
        panic!("commands are missing: {commands:#?}");
    };
    // One for each step but the one about directory services.
    assert_eq!(install.len(), 5, "{install:#?}");

    let machine = Machine::new();
    let files = machine.files();
    for (name, script) in [
        ("install", &install.concat()),
        ("update", update),
        ("stop", stop),
    ] {
        fs::write(files.join(name), script).unwrap();
    }
    let programs = Path::new(env!("CARGO_BIN_EXE_swarm-server"))
        .parent()
        .unwrap();
    let strip = |from: &str, to: &Path| {
        // Without what only debuggers need, which is most of them.
        run("strip", &["--strip-debug", "-o", text(to), from]);
        make_executable(to);
    };
    strip(
        env!("CARGO_BIN_EXE_swarm-server"),
        &files.join("swarm-server"),
    );
    strip(&built_sessions(), &files.join("sessions"));

    // What the README's commands use of this project.
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = files.join("project");
    for folder in [
        "crates/accounts/systemd",
        "target/release",
        "target/sandbox",
    ] {
        fs::create_dir_all(project.join(folder)).unwrap();
    }
    let worker = programs.join("swarm-worker");
    strip(text(&worker), &project.join("target/release/swarm-worker"));
    let build = project.join("crates/accounts/build");
    fs::write(&build, BUILD).unwrap();
    make_executable(&build);
    for folder in ["crates/accounts/systemd", "target/sandbox"] {
        for file in fs::read_dir(source.join(folder)).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), project.join(folder).join(file.file_name())).unwrap();
        }
    }
    // The README's own command has to put it there.
    let _ = fs::remove_file(project.join(format!("target/sandbox/swarm-accounts-{ARCH}")));
    let images = files.join("images.tar");
    run("docker", &["save", "-o", text(&images), "node:24-alpine"]);

    let script = format!("programs='{}'\ntest='{TEST}'\n{SCRIPT}", text(programs));
    fs::write(files.join("all"), script).unwrap();
    let image = "swarm-test-directly-on-a-real-host";
    let said = machine.run(image, DOCKERFILE, "sh /tests/all", &SIZE);
    println!("{said}");
    assert!(said.ends_with("\nended with 0\n"), "a step failed");
    // Without a test to run, a program succeeds too.
    assert!(
        said.contains("test result: ok. 1 passed"),
        "the test is missing"
    );
}

/// All blocks of commands in the README's part about this, without the spaces before them.
fn commands(readme: &str) -> Vec<String> {
    let (_, part) = readme
        .split_once("\n### Run sandboxes directly on a host\n")
        .unwrap();
    let part = part.split("\n## ").next().unwrap();
    let (mut all, mut lines) = (Vec::new(), part.lines());
    while let Some(line) = lines.next() {
        let Some(space) = line.strip_suffix("```sh") else {
            continue;
        };
        let block = lines
            .by_ref()
            .map(|line| line.strip_prefix(space).unwrap_or(line));
        let block = block.take_while(|line| *line != "```");
        all.push(block.map(|line| format!("{line}\n")).collect());
    }
    all
}

/// The program with the tests of sessions as Cargo has just built it. There may be older ones.
fn built_sessions() -> String {
    let done = Command::new(env!("CARGO"))
        .args([
            "test",
            "-p",
            "swarm-server",
            "--test",
            "sessions",
            "--no-run",
        ])
        .args(["--locked", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let said = String::from_utf8(done.stdout).unwrap();
    let mut found = said.lines().filter_map(|line| {
        let message: Value = serde_json::from_str(line).ok()?;
        let is_it = message["target"]["name"] == "sessions";
        let program = message["executable"].as_str().filter(|_| is_it);
        program.map(str::to_owned)
    });
    found.next().unwrap()
}
