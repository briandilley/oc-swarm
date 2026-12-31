//! The tests that all backends share, with accounts of a real computer: the real program with root
//! rights and the real systemd, in a virtual machine. They run in there as the worker's user.
#![cfg(target_os = "linux")]

#[path = "../../accounts/tests/support/machine.rs"]
mod machine;

use std::{collections::HashMap, env::consts::ARCH, fs, path::Path, process::Command};

use machine::{Machine, Size, make_executable, run, text};
use serde_json::Value;

const DOCKERFILE: &str = include_str!("directly_on_the_host.Dockerfile");
const INSTALL: &str = include_str!("directly_on_the_host.sh");
/// Usually it takes about two minutes.
const SIZE: Size = Size {
    memory_mb: 6144,
    processors: 4,
    disk_gb: 3,
    longest: 420,
};

/// The programs, and what to pass to them. These tests are left out:
const TESTS: [(&str, &[&str]); 7] = [
    ("backends", &["--ignored", "accounts_"]),
    ("browse", &["--ignored", "in_accounts"]),
    ("terminals", &["--ignored", "accounts::"]),
    (
        "helper",
        &[
            // There are no images.
            "--skip=works_in_an_image_with_nothing_in_it",
            // Needs containers. All others have their folders elsewhere here.
            "--skip=a_sandbox_can_have_its_folders_elsewhere",
        ],
    ),
    // Both sandboxes would use the same ports of the computer.
    ("ports", &["--test-threads=1"]),
    // The others have a stand-in for the backend, or need containers.
    (
        "keeper",
        &["a_locked_host", "what_the_server_does_not_name"],
    ),
    (
        "logins",
        &[
            // There is no address for shared models.
            "--skip=logins_never_wait_for_models",
            // Only root can install the `gh` of these tests.
            "--skip=gh_gets_the_login_unless_it_has_its_own",
            "--skip=gh_says_which_repository_it_wants_a_login_for",
            // Needs containers.
            "--skip=git_finds_its_login_and_a_name_in_folders_elsewhere",
        ],
    ),
];

#[test]
#[ignore = "needs /dev/kvm"]
fn sandboxes_work_directly_on_the_host() {
    let machine = Machine::new();
    let files = machine.files();
    let programs = files.join("programs");
    fs::create_dir(&programs).unwrap();
    // Without what only debuggers need, which is most of them.
    for (name, program) in built() {
        let to = programs.join(name);
        run("strip", &["--strip-debug", "-o", text(&to), &program]);
        make_executable(&to);
    }
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let helpers = folder.join("../../target/sandbox");
    fs::create_dir(files.join("helpers")).unwrap();
    for name in ["swarm-helper", "rg"] {
        let name = format!("{name}-{ARCH}");
        fs::copy(helpers.join(&name), files.join("helpers").join(&name)).unwrap();
    }
    fs::write(files.join("swarm-accounts.conf"), settings(&files)).unwrap();
    let mut script = format!("folder='{}'\n{INSTALL}", text(folder));
    for (name, arguments) in TESTS {
        script += &format!("run {name} {}\n", arguments.join(" "));
    }
    script += "exit $failed\n";
    fs::write(files.join("all"), script).unwrap();

    let image = "swarm-test-directly-on-the-host";
    let said = machine.run(image, DOCKERFILE, "sh /tests/all", &SIZE);
    println!("{said}");
    assert!(said.ends_with("\nended with 0\n"), "a test failed");
    // Without a test to run, a program succeeds too.
    let passed = said
        .lines()
        .filter(|line| line.starts_with("test result: ok. "));
    let none = said.contains("test result: ok. 0 passed");
    assert!(passed.count() == TESTS.len() && !none, "tests are missing");
}

/// The test programs as Cargo has just built them. There may be older ones next to them.
fn built() -> HashMap<String, String> {
    let tests = TESTS.iter().flat_map(|(name, _)| ["--test", name]);
    let done = Command::new(env!("CARGO"))
        .args(["test", "-p", "swarm-worker", "--no-run", "--locked"])
        .arg("--message-format=json")
        .args(tests)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let said = String::from_utf8(done.stdout).unwrap();
    let all = said.lines().filter_map(|line| {
        let message: Value = serde_json::from_str(line).ok()?;
        let (target, program) = (&message["target"], message["executable"].as_str()?);
        let is_test = target["kind"][0] == "test";
        is_test.then(|| Some((target["name"].as_str()?.into(), program.into())))?
    });
    let all: HashMap<_, _> = all.collect();
    assert_eq!(all.len(), TESTS.len());
    all
}

/// Those that the README says to write.
fn settings(files: &Path) -> String {
    let readme = fs::read_to_string(files.join("README.md")).unwrap();
    let mut blocks = readme.split("```\n");
    let settings = blocks.find(|block| block.contains("\nworker = "));
    settings.unwrap().into()
}
