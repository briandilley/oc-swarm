//! Removes what a test leaves behind with Docker. The tests of the server use this too.

use std::{
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);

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
        if left.is_empty() {
            // Most tests never make one.
            let normal = ["not found", "has active endpoints"];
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
            let remove: Vec<_> = ["rm", "-f"].into_iter().chain(ids).collect();
            // The last one is a kill that Docker hasn't finished after ten seconds.
            let normal = [
                "is already in progress",
                "No such container",
                "did not receive an exit event",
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
    let done = Command::new("docker").args(arguments).output();
    let done = done.map_err(|error| format!("Docker didn't start: {error}"))?;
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
