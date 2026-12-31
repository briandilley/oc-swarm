//! Tries whether this program gets to the server, for `deploy/host` on a Mac. macOS asks somebody at its screen whether a program
//! may use the local network, and only once that program has tried. So launchd runs this before the worker changes.
//!
//! It only opens a connection. It sends nothing, and knows no key or code.

use std::{
    io::{self, ErrorKind},
    net::{TcpStream, ToSocketAddrs},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::Context;
use url::Url;

const EVERY: Duration = Duration::from_secs(1);
const LONGEST_TRY: Duration = Duration::from_secs(5);
/// For a server that is just starting.
const OTHER_PROBLEMS: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
enum Said {
    Reached,
    /// macOS says this while it keeps a program out, and also if there is really no way.
    KeptOut,
    NoAnswer(String),
}

/// Goes on while macOS keeps it out, because macOS shows no question for a program that ends soon. The last line says how it
/// is: `reached`, `kept out`, or `no answer` with the reason.
pub fn run(server: &Url, longest: Duration) -> anyhow::Result<bool> {
    let host = server.host_str().context("the address has no name")?;
    // With brackets, it would be looked up as a name.
    let host = host.trim_matches(['[', ']']);
    let port = server.port_or_known_default().unwrap_or(443);
    let last = repeat(
        longest,
        EVERY,
        OTHER_PROBLEMS,
        || attempt(host, port),
        |said| match said {
            Said::Reached => println!("reached"),
            Said::KeptOut => println!("kept out"),
            Said::NoAnswer(why) => println!("no answer: {why}"),
        },
    );
    Ok(last == Said::Reached)
}

/// Says each change, and what it was at the end.
fn repeat(
    longest: Duration,
    every: Duration,
    other_problems: Duration,
    mut attempt: impl FnMut() -> Said,
    mut say: impl FnMut(&Said),
) -> Said {
    let start = Instant::now();
    let mut said = None;
    let mut problem_since = None;
    loop {
        let now = attempt();
        if matches!(now, Said::NoAnswer(_)) {
            let since = *problem_since.get_or_insert_with(Instant::now);
            // Not said before that, because whoever reads it stops waiting.
            if since.elapsed() >= other_problems || start.elapsed() >= longest {
                say(&now);
                return now;
            }
        } else {
            problem_since = None;
            if said.as_ref() != Some(&now) {
                say(&now);
            }
            if now == Said::Reached || start.elapsed() >= longest {
                return now;
            }
            said = Some(now);
        }
        sleep(every);
    }
}

fn attempt(host: &str, port: u16) -> Said {
    let addresses = match (host, port).to_socket_addrs() {
        Ok(addresses) => addresses,
        Err(error) => return not_found(host, &error),
    };
    let tries =
        addresses.map(|address| TcpStream::connect_timeout(&address, LONGEST_TRY).map(drop));
    result_of(tries)
}

/// macOS asks other computers in the local network for such a name, and that needs the same permission.
fn not_found(host: &str, error: &io::Error) -> Said {
    if host.trim_end_matches('.').ends_with(".local") {
        Said::KeptOut
    } else {
        Said::NoAnswer(error.to_string())
    }
}

/// The worker uses whichever address works, so one is enough.
fn result_of(tries: impl Iterator<Item = io::Result<()>>) -> Said {
    let mut said = Said::NoAnswer("the name has no address".into());
    for one in tries {
        match one {
            Ok(()) => return Said::Reached,
            Err(error) if error.kind() == ErrorKind::HostUnreachable => said = Said::KeptOut,
            Err(error) if said != Said::KeptOut => said = Said::NoAnswer(error.to_string()),
            Err(_) => {}
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use std::{io::Read, net::TcpListener};

    use super::*;

    const SOON: Duration = Duration::from_millis(1);
    const LATE: Duration = Duration::from_secs(20);

    fn error(kind: ErrorKind) -> io::Result<()> {
        Err(kind.into())
    }

    #[test]
    fn reaches_a_server_without_a_word() {
        for address in ["127.0.0.1", "[::1]"] {
            let Ok(listener) = TcpListener::bind(format!("{address}:0")) else {
                // Not every computer has the second one.
                assert_eq!(address, "[::1]");
                continue;
            };
            let port = listener.local_addr().unwrap().port();
            let server = format!("https://{address}:{port}/").parse().unwrap();
            assert!(run(&server, LATE).unwrap());
            let mut heard = Vec::new();
            listener
                .accept()
                .unwrap()
                .0
                .read_to_end(&mut heard)
                .unwrap();
            assert_eq!(heard, b"");
        }
    }

    #[test]
    fn one_address_that_works_is_enough() {
        let kept_out = || error(ErrorKind::HostUnreachable);
        let refused = || error(ErrorKind::ConnectionRefused);
        assert_eq!(result_of([kept_out(), Ok(())].into_iter()), Said::Reached);
        assert_eq!(
            result_of([kept_out(), refused()].into_iter()),
            Said::KeptOut
        );
        assert_eq!(
            result_of([refused(), kept_out()].into_iter()),
            Said::KeptOut
        );
        assert!(matches!(
            result_of([refused()].into_iter()),
            Said::NoAnswer(_)
        ));
        assert!(matches!(result_of([].into_iter()), Said::NoAnswer(_)));
    }

    #[test]
    fn a_name_of_the_local_network_that_is_not_found_may_be_kept_out() {
        let unknown = || io::Error::other("nodename nor servname provided");
        assert_eq!(not_found("home-server.local", &unknown()), Said::KeptOut);
        for other in ["home-server", "local", "example.com"] {
            assert!(matches!(not_found(other, &unknown()), Said::NoAnswer(_)));
        }
    }

    #[test]
    fn goes_on_while_it_is_kept_out_and_says_only_what_changed() {
        let mut answers = vec![Said::Reached, Said::KeptOut, Said::KeptOut, Said::KeptOut];
        let mut lines = Vec::new();
        let last = repeat(
            LATE,
            SOON,
            LATE,
            || answers.pop().unwrap(),
            |said| lines.push(format!("{said:?}")),
        );
        assert_eq!(last, Said::Reached);
        assert_eq!(lines, ["KeptOut", "Reached"]);
    }

    #[test]
    fn ends_when_nobody_answers_the_question() {
        let last = repeat(5 * SOON, SOON, LATE, || Said::KeptOut, |_| {});
        assert_eq!(last, Said::KeptOut);
    }

    /// A click can't help there, so nobody should wait for one.
    #[test]
    fn soon_gives_up_on_any_other_problem() {
        let mut lines = 0;
        let refused = || Said::NoAnswer("refused".into());
        let last = repeat(LATE, SOON, 5 * SOON, refused, |_| lines += 1);
        assert_eq!((last, lines), (refused(), 1));
    }
}
