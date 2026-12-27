mod audit;
mod database;
mod identity;
mod pages;
mod password;
mod settings;
mod token;
mod web;

use std::{
    io::{IsTerminal, stdout},
    time::Duration,
};

use anyhow::Context;
use clap::Parser;
use database::Database;
use identity::Identity;
use settings::Settings;
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::sleep,
};
use url::Url;

const RETRY_EVERY: Duration = Duration::from_secs(1);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(stdout().is_terminal())
        .init();
    let settings = Settings::parse();
    let database = Database::new(settings.database()?);
    let identity = Identity::new(database.pool.clone());
    let listener = TcpListener::bind(settings.listen)
        .await
        .with_context(|| format!("can't listen on {}", settings.listen))?;
    tracing::info!(address = %listener.local_addr()?, "server started");

    tokio::spawn(prepare(
        database.clone(),
        identity.clone(),
        settings.url.clone(),
    ));
    let app = web::router(database.clone(), identity, &settings.url);
    axum::serve(listener, app)
        .with_graceful_shutdown(stop_requested()?)
        .await?;
    database.pool.close().await;
    tracing::info!("server stopped");
    Ok(())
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
