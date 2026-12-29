//! The real program with the real systemd, in a virtual machine: everything about sandboxes that run.
//! `machine.pl` has the tests, and runs in there as root.
#![cfg(target_os = "linux")]

#[path = "support/machine.rs"]
mod support;

use std::fs;

use support::{Machine, Size};

const DOCKERFILE: &str = include_str!("machine.Dockerfile");
const TESTS: &str = include_str!("machine.pl");
/// Usually it takes less than a minute.
const SIZE: Size = Size {
    memory_mb: 2048,
    processors: 2,
    disk_gb: 3,
    longest: 150,
};

#[test]
#[ignore = "needs /dev/kvm"]
fn sandboxes_run_in_their_accounts() {
    let machine = Machine::new();
    fs::write(machine.files().join("machine.pl"), TESTS).unwrap();
    let image = "swarm-test-accounts-machine";
    let said = machine.run(image, DOCKERFILE, "perl /tests/machine.pl", &SIZE);
    println!("{said}");
    let failed: Vec<_> = said
        .lines()
        .filter(|line| line.starts_with("not ok"))
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(
        said.contains("\nall tests ran\nended with 0\n"),
        "it stopped too early"
    );
}
