mod access;
mod audit;
mod commands;
mod database;
mod hosts;
mod identity;
mod limits;
mod name;
mod password;
mod people;
mod sandboxes;
mod settings;
mod token;
mod web;
mod worker;

use std::{
    io::{IsTerminal, stdout},
    net::TcpListener,
    path::PathBuf,
    time::Duration,
};

use anyhow::Context;
use axum_server::{Handle, tls_rustls::RustlsConfig};
use clap::Parser;
use database::Database;
use hosts::Hosts;
use identity::Identity;
use settings::Settings;
use tokio::{
    signal::unix::{SignalKind, signal},
    time::sleep,
};
use url::Url;

const RETRY_EVERY: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// How soon a renewed certificate is used.
const RELOAD_CERTIFICATE_EVERY: Duration = Duration::from_secs(60 * 60);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(stdout().is_terminal())
        .init();
    let settings = Settings::parse();
    let database = Database::new(settings.database()?);
    let identity = Identity::new(database.pool.clone());
    let tls = match (settings.tls_cert, settings.tls_key) {
        (Some(cert), Some(key)) => Some(tls(cert, key).await?),
        _ => None,
    };
    let listener = TcpListener::bind(settings.listen)
        .with_context(|| format!("can't listen on {}", settings.listen))?;
    listener.set_nonblocking(true)?;
    tracing::info!(address = %listener.local_addr()?, "server started");

    tokio::spawn(prepare(
        database.clone(),
        identity.clone(),
        settings.url.clone(),
    ));
    let hosts = Hosts::new(database.pool.clone());
    let app = web::router(database.clone(), identity, hosts, settings.url).into_make_service();
    let handle = Handle::new();
    let stop = stop_requested()?;
    tokio::spawn({
        let handle = handle.clone();
        async move {
            stop.await;
            handle.graceful_shutdown(Some(STOP_TIMEOUT));
        }
    });
    match tls {
        Some(tls) => {
            axum_server::from_tcp_rustls(listener, tls)?
                .handle(handle)
                .serve(app)
                .await?;
        }
        None => {
            axum_server::from_tcp(listener)?
                .handle(handle)
                .serve(app)
                .await?;
        }
    }
    database.pool.close().await;
    tracing::info!("server stopped");
    Ok(())
}

async fn tls(cert: PathBuf, key: PathBuf) -> anyhow::Result<RustlsConfig> {
    let config = RustlsConfig::from_pem_file(&cert, &key)
        .await
        .context("can't use SWARM_TLS_CERT and SWARM_TLS_KEY")?;
    let reload = config.clone();
    tokio::spawn(async move {
        loop {
            sleep(RELOAD_CERTIFICATE_EVERY).await;
            if let Err(error) = reload.reload_from_pem_file(&cert, &key).await {
                tracing::warn!(%error, "can't reload the certificate, keeping the old one");
            }
        }
    });
    Ok(config)
}

/// Tries until it succeeds, so the server can start before its database does.
async fn prepare(database: Database, identity: Identity, url: Url) {
    loop {
        let result = async {
            database.migrate().await?;
            print_setup_link(&identity, &url).await
        };
        let Err(error) = result.await else { break };
        tracing::warn!(%error, "can't prepare the database, trying again");
        sleep(RETRY_EVERY).await;
    }
    database.mark_prepared();
    tracing::info!("database is ready");
}

/// Goes to the console, which only the person running the server can see.
async fn print_setup_link(identity: &Identity, url: &Url) -> anyhow::Result<()> {
    if let Some(link) = identity.offer_setup().await? {
        println!(
            "\nSet up this server by opening the link below. It works once, for one hour.\n\
             Restart the server to get a new one.\n\n  {url}setup/{}\n",
            link.reveal()
        );
    }
    Ok(())
}

/// Completes when the process is asked to stop. Containers send SIGTERM.
fn stop_requested() -> anyhow::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}
