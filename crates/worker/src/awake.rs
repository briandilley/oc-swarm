//! A Mac goes to sleep when nobody uses its keyboard for a while, also in the middle of an agent's
//! work. So this keeps it awake while anything runs here. It may sleep again after that.
//!
//! macOS has a program for this, `caffeinate`, which needs no rights. It only prevents sleep from
//! idling. Whoever chooses Sleep, presses the power button or closes a laptop still gets that, and
//! nothing here can change it. While a Mac sleeps, it also can't hear of new work. `pmset` can turn
//! sleep off for a Mac that is only a host.

use std::{
    path::{Path, PathBuf},
    process::{Stdio, id},
};

use swarm_protocol::v1::{SandboxReports, sandbox_report::Status};
use tokio::{
    process::{Child, Command},
    sync::watch,
};

use crate::backend::{Failure, Problems};

const CAFFEINATE: &str = "/usr/bin/caffeinate";

/// Only macOS has one. On Linux, whether the computer goes to sleep is up to its owner.
pub fn program() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(stand_in) = std::env::var_os("SWARM_TEST_CAFFEINATE") {
        return Some(stand_in.into());
    }
    cfg!(target_os = "macos").then(|| CAFFEINATE.into())
}

/// Runs until dropped, and the computer may sleep then. `reports` have to change now and then, also
/// without news, because that is when this looks whether the program still runs.
pub async fn stay(mut reports: watch::Receiver<SandboxReports>, program: &Path) {
    let problems = Problems::default();
    let mut running = None::<Child>;
    loop {
        let is_busy = is_busy(&reports.borrow_and_update());
        // Something else may have ended it.
        if let Some(child) = &mut running
            && !matches!(child.try_wait(), Ok(None))
        {
            running = None;
        }
        if is_busy && running.is_none() {
            let started = start(program);
            problems.note("keeping this computer awake".into(), &started);
            running = started.ok();
        }
        if !is_busy && let Some(mut child) = running.take() {
            // Fails if it has just ended.
            let _ = child.kill().await;
        }
        if reports.changed().await.is_err() {
            return;
        }
    }
}

/// Also while one is only being made, which can take minutes and waits for downloads.
fn is_busy(reports: &SandboxReports) -> bool {
    let mut all = reports.reports.iter();
    all.any(|one| matches!(one.status(), Status::Running | Status::Preparing))
}

fn start(program: &Path) -> Result<Child, Failure> {
    let mut command = Command::new(program);
    // It ends by itself once this process has, however that happens.
    command.args(["-i", "-w", &id().to_string()]);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let started = command.kill_on_drop(true).spawn();
    started.map_err(|error| {
        let program = program.display();
        anyhow::anyhow!("can't start {program}, so it may go to sleep during work: {error}").into()
    })
}

#[cfg(test)]
#[expect(dead_code, reason = "these tests copy nothing")]
#[path = "../../server/tests/support/executable.rs"]
mod executable;

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use rustix::process::{Pid, test_kill_process};
    use swarm_protocol::v1::SandboxReport;
    use tempfile::TempDir;
    use tokio::time::{sleep, timeout};

    use super::{executable::write_program, *};

    /// Stands in for `caffeinate`, and writes down how it was started.
    struct Program {
        folder: TempDir,
        path: PathBuf,
    }

    impl Program {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("caffeinate");
            let starts = folder.path().join("starts");
            let script = format!(
                "#!/bin/sh\necho \"$$ $*\" >> '{}'\nexec sleep 600\n",
                starts.display()
            );
            write_program(&path, script);
            Self { folder, path }
        }

        /// The process number of each start.
        fn starts(&self) -> Vec<Pid> {
            let starts = fs::read_to_string(self.folder.path().join("starts")).unwrap_or_default();
            let number = |line: &str| {
                let (number, words) = line.split_once(' ').unwrap();
                assert_eq!(words, format!("-i -w {}", id()));
                Pid::from_raw(number.parse().unwrap()).unwrap()
            };
            starts.lines().map(number).collect()
        }
    }

    fn runs(process: Pid) -> bool {
        test_kill_process(process).is_ok()
    }

    fn reports(all: &[Status]) -> SandboxReports {
        let one = |status: &Status| SandboxReport {
            status: (*status).into(),
            ..Default::default()
        };
        SandboxReports {
            reports: all.iter().map(one).collect(),
            ..Default::default()
        }
    }

    /// Says the same again and again, as a worker does, until `is_done`.
    async fn say(
        sender: &watch::Sender<SandboxReports>,
        all: &[Status],
        is_done: impl Fn() -> bool,
    ) {
        let said = async {
            while !is_done() {
                sender.send_replace(reports(all));
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(20), said).await.unwrap();
    }

    #[tokio::test]
    async fn stays_awake_from_the_first_sandbox_to_the_last() {
        let program = Program::new();
        let (sender, receiver) = watch::channel(SandboxReports::default());
        let path = program.path.clone();
        let staying = tokio::spawn(async move { stay(receiver, &path).await });

        // Those that don't run need nothing.
        for _ in 0..10 {
            sender.send_replace(reports(&[Status::Stopped, Status::Failed]));
            sleep(Duration::from_millis(20)).await;
        }
        assert!(program.starts().is_empty());

        say(&sender, &[Status::Preparing], || {
            program.starts().len() == 1
        })
        .await;
        let first = program.starts()[0];
        // More of them don't need another one, and it stays for the last.
        for all in [
            &[Status::Running, Status::Running][..],
            &[Status::Stopped, Status::Running],
        ] {
            for _ in 0..10 {
                sender.send_replace(reports(all));
                sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(program.starts(), [first]);
            assert!(runs(first));
        }
        say(&sender, &[Status::Stopped], || !runs(first)).await;

        // Again for the next one, also if something else ends it.
        say(&sender, &[Status::Running], || program.starts().len() == 2).await;
        let second = program.starts()[1];
        rustix::process::kill_process(second, rustix::process::Signal::KILL).unwrap();
        say(&sender, &[Status::Running], || program.starts().len() == 3).await;
        let third = program.starts()[2];
        assert!(!runs(second) && runs(third));

        // Nothing stays behind when the worker ends.
        staying.abort();
        say(&sender, &[], || !runs(third)).await;
    }

    #[tokio::test]
    async fn goes_on_without_the_program() {
        let (sender, receiver) = watch::channel(reports(&[Status::Running]));
        let staying = tokio::spawn(stay(receiver, Path::new("/nowhere/caffeinate")));
        for _ in 0..5 {
            sender.send_replace(reports(&[Status::Running]));
            sleep(Duration::from_millis(20)).await;
        }
        assert!(!staying.is_finished());
        drop(sender);
        timeout(Duration::from_secs(5), staying)
            .await
            .unwrap()
            .unwrap();
    }
}
