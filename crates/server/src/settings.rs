use std::{fs, net::SocketAddr, path::PathBuf, str::FromStr};

use anyhow::{Context, bail};
use sqlx::postgres::PgConnectOptions;
use swarm_protocol::address;
use url::{Host, Url};

use crate::{backup::Task, previews::Second, site};

/// Which version of the swarm this is. See `./version` at the top of the repository.
pub const VERSION: &str = env!("SWARM_VERSION");

/// Settings the server needs before it can start. Administrators manage
/// everything else in web settings.
#[derive(clap::Parser)]
#[command(version = VERSION, about = "OpenCode Swarm central server")]
pub struct Settings {
    /// Address and port to listen on
    #[arg(long, env = "SWARM_LISTEN", default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Address people open in their browser. Must be HTTPS unless it's this computer
    #[arg(long, env = "SWARM_URL", default_value = "http://localhost:8080", value_parser = address::parse)]
    pub url: Url,

    /// Certificate file for HTTPS, starting with the server's own certificate
    #[arg(long, env = "SWARM_TLS_CERT", requires = "tls_key")]
    pub tls_cert: Option<PathBuf>,

    /// Private key file for the certificate
    #[arg(long, env = "SWARM_TLS_KEY", requires = "tls_cert")]
    pub tls_key: Option<PathBuf>,

    /// Names and addresses of this server, separated by commas. It then makes a certificate
    /// for them itself, unless there is one from someone else
    #[arg(
        long,
        env = "SWARM_CERTIFICATE_NAMES",
        value_delimiter = ',',
        requires = "certificate_key_file",
        conflicts_with = "tls_cert"
    )]
    pub certificate_names: Vec<String>,

    /// File containing the key of the certificate that the server makes itself, as 64
    /// hexadecimal digits
    #[arg(long, env = "SWARM_CERTIFICATE_KEY_FILE")]
    pub certificate_key_file: Option<PathBuf>,

    /// More ports on the same address, separated by commas. Each can show a program that runs in a
    /// sandbox. People need to reach them under the same numbers. Behind a proxy, only that one has
    /// them, and passes all on to the address in SWARM_LISTEN with an unchanged Host header
    #[arg(long, env = "SWARM_PREVIEW_PORTS", value_delimiter = ',')]
    pub preview_ports: Vec<u16>,

    /// Another name of this server that is only for these programs, if people open it by a name.
    /// Browsers have to take the two for different sites, or a hostile program could sign people
    /// out. Best use its domain for nothing else
    #[arg(long, env = "SWARM_PREVIEW_NAME")]
    pub preview_name: Option<String>,

    /// Socket of the container that serves OpenCode Mobile on people's phones. Without it, nobody can
    /// add a phone
    #[arg(long, env = "SWARM_PHONES")]
    pub phones: Option<PathBuf>,

    /// Another port on the same address, only for phones. They need it if the server makes its
    /// certificate itself, because they trust none that nobody vouches for
    #[arg(long, env = "SWARM_PHONES_PORT", requires = "certificate_names")]
    pub phones_port: Option<u16>,

    /// Which of these names that are addresses a phone gets with its code. The app tries all of them at
    /// once and uses whichever answers first. Without this, it gets all
    #[arg(long, env = "SWARM_PHONES_ADDRESSES", value_delimiter = ',')]
    pub phones_addresses: Vec<String>,

    /// File containing the key that protects saved secrets, as 64 hexadecimal digits
    #[arg(long, env = "SWARM_ENCRYPTION_KEY_FILE")]
    pub encryption_key_file: Option<PathBuf>,

    /// Accept a new encryption key because the old one is lost, delete all saved AI and Git
    /// connections, the keys of model servers and the sign-in provider's client secret, drop
    /// prompts that wait with files, and stop
    #[arg(long)]
    pub replace_encryption_key: bool,

    /// Time zone of the days that usage is added up for, such as Europe/Berlin
    #[arg(long, env = "SWARM_TIME_ZONE", default_value = "UTC")]
    pub time_zone: String,

    /// File with the agent daemon that hosts get from this server, compressed with gzip. The
    /// server's image has one. Without it, hosts keep the one that came with their worker
    #[arg(long, env = "SWARM_AGENT_PROGRAM")]
    pub agent_program: Option<PathBuf>,

    /// Socket for the container that builds the agent daemon with other versions of OpenCode. The
    /// server makes it. Without it, only the version that came with this server can be used
    #[arg(long, env = "SWARM_BUILDER")]
    pub builder: Option<PathBuf>,

    /// Folder where files of prompts wait until they are in their sandbox, encrypted. It is only for
    /// that, and backups don't have it
    #[arg(long, env = "SWARM_WAITING_FILES")]
    pub waiting_files: Option<PathBuf>,

    /// Socket of the container that has GitHub's own `gh`. Without it, nobody can connect GitHub with a
    /// code, and logins from there can't be renewed
    #[arg(long, env = "SWARM_GITHUB_SOCKET")]
    pub github: Option<PathBuf>,

    #[command(subcommand)]
    pub task: Option<Task>,

    /// PostgreSQL connection URL
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,

    /// File containing the database password, instead of putting it in the URL
    #[arg(long, env = "DATABASE_PASSWORD_FILE")]
    database_password_file: Option<PathBuf>,
}

impl Settings {
    /// Every address that people may open this server at, the main one first.
    pub fn addresses(&self) -> Vec<Url> {
        let others = self.certificate_names.iter().filter_map(|name| {
            let mut url = self.url.clone();
            url.set_host(Some(name.trim())).ok()?;
            Some(url)
        });
        [self.url.clone()].into_iter().chain(others).collect()
    }

    /// The name for previews, if there is one and nothing speaks against it.
    pub fn second(&self) -> anyhow::Result<Option<Second>> {
        let name = self.preview_name.as_deref().unwrap_or_default().trim();
        if name.is_empty() {
            return Ok(None);
        }
        if name.contains(['/', ':', ',']) {
            bail!(
                "SWARM_PREVIEW_NAME has {name:?}. Give one name only, without https:// or a port, \
                 such as swarm-previews.example"
            );
        }
        let Ok(Host::Domain(name)) = Host::parse(name.trim_end_matches('.')) else {
            bail!("SWARM_PREVIEW_NAME has {name:?}, which isn't a name");
        };
        let Some(Host::Domain(swarm)) = self.url.host() else {
            bail!("SWARM_PREVIEW_NAME only works if SWARM_URL has a name too");
        };
        if self.url.scheme() != "https" || !self.certificate_names.is_empty() {
            bail!(
                "SWARM_PREVIEW_NAME only works with HTTPS and a certificate from someone else, or a \
                 proxy that has one. Without a domain, previews need no name"
            );
        }
        if site::is_same(&Host::Domain(swarm), &Host::Domain(&name)) {
            let shared = site::of(swarm).map(|site| format!(", {site}"));
            bail!(
                "Previews can't be at {name}, because browsers take that and {swarm} for the same \
                 site{}. A hostile page there could sign people out of the swarm. Choose a name \
                 under another domain for SWARM_PREVIEW_NAME, such as a second one from a service \
                 for dynamic DNS",
                shared.unwrap_or_default()
            );
        }
        if self.preview_ports.is_empty() {
            bail!("SWARM_PREVIEW_NAME needs SWARM_PREVIEW_PORTS too");
        }
        if self.tls_cert.is_none() && self.preview_ports.contains(&0) {
            bail!("SWARM_PREVIEW_PORTS has 0, but the server has to know the proxy's ports");
        }
        Ok(Some(Second {
            name,
            swarm: self.url.clone(),
            behind_proxy: self.tls_cert.is_none(),
        }))
    }

    pub fn database(&self) -> anyhow::Result<PgConnectOptions> {
        if !["postgres://", "postgresql://"]
            .iter()
            .any(|scheme| self.database_url.starts_with(scheme))
        {
            bail!("DATABASE_URL must start with postgres:// or postgresql://");
        }
        // The database library logs parameters it doesn't know, with their values.
        const KNOWN: [&str; 7] = [
            "sslmode",
            "sslrootcert",
            "sslcert",
            "sslkey",
            "host",
            "port",
            "application_name",
        ];
        let url = Url::parse(&self.database_url)
            .map_err(|_| anyhow::anyhow!("DATABASE_URL is not a valid PostgreSQL URL"))?;
        if url.query_pairs().any(|(name, _)| !KNOWN.contains(&&*name)) {
            bail!(
                "DATABASE_URL may only have these parameters: {}",
                KNOWN.join(", ")
            );
        }
        // The parser's own error can quote the URL, which may hold a password.
        let options = PgConnectOptions::from_str(&self.database_url)
            .map_err(|_| anyhow::anyhow!("DATABASE_URL is not a valid PostgreSQL URL"))?;
        let Some(path) = &self.database_password_file else {
            return Ok(options);
        };
        let password = fs::read_to_string(path)
            .with_context(|| format!("can't read DATABASE_PASSWORD_FILE {}", path.display()))?;
        let password = password.trim_end_matches(['\r', '\n']);
        if password.is_empty() {
            bail!("DATABASE_PASSWORD_FILE {} is empty", path.display());
        }
        Ok(options.password(password))
    }
}
