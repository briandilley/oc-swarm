mod access;
mod agents;
mod ai;
mod audit;
mod commands;
mod database;
mod devices;
mod follower;
mod history;
mod hosts;
mod identity;
mod limits;
mod live;
mod name;
mod password;
mod people;
mod providers;
mod redact;
mod repositories;
mod sandboxes;
mod session;
mod sessions;
mod settings;
mod stops;
mod token;
mod vault;
mod web;
mod worker;

use std::{
    future::pending,
    io::{IsTerminal, stdout},
    net::TcpListener,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use ai::AiConnections;
use anyhow::{Context, bail};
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
use vault::Vault;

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
    let vault = Arc::new(Vault::open(settings.encryption_key_file.as_deref())?);
    let database = Database::new(settings.database()?);
    if settings.replace_encryption_key {
        database.migrate().await?;
        vault.start_over(&database.pool).await?;
        println!("The new encryption key is in use. Start the server again without this option.");
        return Ok(());
    }
    let identity = Identity::new(database.pool.clone());
    let tls = match (settings.tls_cert, settings.tls_key) {
        (Some(cert), Some(key)) => Some(tls(cert, key).await?),
        _ => None,
    };
    let listener = TcpListener::bind(settings.listen)
        .with_context(|| format!("can't listen on {}", settings.listen))?;
    listener.set_nonblocking(true)?;
    tracing::info!(address = %listener.local_addr()?, "server started");

    let ai = AiConnections::new(database.pool.clone(), vault.clone())?;
    let prepared = tokio::spawn(prepare(
        database.clone(),
        vault,
        identity.clone(),
        settings.url.clone(),
    ));
    let hosts = Hosts::new(database.pool.clone());
    let app = web::router(database.clone(), identity, hosts, ai, settings.url).into_make_service();
    let handle = Handle::new();
    let stop = stop_requested()?;
    tokio::spawn({
        let handle = handle.clone();
        async move {
            stop.await;
            handle.graceful_shutdown(Some(STOP_TIMEOUT));
        }
    });
    let serve = async {
        match tls {
            Some(tls) => {
                let server = axum_server::from_tcp_rustls(listener, tls)?;
                server.handle(handle).serve(app).await
            }
            None => {
                let server = axum_server::from_tcp(listener)?;
                server.handle(handle).serve(app).await
            }
        }
    };
    let failed = async {
        match prepared.await {
            Ok(Err(error)) => error,
            _ => pending().await,
        }
    };
    tokio::select! {
        served = serve => served?,
        error = failed => return Err(error),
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

/// Tries until it succeeds, so the server can start before its database does. Only
/// fails if trying again can't help.
async fn prepare(
    database: Database,
    vault: Arc<Vault>,
    identity: Identity,
    url: Url,
) -> anyhow::Result<()> {
    loop {
        let result = async {
            database.migrate().await?;
            if !vault.fits(&database.pool).await? {
                return Ok(false);
            }
            print_setup_link(&identity, &url).await?;
            anyhow::Ok(true)
        };
        let error = match result.await {
            Ok(true) => break,
            Ok(false) => bail!(
                "SWARM_ENCRYPTION_KEY_FILE has a different key than the one that protects this \
                 server's saved secrets. Put the original key back, for example from a backup. \
                 If it is lost, so are the secrets. Then run the server once with \
                 --replace-encryption-key, which deletes all saved AI connections"
            ),
            Err(error) => error,
        };
        tracing::warn!(%error, "can't prepare the database, trying again");
        sleep(RETRY_EVERY).await;
    }
    database.mark_prepared();
    tracing::info!("database is ready");
    Ok(())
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
