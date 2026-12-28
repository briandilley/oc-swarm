//! Logins for Git hosts directly on a computer, where nobody else may get them.

mod support;

use std::os::unix::fs::PermissionsExt;

use support::{HELPER, Sandbox};
use swarm_protocol::{
    LOGINS,
    streams::{self, Stream},
    v1::{Login, LoginRequest},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Answers like the worker and the server.
async fn give_login(mut stream: Stream) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let expected = format!("CONNECT {LOGINS}:80 HTTP/1.1\r\n\r\n");
    assert_eq!(String::from_utf8(head).unwrap(), expected);
    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    let request: LoginRequest = streams::read(&mut stream).await.unwrap();
    let login = if request.host == "github.com" {
        Login {
            username: "alex".into(),
            password: "secret".into(),
            expires_at: 7,
            ..Default::default()
        }
    } else {
        Login {
            problem: format!("No login for {}.", request.host),
            ..Default::default()
        }
    };
    streams::write(&mut stream, &login).await.unwrap();
}

fn ask(host: &str) -> String {
    format!("printf 'protocol=https\\nhost={host}\\n\\n' | '{HELPER}' git-login get")
}

#[tokio::test]
async fn git_gets_a_login_through_a_socket_that_only_this_user_can_reach() {
    let sandbox = Sandbox::with(give_login);
    let (said, code) = sandbox.shell(&ask("github.com")).await;
    let expected = "username=alex\npassword=secret\npassword_expiry_utc=7\n";
    assert_eq!((&*said, code), (expected, 0));
    let (said, code) = sandbox.shell(&ask("example.com")).await;
    let expected = "OpenCode Swarm: No login for example.com.\n";
    assert_eq!((&*said, code), (expected, 1));

    let (socket, _) = sandbox.shell("printf %s \"$SWARM_LOGINS\"").await;
    let folder = std::path::Path::new(&socket).parent().unwrap();
    assert!(folder.starts_with(sandbox.home()), "{socket}");
    let rights = folder.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(rights, 0o700);
}
