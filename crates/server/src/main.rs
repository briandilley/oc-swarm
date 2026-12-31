mod access;
mod agent_models;
mod agent_text;
mod agents;
mod ai;
mod audit;
mod background;
mod backup;
mod builder;
mod certificate;
mod chatgpt;
mod claude;
mod claude_sign_in;
mod comeback;
mod commands;
mod database;
mod delegations;
mod devices;
mod direct;
mod files;
mod folders;
mod follower;
mod forwards;
mod gh;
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
mod long_work;
mod model_request;
mod model_server;
mod model_use;
mod models;
mod name;
mod next_model;
mod opened;
mod own_cookies;
mod own_usage;
mod packages;
mod password;
mod people;
mod phones;
mod picture;
mod places;
mod plans;
mod ports;
mod previews;
mod programs;
mod prompt_files;
mod providers;
mod redact;
mod repeated;
mod repositories;
mod resets;
mod sandboxes;
mod session;
mod sessions;
mod settings;
mod setups;
mod shared_calls;
mod shared_previews;
mod sharing;
mod sign_in_provider;
mod site;
mod slack;
mod sleep;
mod stops;
mod team;
mod terminals;
mod token;
mod totals;
mod turns;
mod unasked;
mod updates;
mod usage;
mod vault;
mod versions;
mod waiting_files;
mod web;
mod without_asking;
mod worker;
mod zip;

use std::{
    future::pending,
    io::{self, IsTerminal, read_to_string, stderr, stdin, stdout},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ai::AiConnections;
use anyhow::{Context, bail};
use axum::Router;
use axum_server::{
    Handle,
    accept::{Accept, NoDelayAcceptor},
    tls_rustls::RustlsConfig,
};
use backup::Task;
use builder::Builder;
use certificate::OwnCertificate;
use clap::Parser;
use database::{Database, is_too_new};
use futures_util::{
    FutureExt,
    future::{BoxFuture, try_join_all},
};
use gh::Keeper as GhKeeper;
use git::GitConnections;
use hosts::Hosts;
use identity::{Identity, parse_username, passkeys::Passkeys};
use listen::Listener;
use packages::Registry;
use phones::{keeper::Keeper, own_port::OwnPort};
use previews::Addresses;
use programs::Label;
use prompt_files::PromptFiles;
use settings::Settings;
use socket2::{SockRef, TcpKeepalive};
use time::OffsetDateTime;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    signal::unix::{SignalKind, signal},
    time::sleep,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};
use url::Url;
use vault::Vault;
use versions::Versions;
use waiting_files::Folder;

const RETRY_EVERY: Duration = Duration::from_secs(1);
/// When to find out whether the other end of a quiet connection is still there.
const QUIET_FOR: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// How soon a renewed certificate is used.
const RELOAD_CERTIFICATE_EVERY: Duration = Duration::from_secs(60 * 60);

const WRONG_KEY: &str = "SWARM_ENCRYPTION_KEY_FILE has a different key than the one that \
    protects this server's saved secrets. Put the original key back, for example from your \
    password manager. If it is lost, so are the secrets. Then run the server once with \
    --replace-encryption-key, which deletes all saved AI and Git connections, the keys of model \
    servers, the sign-in provider's client secret and the Slack bot's tokens, and drops prompts that wait with files";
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
    let folder = Folder::open(settings.waiting_files.as_deref())?;
    let prompt_files = PromptFiles::new(database.pool.clone(), vault.clone(), folder);
    let addresses = settings.addresses();
    let second = settings.second()?;
    let also = second.as_ref().map(|second| second.name.clone());
    let has_name = also.is_some();
    let behind_proxy = second.as_ref().is_some_and(|second| second.behind_proxy);
    let own = match &settings.certificate_key_file {
        Some(key) if !settings.certificate_names.is_empty() => {
            Some(OwnCertificate::open(key, &settings.certificate_names)?)
        }
        _ => None,
    };
    let fingerprint = own.as_ref().map(OwnCertificate::fingerprint);
    let has_place = own.is_some() || second.is_some() || settings.url.scheme() == "http";
    if !settings.preview_ports.is_empty() && !has_place {
        bail!(
            "SWARM_PREVIEW_PORTS needs SWARM_PREVIEW_NAME too, or a certificate that the server \
             makes itself"
        );
    }
    // Another certificate, so that hosts and devices never take a preview for the server.
    let preview_tls = match &own {
        Some(own) => Some(own_tls(own.for_previews()?)?),
        None => None,
    };
    let passkeys = Passkeys::at(database.pool.clone(), &settings.url, own.is_some())?;
    let identity = Identity::new(database.pool.clone(), passkeys);
    let tls = match (own, settings.tls_cert, settings.tls_key) {
        (Some(own), ..) => Some(own_tls(own)?),
        (None, Some(cert), Some(key)) => Some(tls(cert, key, also).await?),
        _ => None,
    };
    // One from someone else has the names of both, and that is how others recognize the server.
    let preview_tls = preview_tls.or_else(|| tls.clone().filter(|_| has_name));
    let preview_tls = preview_tls.map(|tls| Listener::new(tls, settings.url.clone(), None));
    let tls = tls.map(|tls| Listener::new(tls, settings.url.clone(), fingerprint.clone()));
    let previews = settings.preview_ports.iter().filter(|_| !behind_proxy);
    let previews = previews.map(|port| listen_on((settings.listen.ip(), *port).into()));
    let previews = previews.collect::<anyhow::Result<Vec<_>>>()?;
    let preview_ports = previews
        .iter()
        .map(|listener| Ok(listener.local_addr()?.port()));
    let preview_addresses = Addresses {
        ports: if behind_proxy {
            settings.preview_ports
        } else {
            preview_ports.collect::<anyhow::Result<_>>()?
        },
        secure: settings.url.scheme() == "https",
        network: Addresses::network(&settings.certificate_names),
        second,
    };
    // Only with a certificate that the server makes itself, or phones trust it anyway.
    let own_port = match settings.phones_port {
        Some(port) if settings.phones.is_some() && fingerprint.is_some() => {
            let listener = listen_on((settings.listen.ip(), port).into())?;
            let port = listener.local_addr()?.port();
            let own = OwnPort::new(
                port,
                &settings.certificate_names,
                &settings.phones_addresses,
                &settings.url,
            )?;
            tracing::info!(port, "phones");
            Some((listener, own))
        }
        _ => None,
    };
    let listener = listen_on(settings.listen)?;
    if !preview_addresses.ports.is_empty() {
        tracing::info!(ports = ?preview_addresses.ports, "previews");
    }
    tracing::info!(address = %listener.local_addr()?, "server started");

    let ai = AiConnections::new(database.pool.clone(), vault.clone())?;
    let hosts = Hosts::new(database.pool.clone());
    let gh = GhKeeper::new(settings.github);
    let git = GitConnections::new(
        database.pool.clone(),
        vault.clone(),
        hosts.clone(),
        addresses,
        gh.clone(),
    )?;
    let builder = Builder::new(Registry::new()?);
    let prepare = prepare(
        database.clone(),
        vault.clone(),
        identity.clone(),
        prompt_files.clone(),
        settings.url.clone(),
        settings.time_zone,
        settings.agent_program,
    );
    let address = web::Address {
        url: settings.url,
        fingerprint,
        previews: preview_addresses,
        phones: settings.phones.map(Keeper::new),
        phones_port: own_port.as_ref().map(|(_, own)| own.clone()),
    };
    let for_phones = own_port.as_ref().map(|(_, own)| own.clone());
    let for_phones = for_phones.map(|own| own.prepare(database.pool.clone(), vault.clone()));
    let keep_up = git.clone().keep_up();
    let versions = Versions::new(database.pool.clone(), builder.clone());
    let parts = web::Parts {
        ai,
        git,
        versions: versions.clone(),
        prompt_files: prompt_files.clone(),
    };
    let app = web::router(database.clone(), identity, hosts, parts, vault, address)?;
    let (delegations, asked_by_agents) = (app.delegations, app.asked_by_agents);
    let asked_in_slack = app.asked_in_slack;
    let phones = app.phones;
    let long_work = app.long_work;
    let finish_gh = gh.clone();
    let slack = app.slack;
    let prepared = tokio::spawn(async move {
        let own = prepare.await?;
        if let (Some(socket), Some(own)) = (settings.builder, own) {
            tokio::spawn(async move {
                // Everything else works without it.
                let Err(error) = builder.listen(socket, own).await;
                let error = format!("{error:#}");
                tracing::error!(error, "nobody can try other versions of OpenCode");
            });
        }
        tokio::spawn(gh.serve());
        tokio::spawn(keep_up);
        tokio::spawn(delegations.clone().answer_agents(asked_by_agents));
        tokio::spawn(delegations.look_after());
        tokio::spawn(long_work.count());
        tokio::spawn(versions.look_daily());
        tokio::spawn(prompt_files.look_after());
        tokio::spawn(slack.clone().begin_if_there());
        tokio::spawn(slack.clone().listen_always());
        tokio::spawn(slack.clone().handle_always());
        tokio::spawn(slack.clone().show_always());
        tokio::spawn(slack.clone().allow_always());
        tokio::spawn(slack.clone().answer_agents(asked_in_slack));
        tokio::spawn(slack.watch_always());
        phones.map(tokio::spawn);
        for_phones.map(tokio::spawn);
        anyhow::Ok(())
    });
    let mut all = vec![(listener, tls, app.swarm)];
    for (listener, app) in previews.into_iter().zip(app.previews) {
        all.push((listener, preview_tls.clone(), app));
    }
    let stop = CancellationToken::new();
    let mut serving: Vec<BoxFuture<'_, io::Result<()>>> = Vec::new();
    for (listener, tls, app) in all {
        // Both send small messages at once instead of waiting to fill a packet.
        serving.push(match tls {
            Some(tls) => serve(listener, tls, app, stop.clone()).boxed(),
            None => serve(listener, NoDelayAcceptor, app, stop.clone()).boxed(),
        });
    }
    if let (Some((listener, own)), Some(plain)) = (own_port, app.phones_plain) {
        let tls = own.listener(plain)?;
        serving.push(serve(listener, tls, app.phones_port, stop.clone()).boxed());
    }
    let serve = try_join_all(serving);
    let requested = stop_requested()?;
    tokio::spawn({
        let stop = stop.clone();
        async move {
            requested.await;
            stop.cancel();
        }
    });
    let finishing = tokio::spawn({
        let stop = stop.clone();
        async move {
            stop.cancelled().await;
            finish_gh.finish().await;
        }
    });
    let failed = async {
        match prepared.await {
            Ok(Err(error)) => error,
            _ => pending().await,
        }
    };
    tokio::select! {
        served = serve => drop(served?),
        error = failed => return Err(error),
    }
    finishing.await?;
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
        Task::CheckSettings => {
            let second = settings.second()?;
            if let (Some(second), Some(cert)) = (second, &settings.tls_cert)
                && let Some(problem) = lacks(cert, &second.name)?
            {
                bail!(problem);
            }
        }
        Task::CheckPhones => {
            let Some(socket) = settings.phones.clone() else {
                bail!("SWARM_PHONES isn't set, so there is nothing for phones");
            };
            let Some(version) = Keeper::new(socket).version().await else {
                bail!("the container for phones doesn't answer");
            };
            println!("{version}");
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

fn listen_on(address: SocketAddr) -> anyhow::Result<TcpListener> {
    let listener =
        TcpListener::bind(address).with_context(|| format!("can't listen on {address}"))?;
    listener.set_nonblocking(true)?;
    // Every connection gets this too. A computer that is gone without saying so must not keep its
    // places for connections to a sandbox.
    let alive = TcpKeepalive::new()
        .with_time(QUIET_FOR)
        .with_interval(QUIET_FOR / 4);
    SockRef::from(&listener).set_tcp_keepalive(&alive)?;
    Ok(listener)
}

async fn serve<A>(
    listener: TcpListener,
    acceptor: A,
    app: Router,
    stop: CancellationToken,
) -> io::Result<()>
where
    A: Accept<TcpStream, Router, Service = Router> + Clone + Send + Sync + 'static,
    A::Stream: AsyncRead + AsyncWrite + Unpin + Send,
    A::Future: Send,
{
    let handle = Handle::new();
    let stopping = handle.clone();
    tokio::spawn(async move {
        stop.cancelled().await;
        stopping.graceful_shutdown(Some(STOP_TIMEOUT));
    });
    let app = app.into_make_service();
    let server = axum_server::from_tcp(listener)?.handle(handle);
    server.acceptor(acceptor).serve(app).await
}

/// What is wrong with a certificate from someone else, if previews have this name.
fn lacks(cert: &Path, name: &str) -> anyhow::Result<Option<String>> {
    let problem = "Get one for both names, or browsers refuse previews";
    Ok((!certificate::is_for(cert, name)?)
        .then(|| format!("The certificate in SWARM_TLS_CERT isn't for {name}. {problem}")))
}

/// The certificate may need another name `also`.
async fn tls(cert: PathBuf, key: PathBuf, also: Option<String>) -> anyhow::Result<RustlsConfig> {
    let lacks = move |cert: &Path| match &also {
        Some(name) => lacks(cert, name),
        None => Ok(None),
    };
    let config = RustlsConfig::from_pem_file(&cert, &key)
        .await
        .context("can't use SWARM_TLS_CERT and SWARM_TLS_KEY")?;
    if let Some(problem) = lacks(&cert)? {
        bail!(problem);
    }
    let reload = config.clone();
    tokio::spawn(async move {
        loop {
            sleep(RELOAD_CERTIFICATE_EVERY).await;
            if let Err(error) = reload.reload_from_pem_file(&cert, &key).await {
                tracing::warn!(%error, "can't reload the certificate, keeping the old one");
            } else if let Ok(Some(problem)) = lacks(&cert) {
                tracing::warn!("{problem}");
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
/// fails if trying again can't help. Returns the label of the program that came with this server.
async fn prepare(
    database: Database,
    vault: Arc<Vault>,
    identity: Identity,
    prompt_files: PromptFiles,
    url: Url,
    time_zone: String,
    agent_program: Option<PathBuf>,
) -> anyhow::Result<Option<Label>> {
    let own = loop {
        let result = async {
            database.migrate().await?;
            if !vault.fits(&database.pool).await? {
                return Ok(None);
            }
            usage::set_time_zone(&database.pool, &time_zone).await?;
            shared_calls::close_all(&database.pool).await?;
            versions::end_left(&database.pool).await?;
            prompt_files.move_here().await?;
            let own = programs::save_own(&database.pool, agent_program.as_deref()).await?;
            identity.remember_name().await?;
            print_setup_link(&identity, &url).await?;
            anyhow::Ok(Some(own))
        };
        let error = match result.await {
            Ok(Some(own)) => break own,
            Ok(None) => bail!(WRONG_KEY),
            Err(error) if is_too_new(&error) => bail!(TOO_NEW),
            Err(error) => error,
        };
        tracing::warn!(%error, "can't prepare the database, trying again");
        sleep(RETRY_EVERY).await;
    };
    database.mark_prepared();
    tracing::info!("database is ready");
    tokio::spawn(async move { shared_calls::forget_old(&database.pool).await });
    Ok(own)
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
            "\nNo administrator can sign in at {url} with a password or passkey.\n\
             Passkeys only work at the address where they were added. Get a link for one of them:\n\
             oc-swarm sign-in-link <username>\n\
             From a copy of the source: ./deploy/sign-in-link <username>\n\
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
