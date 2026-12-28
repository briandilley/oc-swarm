use std::{fs, net::SocketAddr, path::PathBuf, str::FromStr};

use anyhow::{Context, bail};
use sqlx::postgres::PgConnectOptions;
use swarm_protocol::address;
use url::Url;

use crate::backup::Task;

/// Settings the server needs before it can start. Administrators manage
/// everything else in web settings.
#[derive(clap::Parser)]
#[command(version, about = "OpenCode Swarm central server")]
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
    /// sandbox. People need to reach them under the same numbers
    #[arg(long, env = "SWARM_PREVIEW_PORTS", value_delimiter = ',')]
    pub preview_ports: Vec<u16>,

    /// File containing the key that protects saved secrets, as 64 hexadecimal digits
    #[arg(long, env = "SWARM_ENCRYPTION_KEY_FILE")]
    pub encryption_key_file: Option<PathBuf>,

    /// Accept a new encryption key because the old one is lost, delete all saved AI and Git
    /// connections and the keys of model servers, drop prompts that wait with files, and stop
    #[arg(long)]
    pub replace_encryption_key: bool,

    /// Time zone of the days that usage is added up for, such as Europe/Berlin
    #[arg(long, env = "SWARM_TIME_ZONE", default_value = "UTC")]
    pub time_zone: String,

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
