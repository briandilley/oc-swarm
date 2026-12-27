//! Tries whether containers can reach each other, for the worker. It runs in containers
//! that have nothing else in them, before any sandbox gets the same network.

use std::{io, net::Ipv4Addr, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
    time::{sleep, timeout},
};

/// Nothing that is tried here is far away.
const PATIENCE: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_millis(100);
/// The other container may only just be starting, and datagrams can get lost.
const TRIES: usize = 5;

/// Tells everyone who asks the secret, by TCP and UDP.
pub async fn answer(port: &str, secret: &str) -> io::Result<()> {
    let place = (
        Ipv4Addr::UNSPECIFIED,
        port.parse().map_err(io::Error::other)?,
    );
    let (listener, socket) = (
        TcpListener::bind(place).await?,
        UdpSocket::bind(place).await?,
    );
    let mut asked = [0; 16];
    loop {
        tokio::select! {
            connection = listener.accept() => if let Ok((mut stream, _)) = connection {
                let _ = stream.write_all(secret.as_bytes()).await;
            },
            question = socket.recv_from(&mut asked) => if let Ok((_, from)) = question {
                let _ = socket.send_to(secret.as_bytes(), from).await;
            },
        }
    }
}

/// Prints each place that knows the secret, such as `tcp/host.test:80` or `udp/10.0.0.1:53`,
/// and each of those like `open/10.0.0.1:80` that takes connections at all.
pub async fn reach(secret: String, places: Vec<String>) {
    let mut trying = JoinSet::new();
    for place in places {
        let secret = secret.clone();
        trying.spawn(async move {
            let reached = timeout(PATIENCE, try_often(&place, secret.as_bytes())).await;
            reached.unwrap_or_default().then_some(place)
        });
    }
    while let Some(tried) = trying.join_next().await {
        if let Ok(Some(place)) = tried {
            println!("{place}");
        }
    }
}

async fn try_often(place: &str, secret: &[u8]) -> bool {
    let Some((how, address)) = place.split_once('/') else {
        return false;
    };
    for _ in 0..TRIES {
        let reached = match how {
            "open" => TcpStream::connect(address).await.map(|_| true),
            "udp" => knows_by_udp(address, secret).await,
            _ => knows(address, secret).await,
        };
        if reached.unwrap_or_default() {
            return true;
        }
        sleep(PAUSE).await;
    }
    false
}

async fn knows(address: &str, secret: &[u8]) -> io::Result<bool> {
    let mut stream = TcpStream::connect(address).await?;
    let mut answer = vec![0; secret.len()];
    stream.read_exact(&mut answer).await?;
    Ok(answer == secret)
}

async fn knows_by_udp(address: &str, secret: &[u8]) -> io::Result<bool> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(address).await?;
    socket.send(b"?").await?;
    let mut answer = vec![0; secret.len()];
    let received = timeout(PATIENCE / TRIES as u32, socket.recv(&mut answer)).await;
    Ok(matches!(received, Ok(Ok(length)) if answer[..length] == *secret))
}
