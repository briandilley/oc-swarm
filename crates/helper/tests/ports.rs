//! Ports directly on a computer, where other programs have some too.

mod support;

use std::{net::TcpListener, time::Duration};

use support::{PATIENCE, Sandbox, reply};
use swarm_protocol::v1::{
    Connect, ListPorts, Port, helper_reply::Body, helper_request::Body as Request,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

async fn ports(sandbox: &Sandbox) -> Vec<Port> {
    match sandbox.answer(Request::ListPorts(ListPorts {})).await {
        Some(Body::Ports(all)) => all.ports,
        other => panic!("{other:?}"),
    }
}

fn connect(port: u16) -> Request {
    Request::Connect(Connect { port: port.into() })
}

/// Everything here runs as one user, so the ports of this test count as the sandbox's.
#[tokio::test]
async fn finds_a_port_and_who_has_it_and_connects() {
    let sandbox = Sandbox::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let all = ports(&sandbox).await;
    let found = all.iter().find(|one| one.number == u32::from(port));
    let own = std::env::current_exe().unwrap();
    let name = own.file_name().unwrap().to_string_lossy().into_owned();
    let command = &found.unwrap().command;
    assert!(command.contains(&name), "{command}");

    let answers = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = server.accept().unwrap();
        let mut asked = [0; 5];
        stream.read_exact(&mut asked).unwrap();
        stream.write_all(b"hello ").unwrap();
        stream.write_all(&asked).unwrap();
    });
    let mut stream = sandbox.ask(connect(port)).await;
    assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
    stream.write_all(b"riley").await.unwrap();
    stream.flush().await.unwrap();
    let mut answer = String::new();
    let read = stream.read_to_string(&mut answer);
    timeout(PATIENCE, read).await.unwrap().unwrap();
    assert_eq!(answer, "hello riley");
    answers.join().unwrap();

    // It has closed the port since.
    assert!(
        ports(&sandbox)
            .await
            .iter()
            .all(|one| one.number != u32::from(port))
    );
    let expected = format!("Nothing answers on port {port}.");
    let refused = sandbox.answer(connect(port)).await;
    assert_eq!(refused, Some(Body::Problem(expected)));
}

#[tokio::test]
async fn nothing_goes_through_before_a_program_accepts() {
    let sandbox = Sandbox::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let mut stream = sandbox.ask(connect(port)).await;
    let early = timeout(Duration::from_secs(1), reply(&mut stream)).await;
    assert!(
        early.is_err(),
        "connected before anyone accepted: {early:?}"
    );
    let _taken = server.accept().unwrap();
    assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
}

/// Tries every port that somebody else has here right now. Usually there are some, such as those of the
/// system's own services.
#[tokio::test]
async fn never_connects_to_a_port_of_somebody_else() {
    let sandbox = Sandbox::new();
    let ours: Vec<_> = ports(&sandbox).await.iter().map(|one| one.number).collect();
    let mut tried = 0;
    for port in 1..=1023_u16 {
        // Only the system may open these, and this isn't root.
        if ours.contains(&port.into()) || std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
        {
            continue;
        }
        tried += 1;
        let refused = sandbox.answer(connect(port)).await;
        let expected = format!("Nothing answers on port {port}.");
        assert_eq!(refused, Some(Body::Problem(expected)));
    }
    println!("tried {tried} ports of others");
}

/// macOS has no sandbox that is alone on its computer.
#[test]
#[cfg(target_os = "macos")]
fn only_starts_if_it_knows_that_others_are_there() {
    for how in [&["serve"][..], &["serve", "no-proxy"]] {
        let refused = std::process::Command::new(support::HELPER)
            .args(how)
            .output()
            .unwrap();
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(
            !refused.status.success() && said.contains("others always share"),
            "{said}"
        );
    }
}
