//! Removes what a test leaves behind with Docker. The tests of the server use this too.

use std::{
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);
/// Docker can get stuck on one container, and then never answers about it.
const ANSWER_LIMIT: Duration = Duration::from_secs(30);
const NO_ANSWER: &str = "no answer";

/// Ends once nothing of a test's own host is left, no matter who removed it. Its worker may
/// still be removing the same containers.
pub fn remove_all(host: &str) {
    // Without a name, the filter could fit more than what this test made.
    assert!(
        !host.is_empty(),
        "a test cleans up for a host without an ID"
    );
    if let Err(problem) = try_to_remove(host) {
        // A second panic would hide why the test failed.
        if std::thread::panicking() {
            eprintln!("Cleaning up failed too: {problem}");
        } else {
            panic!("{problem}");
        }
    }
}

fn try_to_remove(host: &str) -> Result<(), String> {
    let filter = format!("label=swarm.host={host}");
    let format = "{{.ID}} {{.Names}} ({{.Status}})";
    let network = format!("swarm-{host}");
    let start = Instant::now();
    loop {
        let shown = docker(&["ps", "-a", "--filter", &filter, "--format", format], &[])?;
        let mut left: Vec<_> = shown.lines().map(str::to_owned).collect();
        // Of a worker's check that was interrupted.
        let images = docker(&["images", "-q", "--filter", &filter], &[])?;
        if left.is_empty() && !images.is_empty() {
            for image in images.lines() {
                // The worker may be removing it too.
                let gone = ["No such image", "does not exist", "unrecognized image"];
                let normal = [&gone[..], &["conflict", NO_ANSWER]].concat();
                docker(&["rmi", image], &normal)?;
                left.push(format!("image {image}"));
            }
        } else if left.is_empty() {
            // Most tests never make one. Docker 20 says that in other words.
            let normal = ["not found", "No such network", "has active endpoints"];
            docker(&["network", "rm", &network], &normal)?;
            let filter = format!("name=^{network}$");
            let format = "network {{.Name}}";
            let shown = docker(
                &["network", "ls", "--filter", &filter, "--format", format],
                &[],
            )?;
            left.extend(shown.lines().map(str::to_owned));
            if left.is_empty() {
                return Ok(());
            }
        } else {
            let ids = left.iter().filter_map(|one| one.split(' ').next());
            let remove: Vec<_> = ["rm", "-f", "-v"].into_iter().chain(ids).collect();
            // The last one is a kill that Docker hasn't finished after ten seconds.
            let normal = [
                "is already in progress",
                "No such container",
                "did not receive an exit event",
                NO_ANSWER,
            ];
            docker(&remove, &normal)?;
        }
        if start.elapsed() > LIMIT {
            return Err(format!("still there after a minute: {}", left.join(", ")));
        }
        sleep(Duration::from_millis(100));
    }
}

/// What it says, unless it has a problem that isn't one of the `normal` ones.
fn docker(arguments: &[&str], normal: &[&str]) -> Result<String, String> {
    let mut command = Command::new("docker");
    let command = command.args(arguments).stdin(Stdio::null());
    let started = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut started = started.map_err(|error| format!("Docker didn't start: {error}"))?;
    let start = Instant::now();
    while matches!(started.try_wait(), Ok(None)) {
        if start.elapsed() > ANSWER_LIMIT {
            let _ = started.kill();
            let _ = started.wait();
            if normal.contains(&NO_ANSWER) {
                return Ok(String::new());
            }
            return Err(format!("docker {arguments:?}: {NO_ANSWER}"));
        }
        sleep(Duration::from_millis(10));
    }
    let done = started.wait_with_output();
    let done = done.map_err(|error| format!("docker {arguments:?}: {error}"))?;
    let problems = String::from_utf8_lossy(&done.stderr);
    // The last line of some versions only repeats that something went wrong.
    let mut problems = problems.lines().filter(|line| line.contains("rror"));
    let is_normal = |line: &str| normal.iter().any(|one| line.contains(one));
    let unknown = problems.clone().find(|line| !is_normal(line));
    if done.status.success() || (unknown.is_none() && problems.next().is_some()) {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    Err(format!("docker {arguments:?}: {done:?}"))
}
