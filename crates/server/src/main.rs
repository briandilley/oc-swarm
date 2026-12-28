mod access;
mod agents;
mod ai;
mod audit;
mod backup;
mod certificate;
mod chatgpt;
mod claude;
mod claude_sign_in;
mod commands;
mod database;
mod devices;
mod files;
mod folders;
mod follower;
mod git;
mod github;
mod history;
mod hosts;
mod identity;
mod lasting;
mod limits;
mod line;
mod listen;
mod live;
mod logins;
mod name;
#[allow(dead_code, reason = "previews and forwards come next and use it")]
mod opened;
mod own_usage;
mod password;
mod people;
mod picture;
mod plans;
mod ports;
mod prompt_files;
mod providers;
mod redact;
mod repositories;
mod resets;
mod sandboxes;
mod session;
mod sessions;
mod settings;
mod shared_calls;
mod sharing;
mod stops;
mod terminals;
mod token;
mod totals;
mod usage;
mod vault;
mod web;
mod worker;
mod zip;

use std::{
    future::pending,
    io::{IsTerminal, read_to_string, stderr, stdin, stdout},
    net::TcpListener,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use ai::AiConnections;
use anyhow::{Context, bail};
use axum_server::{Handle, accept::NoDelayAcceptor, tls_rustls::RustlsConfig};
use backup::Task;
use certificate::OwnCertificate;
use clap::Parser;
use database::{Database, is_too_new};
use git::GitConnections;
use hosts::Hosts;
use identity::{Identity, parse_username, passkeys::Passkeys};
use listen::Listener;
use prompt_files::PromptFiles;
use settings::Settings;
use time::OffsetDateTime;
use tokio::{
    signal::unix::{SignalKind, signal},
    time::sleep,
};
use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};
use url::Url;
use vault::Vault;

const RETRY_EVERY: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// How soon a renewed certificate is used.
const RELOAD_CERTIFICATE_EVERY: Duration = Duration::from_secs(60 * 60);

const WRONG_KEY: &str = "SWARM_ENCRYPTION_KEY_FILE has a different key than the one that \
    protects this server's saved secrets. Put the original key back, for example from your \
    password manager. If it is lost, so are the secrets. Then run the server once with \
    --replace-encryption-key, which deletes all saved AI and Git connections and drops prompts \
    that wait with files";
const TOO_NEW: &str = "a newer version of the server has used this database. Use that version, or \
    restore the backup from before you upgraded";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let settings = Settings::parse();
    // Anyone can send wrong passkeys, and this library reports every step of each one as an error.
    // We say once why we refused it.
    let wanted = Targets::new()
        .with_default(LevelFilter::INFO)
        .with_target("webauthn_rs_core", LevelFilter::OFF);
    let log = tracing_subscriber::fmt().with_target(false);
    match settings.task {
        None => log
            .with_ansi(stdout().is_terminal())
            .finish()
            .with(wanted)
            .init(),
        // Scripts read the rest of what these print.
        Some(_) => log
            .with_ansi(stderr().is_terminal())
            .with_writer(stderr)
            .finish()
            .with(wanted)
            .init(),
    }
    let vault = Arc::new(Vault::open(settings.encryption_key_file.as_deref())?);
    let database = Database::new(settings.database()?);
    if let Some(task) = &settings.task {
        return run(task, &settings, &database, &vault).await;
    }
    if settings.replace_encryption_key {
        database.migrate().await?;
        vault.start_over(&database.pool).await?;
        println!("The new encryption key is in use. Start the server again without this option.");
        return Ok(());
    }
    let addresses = settings.addresses();
    let own = match &settings.certificate_key_file {
        Some(key) if !settings.certificate_names.is_empty() => {
            Some(OwnCertificate::open(key, &settings.certificate_names)?)
        }
        _ => None,
    };
    let fingerprint = own.as_ref().map(OwnCertificate::fingerprint);
    let passkeys = Passkeys::at(database.pool.clone(), &settings.url, own.is_some())?;
    let identity = Identity::new(database.pool.clone(), passkeys);
    let tls = match (own, settings.tls_cert, settings.tls_key) {
        (Some(own), ..) => Some(own_tls(own)?),
        (None, Some(cert), Some(key)) => Some(tls(cert, key).await?),
        _ => None,
    };
    let tls = tls.map(|tls| Listener::new(tls, settings.url.clone(), fingerprint.clone()));
    let listener = TcpListener::bind(settings.listen)
        .with_context(|| format!("can't listen on {}", settings.listen))?;
    listener.set_nonblocking(true)?;
    tracing::info!(address = %listener.local_addr()?, "server started");

    let ai = AiConnections::new(database.pool.clone(), vault.clone())?;
    let hosts = Hosts::new(database.pool.clone());
    let git = GitConnections::new(
        database.pool.clone(),
        vault.clone(),
        hosts.clone(),
        addresses,
    )?;
    let prepare = prepare(
        database.clone(),
        vault.clone(),
        identity.clone(),
        settings.url.clone(),
        settings.time_zone,
    );
    let prepared = tokio::spawn({
        let git = git.clone();
        async move {
            prepare.await?;
            tokio::spawn(git.keep_up());
            anyhow::Ok(())
        }
    });
    let address = web::Address {
        url: settings.url,
        fingerprint,
    };
    let files = PromptFiles::new(database.pool.clone(), vault);
    let app = web::router(database.clone(), identity, hosts, ai, git, files, address);
    let app = app.into_make_service();
    let handle = Handle::new();
    let stop = stop_requested()?;
    tokio::spawn({
        let handle = handle.clone();
        async move {
            stop.await;
            handle.graceful_shutdown(Some(STOP_TIMEOUT));
        }
    });
    // Both send small messages at once instead of waiting to fill a packet.
    let serve = async {
        match tls {
            Some(tls) => {
                let server = axum_server::from_tcp(listener)?.acceptor(tls);
                server.handle(handle).serve(app).await
            }
            None => {
                let server = axum_server::from_tcp(listener)?.acceptor(NoDelayAcceptor);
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

async fn bring_up_to_date(database: &Database, vault: &Vault) -> anyhow::Result<()> {
    match database.migrate().await {
        Err(error) if is_too_new(&error) => bail!(TOO_NEW),
        migrated => migrated?,
    }
    if !vault.fits(&database.pool).await? {
        bail!(WRONG_KEY);
    }
    Ok(())
}

/// Does one thing for a script and stops, without trying again.
async fn run(
    task: &Task,
    settings: &Settings,
    database: &Database,
    vault: &Arc<Vault>,
) -> anyhow::Result<()> {
    match task {
        Task::Migrate => bring_up_to_date(database, vault).await?,
        Task::SignInLink { username } => {
            let identity = Identity::new(database.pool.clone(), None);
            let name = parse_username(username).unwrap_or_default();
            let Some(link) = identity.offer_link(&name).await? else {
                bail!("there is nobody called {username}");
            };
            let link = format!("{}setup/{}", settings.url, link.reveal());
            println!(
                "\nOpen this link to choose how {name} signs in from now on. It works once, for \
                 one hour,\nand ends what {name} uses now.\n\n  {link}\n"
            );
        }
        Task::DescribeBackup => {
            let certificate_key = settings.certificate_key_file.as_deref();
            println!(
                "{}",
                backup::describe(database, vault, certificate_key).await?
            );
        }
        Task::SealBackup => println!("{}", backup::seal(&read_to_string(stdin())?, vault)?),
        Task::CheckBackup {
            checksums,
            seal,
            without_key,
        } => {
            let description = read_to_string(stdin())?;
            let key = backup::check(&description, checksums, seal, vault, *without_key)?;
            if let Some(key) = key {
                println!("{}", key.reveal());
            }
        }
        Task::FinishRestore { made, without_key } => {
            if *without_key {
                database.migrate().await?;
                vault.start_over(&database.pool).await?;
            }
            bring_up_to_date(database, vault).await?;
            backup::finish(&database.pool, vault.clone(), made).await?;
        }
    }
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

/// Makes a certificate now, and a new one before it ends.
fn own_tls(own: OwnCertificate) -> anyhow::Result<RustlsConfig> {
    let make = move || own.config(OffsetDateTime::now_utc()).map(Arc::new);
    let config = RustlsConfig::from_config(make()?);
    let renewed = config.clone();
    tokio::spawn(async move {
        loop {
            sleep(RELOAD_CERTIFICATE_EVERY).await;
            match make() {
                Ok(new) => renewed.reload_from_config(new),
                Err(error) => tracing::warn!(%error, "can't renew the certificate"),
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
    time_zone: String,
) -> anyhow::Result<()> {
    loop {
        let result = async {
            database.migrate().await?;
            if !vault.fits(&database.pool).await? {
                return Ok(false);
            }
            usage::set_time_zone(&database.pool, &time_zone).await?;
            shared_calls::close_all(&database.pool).await?;
            identity.remember_name().await?;
            print_setup_link(&identity, &url).await?;
            anyhow::Ok(true)
        };
        let error = match result.await {
            Ok(true) => break,
            Ok(false) => bail!(WRONG_KEY),
            Err(error) if is_too_new(&error) => bail!(TOO_NEW),
            Err(error) => error,
        };
        tracing::warn!(%error, "can't prepare the database, trying again");
        sleep(RETRY_EVERY).await;
    }
    database.mark_prepared();
    tracing::info!("database is ready");
    tokio::spawn(async move { shared_calls::forget_old(&database.pool).await });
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
    } else if identity.lacks_administrator().await? {
        println!(
            "\nNo administrator can sign in at {url}, because passkeys only work at the address\n\
             where they were added. Get a link for one of them: ./deploy/sign-in-link <username>\n\
             Without Compose: swarm-server sign-in-link <username>\n"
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
