//! A database that restarts.

use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::watch,
};

use super::postgres;

/// Forwards connections to PostgreSQL until the test cuts them. Then it refuses new ones, as
/// while a database restarts.
pub struct Link {
    pub address: String,
    pub up: watch::Sender<bool>,
}

impl Link {
    pub async fn new(up: bool) -> Self {
        let mut listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (up, mut state) = watch::channel(up);
        let own = address.clone();
        tokio::spawn(async move {
            loop {
                if !*state.borrow_and_update() {
                    drop(listener);
                    if state.wait_for(|up| *up).await.is_err() {
                        return;
                    }
                    listener = TcpListener::bind(&own).await.unwrap();
                }
                let mut client = tokio::select! {
                    client = listener.accept() => client.unwrap().0,
                    changed = state.changed() => match changed {
                        Ok(()) => continue,
                        Err(_) => return,
                    },
                };
                let mut state = state.clone();
                tokio::spawn(async move {
                    let mut server = TcpStream::connect(postgres()).await.unwrap();
                    tokio::select! {
                        _ = copy_bidirectional(&mut client, &mut server) => {}
                        _ = state.wait_for(|up| !up) => {}
                    }
                });
            }
        });
        Self { address, up }
    }
}
