// The build scripts of the server and the worker are this file, and that of `oc-swarm` uses it. It gives them
// `SWARM_VERSION`, which they show to people.

use std::{env, process::Command};

pub fn main() {
    println!("cargo:rerun-if-env-changed=SWARM_VERSION");
    // Images are built without Git, and get it from `./version` outside.
    let given = env::var("SWARM_VERSION").unwrap_or_default();
    let version = if !given.is_empty() {
        given
    } else if env::var("PROFILE").is_ok_and(|profile| profile == "release") {
        // Nothing has this name, so Cargo asks each time. A commit or a change anywhere counts.
        println!("cargo:rerun-if-changed=always");
        ask()
    } else {
        // Each commit would build everything again, and only tests use these.
        "development".into()
    };
    println!("cargo:rustc-env=SWARM_VERSION={version}");
}

fn ask() -> String {
    let answer = Command::new("sh").arg("../../version").output();
    let answer = answer.ok().filter(|answer| answer.status.success());
    let version = answer.and_then(|answer| String::from_utf8(answer.stdout).ok());
    version.map_or("unknown".into(), |version| version.trim().to_owned())
}
