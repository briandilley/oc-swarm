//! Terminals directly on a computer.

mod support;

use std::time::Duration;

use support::{PATIENCE, Sandbox, leave_behind, left_of, numbers_in, reply, runs};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        EndTerminals, ListTerminals, ShowTerminal, StartTerminal, TerminalInput, TerminalSize,
        end_terminals::Which, helper_reply::Body, helper_request::Body as Request,
    },
};
use tokio::time::{sleep, timeout};

/// A page that shows a terminal.
struct Page {
    stream: Stream,
    shown: u64,
    text: String,
}

impl Page {
    /// Starts a terminal with a shell, or with another program.
    async fn start(sandbox: &Sandbox, command: &[&str]) -> Self {
        let start = StartTerminal {
            id: "one".into(),
            size: size(80, 24),
            command: command.iter().copied().map(String::from).collect(),
            ..Default::default()
        };
        let started = sandbox.answer(Request::StartTerminal(start)).await;
        assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
        let show = ShowTerminal {
            id: "one".into(),
            page: "page".into(),
            ..Default::default()
        };
        let mut stream = sandbox.ask(Request::ShowTerminal(show)).await;
        let shown = reply(&mut stream).await;
        assert!(matches!(shown, Some(Body::TerminalShown(_))), "{shown:?}");
        Self {
            stream,
            shown: 0,
            text: String::new(),
        }
    }

    async fn tell(&mut self, typed: &str, size: Option<TerminalSize>) {
        let input = TerminalInput {
            typed: typed.into(),
            size,
            shown: self.shown,
            active: false,
        };
        streams::write(&mut self.stream, &input).await.unwrap();
    }

    /// Shows what comes, up to this text or to the end of the terminal.
    async fn until(&mut self, text: &str) -> Option<i32> {
        let read = async {
            while !self.text.contains(text) {
                match reply(&mut self.stream).await {
                    Some(Body::Stdout(bytes)) => {
                        self.shown += bytes.len() as u64;
                        self.text += &String::from_utf8_lossy(&bytes);
                        self.tell("", None).await;
                    }
                    Some(Body::Exit(code)) => return Some(code),
                    other => panic!("{other:?} after {}", self.text),
                }
            }
            None
        };
        let read = timeout(PATIENCE, read).await;
        read.unwrap_or_else(|_| panic!("no {text:?} in {:?}", self.text))
    }
}

fn size(columns: u32, rows: u32) -> Option<TerminalSize> {
    Some(TerminalSize { columns, rows })
}

async fn end(sandbox: &Sandbox, unless_busy: bool) -> Option<Body> {
    let end = EndTerminals {
        which: Some(Which::All(true)),
        unless_busy,
    };
    sandbox.answer(Request::EndTerminals(end)).await
}

#[tokio::test]
async fn a_shell_finds_a_real_terminal() {
    let sandbox = Sandbox::new();
    let mut page = Page::start(&sandbox, &[]).await;
    // Written like this, the line itself doesn't look like its answer.
    page.tell("test -t 0 && stty size && echo $((40 + 2)).\r", None)
        .await;
    assert_eq!(page.until("42.").await, None);
    assert!(page.text.contains("24 80"), "{}", page.text);
    page.tell("stty size; echo $((40 + 3)).\r", size(100, 30))
        .await;
    assert_eq!(page.until("43.").await, None);
    assert!(page.text.contains("30 100"), "{}", page.text);

    let list = ListTerminals {
        with_programs: true,
    };
    let Some(Body::Terminals(all)) = sandbox.answer(Request::ListTerminals(list)).await else {
        panic!("no list");
    };
    assert_eq!(all.terminals.len(), 1);
    // This test itself, because it runs as the same user. The helper is left out.
    let names = all.programs.unwrap().names;
    assert!(
        !names.is_empty() && !names.contains(&"swarm-helper".into()),
        "{names:?}"
    );

    page.tell("exit 5\r", None).await;
    assert_eq!(page.until("never").await, Some(5));
}

#[tokio::test]
async fn nothing_stays_when_a_terminal_ends() {
    let sandbox = Sandbox::new();
    let mut page = Page::start(&sandbox, &[]).await;
    page.tell("echo $((40 + 2)).\r", None).await;
    page.until("42.").await;
    let numbers = sandbox.home().join("numbers");
    let script = sandbox.home().join("leave");
    std::fs::write(&script, leave_behind(&numbers)).unwrap();
    page.tell(&format!("sh {}\r", script.display()), None).await;
    let all = numbers_in(&numbers, 4).await;
    sleep(Duration::from_secs(1)).await;
    assert!(all.iter().all(|one| runs(*one)), "{all:?}");

    // More than the shell runs, although all of it has lost its parent.
    let busy = end(&sandbox, true).await;
    assert!(matches!(busy, Some(Body::TerminalBusy(_))), "{busy:?}");
    assert!(all.iter().all(|one| runs(*one)), "{all:?}");
    let ended = end(&sandbox, false).await;
    assert!(matches!(ended, Some(Body::Done(_))), "{ended:?}");
    assert_eq!(left_of(&all).await, []);
}

#[tokio::test]
async fn a_shell_that_ends_takes_everything_with_it() {
    let sandbox = Sandbox::new();
    let numbers = sandbox.home().join("numbers");
    // Prints more at its end than the system keeps for a terminal.
    let script = leave_behind(&numbers) + "; seq 1 20000; echo last; exit 3";
    let mut page = Page::start(&sandbox, &["sh", "-c", &script]).await;
    assert_eq!(page.until("never").await, Some(3));
    assert!(page.text.contains("\r\n20000\r\nlast\r\n"));
    let all = numbers_in(&numbers, 4).await;
    assert_eq!(left_of(&all).await, []);
}
