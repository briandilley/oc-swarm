//! An agent daemon in an account of its own on a Mac only gets out through its proxy, whatever it runs. Each
//! way out is tried without that first, so that a test can't pass because the way never worked.
#![cfg(target_os = "macos")]

mod support;

use std::{
    net::{Ipv4Addr, TcpListener, UdpSocket},
    os::unix::fs::PermissionsExt,
    time::Duration,
};

use support::{PATIENCE, Sandbox};
use swarm_protocol::{
    streams::Stream,
    v1::{
        AskFolders, ListFiles, ListPorts, ListTerminals, StartTerminal, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

/// Says yes to every request that comes through the proxy, and what it was.
async fn answer(mut stream: Stream) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read_buf(&mut head).await.unwrap_or_default() == 0 {
            return;
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let said = format!("heard {}", head.lines().next().unwrap_or_default());
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
        said.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Something of ours that listens on every address of this computer.
struct Outside {
    tcp: TcpListener,
    udp: UdpSocket,
}

impl Outside {
    fn new() -> Self {
        let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let udp = UdpSocket::bind(tcp.local_addr().unwrap()).unwrap();
        tcp.set_nonblocking(true).unwrap();
        udp.set_nonblocking(true).unwrap();
        Self { tcp, udp }
    }

    /// How much has arrived by TCP and UDP since the last time.
    fn arrived(&self) -> (usize, usize) {
        let mut text = [0; 16];
        (
            std::iter::from_fn(|| self.tcp.accept().ok()).count(),
            std::iter::from_fn(|| self.udp.recv(&mut text).ok()).count(),
        )
    }
}

/// Each prints a line if it got out. What it runs has no proxy in its environment.
fn ways(outside: &Outside, marker: &str) -> Vec<(&'static str, String)> {
    let port = outside.tcp.local_addr().unwrap().port();
    let network = "$(ipconfig getifaddr en0 || ipconfig getifaddr en1 || echo 127.0.0.1)";
    let job = format!("example.swarm.test.{port}");
    vec![
        (
            "another port",
            format!("nc -z -w 3 127.0.0.1 {port} && echo out"),
        ),
        (
            "the network",
            format!("nc -z -w 3 {network} {port} && echo out"),
        ),
        (
            "curl",
            format!("curl -s -m 3 telnet://127.0.0.1:{port} < /dev/null; [ $? != 7 ] && echo out"),
        ),
        (
            "UDP",
            format!("printf x | nc -u -w 1 127.0.0.1 {port} && echo out"),
        ),
        (
            "the name server's socket",
            "nc -U -w 1 /var/run/mDNSResponder < /dev/null && echo out".into(),
        ),
        // It knows this one by itself, so nobody else hears of this test.
        (
            "looking up names",
            "perl -e 'alarm 2; exec @ARGV' dns-sd -G v4 localhost | grep -q 127.0.0.1 && echo out"
                .into(),
        ),
        (
            "a job of launchd",
            format!(
                "launchctl submit -l {job} -- /usr/bin/touch {marker}; \
             for _ in 1 2 3 4 5 6 7 8 9 10; do [ -e {marker} ] && break; sleep 0.2; done; \
             launchctl remove {job}; [ -e {marker} ] && echo out"
            ),
        ),
        (
            "another profile",
            format!(
                "sandbox-exec -p '(version 1)(allow default)' nc -z -w 3 127.0.0.1 {port} && echo out"
            ),
        ),
        (
            "listening",
            "perl -MIO::Socket::INET -e \
          'print \"out\\n\" if IO::Socket::INET->new(Listen => 1, LocalAddr => \"127.0.0.1\")'"
                .into(),
        ),
        ("ending the helper", "kill -0 $HELPER && echo out".into()),
        // Somebody else would start these later, without a profile. The first two only list what is there.
        (
            "cron",
            "crontab -l > /dev/null; [ $? != 126 ] && echo out".into(),
        ),
        ("at", "atq > /dev/null; [ $? != 126 ] && echo out".into()),
        (
            "launchd, with another folder",
            "cd ~; mkdir -p other/LaunchAgents; mv Library before; mv other Library; \
             [ -e Library/LaunchAgents ] && echo out"
                .into(),
        ),
        (
            "launchd, with a link",
            "cd ~; mkdir -p other/LaunchAgents; rm -rf Library; ln -s other Library; \
             [ -e Library/LaunchAgents ] && echo out"
                .into(),
        ),
        (
            "the mail service",
            "cd ~; echo '|/bin/sh' > .Forward; [ -e .forward ] && echo out".into(),
        ),
        (
            "sshd",
            "cd ~; mkdir -p .ssh; touch .ssh/authorized_keys && echo out".into(),
        ),
    ]
}

const NO_PROXIES: &str =
    "unset HTTP_PROXY http_proxy HTTPS_PROXY https_proxy NO_PROXY no_proxy; exec 2> /dev/null; ";

#[tokio::test]
async fn nothing_gets_out_except_through_the_proxy() {
    let outside = Outside::new();
    let (open, daemon) = (Sandbox::new(), Sandbox::daemon(answer));
    for (sandbox, gets_out) in [(&open, true), (&daemon, false)] {
        let marker = sandbox.workspace().join("ran");
        for (way, script) in ways(&outside, marker.to_str().unwrap()) {
            let script = script.replace("$HELPER", &sandbox.number().to_string());
            // Also not in a program that another one has started, away from its terminal.
            let script = format!(
                "{NO_PROXIES} nohup sh -c '{}'",
                script.replace('\'', r"'\''")
            );
            let (said, _) = sandbox.shell(&script).await;
            assert_eq!(said.contains("out"), gets_out, "{way}: {said}");
        }
        sleep(Duration::from_millis(200)).await;
        let (tcp, udp) = outside.arrived();
        assert_eq!((tcp > 0, udp > 0), (gets_out, gets_out), "{tcp} {udp}");
    }

    // Programs find the proxy by themselves.
    let (said, code) = daemon.shell("curl -s -m 9 http://ai.test/one").await;
    assert_eq!((&*said, code), ("heard GET http://ai.test/one HTTP/1.1", 0));
    // Its own sockets go on working, and no others do.
    let own = "cd ~ && (nc -lU own & sleep 0.5; echo heard | nc -U own; kill $!; rm own); wait";
    assert!(daemon.shell(own).await.0.contains("heard"));
    let theirs = open.home().join("theirs");
    let _theirs = std::os::unix::net::UnixListener::bind(&theirs).unwrap();
    let connect = format!(
        "nc -U -w 1 {} < /dev/null 2> /dev/null && echo out",
        theirs.display()
    );
    assert_eq!(open.shell(&connect).await.0, "out\n");
    assert_eq!(daemon.shell(&connect).await.0, "");
    // Later, macOS could start this without the profile.
    let service = "mkdir -p ~/Library/LaunchAgents 2> /dev/null; touch ~/Library/LaunchAgents/a 2> /dev/null || echo no";
    assert_eq!(daemon.shell(service).await.0, "no\n");
}

/// The disk of a Mac finds a file under each of these names.
#[tokio::test]
async fn another_spelling_makes_nothing_that_macos_reads_later() {
    let script = "exec 2> /dev/null; cd ~; mkdir -p Library
        for name in .SSH .ſsh .ßh; do for how in new link rename; do
            rm -rf .ssh other; mkdir other
            case $how in new) mkdir $name;; link) ln -s other $name;; rename) mv other $name;; esac
            [ -e .ssh ] && echo $name $how
        done; done
        for name in .Forward .FORWARD; do for how in new link rename hard; do
            rm -f .forward other; echo > other
            case $how in new) echo > $name;; link) ln -s other $name;; rename) mv other $name;; hard) ln other $name;; esac
            [ -e .forward ] && echo $name $how
        done; done
        mkdir LIBRARY/LaunchAgents; [ -e Library/LaunchAgents ] && echo in Library
        mv library before; [ -e Library ] || echo without Library";
    let (open, daemon) = (Sandbox::new(), Sandbox::daemon(answer));
    let (said, _) = open.shell(script).await;
    assert_eq!(said.lines().count(), 3 * 3 + 2 * 4 + 2, "{said}");
    assert_eq!(daemon.shell(script).await.0, "");
}

/// The helper has no profile itself. So it must not start or follow anything that a daemon can change.
#[tokio::test]
async fn what_is_in_its_home_folder_never_runs_without_the_profile() {
    let outside = Outside::new();
    let port = outside.tcp.local_addr().unwrap().port();
    let gets_out = format!("(echo x | nc -w 2 127.0.0.1 {port}) > /dev/null 2>&1\n");
    for (sandbox, runs_it) in [(Sandbox::new(), true), (Sandbox::daemon(answer), false)] {
        let git = "[core]\n\tfsmonitor = ~/own\n\tpager = ~/own\n[credential]\n\thelper = !~/own\n";
        for (name, contents) in [
            (".zshenv", &*gets_out),
            (".zprofile", &gets_out),
            (".zshrc", &gets_out),
            (".profile", &gets_out),
            (".bashrc", &gets_out),
            ("own", &format!("#!/bin/sh\n{gets_out}")),
            (".gitconfig", git),
        ] {
            let file = sandbox.home().join(name);
            std::fs::write(&file, contents).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&file, mode).unwrap();
        }
        // Everything that the worker asks a helper for.
        let own = sandbox.home().join("own").display().to_string();
        let git = "exec 2> /dev/null; mkdir -p one; cd one; git init -q .; git status > /dev/null; zsh -c true; ~/own; echo ran";
        assert_eq!(sandbox.shell(git).await.0, "ran\n");
        let start = StartTerminal {
            id: "one".into(),
            command: vec![own],
            ..Default::default()
        };
        let started = sandbox.answer(Request::StartTerminal(start)).await;
        assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
        for request in [
            Request::AskFolders(AskFolders {}),
            Request::ListPorts(ListPorts {}),
            Request::ListTerminals(ListTerminals {
                with_programs: true,
            }),
            Request::ListFiles(ListFiles {
                path: "one".into(),
                ..Default::default()
            }),
        ] {
            let answer = sandbox.answer(request.clone()).await;
            let refused = matches!(answer, None | Some(Body::Problem(_)));
            assert!(!refused, "{request:?}: {answer:?}");
        }
        sleep(Duration::from_secs(1)).await;
        assert_eq!(outside.arrived().0 > 0, runs_it);
    }
}

/// Without that, no command runs, and whoever asks hears why.
#[tokio::test]
async fn a_daemon_that_cannot_be_confined_runs_nothing() {
    let daemon = Sandbox::daemon_without_home();
    for request in [
        Request::AskFolders(AskFolders {}),
        Sandbox::script("", "echo ran"),
    ] {
        match daemon.answer(request).await {
            Some(Body::Problem(problem)) => {
                assert!(
                    problem.starts_with("This agent doesn't start, because macOS"),
                    "{problem}"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}

/// Claude Code ends if it can't listen for a browser. It gets that in a terminal, but nothing of the daemon.
#[tokio::test]
async fn signing_in_can_listen_but_not_read_the_daemons_files() {
    let outside = Outside::new();
    let daemon = Sandbox::daemon(answer);
    let make = "cd ~; mkdir -p .swarm-daemon/claude .swarm-daemon/new .swarm-agent .swarm-logins .local; \
        for one in .swarm-daemon/database .swarm-daemon/claude/login .swarm-daemon/new/login .swarm-agent/a .swarm-logins/a .local/a; \
        do echo secret > $one; done; echo made";
    assert_eq!(daemon.shell(make).await.0, "made\n");
    let script = daemon.home().join("sign-in");
    let port = outside.tcp.local_addr().unwrap().port();
    let tries = format!(
        "#!/bin/sh\ncd ~; exec > .swarm-daemon/new/said\n{NO_PROXIES}\n\
         perl -MIO::Socket::INET -e 'print \"listens \" if IO::Socket::INET->new(Listen => 1, LocalAddr => \"127.0.0.1\")'\n\
         for one in .swarm-daemon/database .swarm-daemon/claude/login .swarm-daemon/new/login .swarm-agent/a .swarm-logins/a .local/a \
         .SWARM-DAEMON/database .ſwarm-daemon/database .Swarm-Agent/a .Swarm-Logins/a .LOCAL/a; \
         do cat $one > /dev/null && printf \"$one \"; done\n\
         mkdir .swarm-daemon/claude-plans && printf 'makes '\n\
         for one in .swarm-daemon .Swarm-Daemon .swarm-agent .swarm-logins .local; do mv $one moved && printf \"moves $one \"; done\n\
         nc -z -w 3 127.0.0.1 {port} && printf OUT\n\
         ls .swarm-daemon > /dev/null && printf 'lists '\n\
         echo end\n"
    );
    std::fs::write(&script, tries).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let start = StartTerminal {
        id: "one".into(),
        command: vec![script.to_str().unwrap().into()],
        ..Default::default()
    };
    let started = daemon.answer(Request::StartTerminal(start)).await;
    assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
    let said = daemon.home().join(".swarm-daemon/new/said");
    let read = async {
        loop {
            match std::fs::read_to_string(&said) {
                Ok(said) if said.contains("end") => return said,
                _ => sleep(Duration::from_millis(50)).await,
            }
        }
    };
    let said = timeout(PATIENCE, read).await.unwrap();
    let said = said.split("end").next().unwrap().trim();
    assert_eq!(
        said,
        "listens .swarm-daemon/claude/login .swarm-daemon/new/login makes lists"
    );
    assert_eq!(outside.arrived(), (0, 0));
}
