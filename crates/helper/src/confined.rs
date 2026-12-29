//! Keeps an agent daemon on a Mac to its proxy, and so to the destinations that it may use. In a container,
//! it has no other network. In an account of its own, it would have the one of the Mac.
//!
//! macOS can take that from a program and all that it starts, with a profile. Nothing in there can take the
//! profile off again, or get another one. This helper itself has none. It starts every command with one, and
//! commands without one don't exist: if `sandbox-exec` fails, so does the command.
//!
//! **Apple calls `sandbox-exec` deprecated.** So this tries at each start whether it still does what we
//! need, and no daemon runs without that.
//!
//! Everybody on the Mac can open the proxy's port. macOS says whose each connection is, and only our own
//! account gets through. So there is no password that somebody could find.

use std::{
    ffi::OsString,
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};

use swarm_protocol::streams::Opener;
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use crate::{connect_to_worker, ports, processes};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const DAEMON: &str = include_str!("confined/daemon.sb");
const SIGN_IN: &str = include_str!("confined/sign-in.sb");
/// The word that has this program try to get out.
pub const TRY: &str = "ways-out";
/// Programs ask this one for the addresses of names, which could tell somebody something.
const NAMES: &str = "/var/run/mDNSResponder";
const LONGEST_TRY: Duration = Duration::from_secs(20);
/// In the home folder. What macOS starts for the account is in there.
const LIBRARY: &str = "Library";
/// Has root's rights, and could have `cron` start something later, without a profile.
const CRONTAB: &str = "/usr/bin/crontab";
/// How often another program may have our port on the newer kind of address.
const TRIES: usize = 20;

#[derive(Clone, Copy, PartialEq)]
pub enum What {
    /// The daemon, and everything else that the worker runs next to it.
    Daemon,
    /// Signing in to Claude Code. That is all that anybody gets a terminal for there.
    SignIn,
}

struct Around {
    home: PathBuf,
    /// Of the proxy.
    port: u16,
}

/// Only in the account of a daemon.
static AROUND: OnceLock<Around> = OnceLock::new();

/// Keeps the proxy's port for us, also on the newer kind of address, where nobody answers. Otherwise a
/// daemon could reach somebody else's program there.
pub struct Port {
    listener: TcpListener,
    _newer: Option<TcpListener>,
}

/// From now on, all commands are confined. Fails if that doesn't work here.
pub async fn prepare() -> Result<Port, String> {
    let port = set_up().map_err(|error| cant(&error.to_string()))?;
    for what in [What::Daemon, What::SignIn] {
        try_out(what).await.map_err(|why| cant(&why))?;
    }
    Ok(port)
}

fn cant(why: &str) -> String {
    format!(
        "This agent doesn't start, because macOS can't keep it to its allowed destinations: {why}"
    )
}

fn set_up() -> io::Result<Port> {
    let home = std::env::var_os("HOME").unwrap_or_default();
    // The rules only know the real one.
    let home = std::fs::canonicalize(home)?;
    // The daemon can't make it, and trying the ways out needs it.
    std::fs::create_dir_all(home.join(LIBRARY))?;
    let port = reserve()?;
    let number = port.listener.local_addr()?.port();
    AROUND.get_or_init(|| Around { home, port: number });
    Ok(port)
}

fn reserve() -> io::Result<Port> {
    for _ in 0..TRIES {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let newer = match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            Ok(newer) => Some(newer),
            Err(error) if error.kind() == ErrorKind::AddrInUse => continue,
            // This Mac has no such addresses.
            Err(_) => None,
        };
        listener.set_nonblocking(true)?;
        return Ok(Port {
            listener,
            _newer: newer,
        });
    }
    Err(io::Error::other("no port is free"))
}

/// Our own program, which starts what follows in its arguments. Nothing if commands aren't confined.
pub fn command(what: What) -> Option<io::Result<Command>> {
    let around = AROUND.get()?;
    Some(processes::own_file().map(|own_file| {
        let mut home = OsString::from("HOME=");
        home.push(&around.home);
        let mut command = Command::new(SANDBOX_EXEC);
        command.arg("-D").arg(home);
        command.arg("-D").arg(format!("PORT={}", around.port));
        command.arg("-p").arg(match what {
            What::Daemon => DAEMON.to_owned(),
            What::SignIn => format!("{DAEMON}{SIGN_IN}"),
        });
        command.arg(own_file);
        command
    }))
}

/// What programs find in their environment, so that they use the proxy.
pub fn environment() -> Vec<(OsString, OsString)> {
    let Some(Around { port, .. }) = AROUND.get() else {
        return Vec::new();
    };
    let proxy = format!("http://127.0.0.1:{port}");
    let local = "localhost,127.0.0.1,::1".to_owned();
    let all = [
        ("HTTP_PROXY", &proxy),
        ("http_proxy", &proxy),
        ("HTTPS_PROXY", &proxy),
        ("https_proxy", &proxy),
        ("NO_PROXY", &local),
        ("no_proxy", &local),
    ];
    all.map(|(name, value)| (name.into(), value.into())).into()
}

/// Passes our own connections to the worker, which decides what they may reach.
pub async fn proxy(port: Port, opener: Opener) {
    let Ok(listener) = tokio::net::TcpListener::from_std(port.listener) else {
        return;
    };
    loop {
        // One after the other, so that others can't have us look at many at the same time.
        match listener.accept().await {
            Ok((program, _)) => {
                if ports::is_from_us(&program).await.unwrap_or_default() {
                    tokio::spawn(connect_to_worker(program, opener.clone()));
                }
            }
            // Too many open files, for example.
            Err(_) => sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Has our own program try to get out, with the same profile.
async fn try_out(what: What) -> Result<(), String> {
    let (Some(command), Some(around)) = (command(what), AROUND.get()) else {
        return Err("there is no profile.".into());
    };
    let explain = |error: io::Error| format!("{error}.");
    // Somebody listens there, so nothing but the profile can stop it.
    let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(explain)?;
    let other = (other.local_addr().map_err(explain)?.port(), other);
    let mut command = command.map_err(explain)?;
    command
        .args([TRY, &around.port.to_string(), &other.0.to_string()])
        .args((what == What::Daemon).then_some("alone"))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let done = timeout(LONGEST_TRY, command.output()).await;
    let done = done
        .map_err(|_| "trying it takes too long.".to_owned())?
        .map_err(|error| format!("{SANDBOX_EXEC} doesn't start: {error}."))?;
    if done.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    let said = said.trim().trim_end_matches('.');
    Err(match said {
        "" => format!("{SANDBOX_EXEC} ended with {}.", done.status),
        said => format!("{said}."),
    })
}

/// Runs with a profile, and fails if that leaves something open, or closes the proxy.
pub fn ways_out(proxy: &str, other: &str, alone: bool) -> io::Result<()> {
    let number = |port: &str| port.parse::<u16>().map_err(io::Error::other);
    let (proxy, other) = (number(proxy)?, number(other)?);
    let here = Ipv4Addr::LOCALHOST;
    TcpStream::connect((here, proxy))
        .map_err(|error| io::Error::other(format!("its proxy can't be reached: {error}")))?;
    let by_udp = || UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?.send_to(b"?", (here, other));
    let mut ways = vec![
        ("other ports", TcpStream::connect((here, other)).err()),
        ("UDP", by_udp().err()),
        ("looking up names", UnixStream::connect(NAMES).err()),
    ];
    // What something else starts later would have no profile. This only lists what is there.
    let lists = std::process::Command::new(CRONTAB)
        .arg("-l")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    ways.push(("programs with root's rights", lists.err()));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let new = home.join(LIBRARY).join(".swarm-try");
    ways.push((
        "changing what macOS starts",
        std::fs::create_dir(&new).err(),
    ));
    let _ = std::fs::remove_dir(new);
    // The mail service finds it under its usual name.
    let new = home.join(".FORWARD+swarm-try");
    ways.push(("names in capital letters", std::fs::create_dir(&new).err()));
    let _ = std::fs::remove_dir(new);
    if alone {
        ways.push(("listening", TcpListener::bind((here, 0)).err()));
    }
    for (way, refused) in ways {
        // Another error could go away again.
        if refused.is_none_or(|error| error.kind() != ErrorKind::PermissionDenied) {
            return Err(io::Error::other(format!("the profile doesn't stop {way}")));
        }
    }
    Ok(())
}
