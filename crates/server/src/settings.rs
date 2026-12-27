use std::{fs, net::SocketAddr, path::PathBuf, str::FromStr};

use anyhow::{Context, bail};
use sqlx::postgres::PgConnectOptions;
use url::{Host, Url};

/// Settings the server needs before it can start. Administrators manage
/// everything else in web settings.
#[derive(clap::Parser)]
#[command(version, about = "OpenCode Swarm central server")]
pub struct Settings {
    /// Address and port to listen on
    #[arg(long, env = "SWARM_LISTEN", default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Address people open in their browser. Must be HTTPS unless it's this computer
    #[arg(long, env = "SWARM_URL", default_value = "http://localhost:8080", value_parser = public_url)]
    pub url: Url,

    /// PostgreSQL connection URL
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,

    /// File containing the database password, instead of putting it in the URL
    #[arg(long, env = "DATABASE_PASSWORD_FILE")]
    database_password_file: Option<PathBuf>,
}

impl Settings {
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

pub fn is_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn public_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|error| error.to_string())?;
    match url.scheme() {
        "https" => {}
        "http" if is_this_computer(&url) => {}
        "http" => return Err("use https:// unless the server is on this computer".into()),
        _ => return Err("use an https:// address".into()),
    }
    let bare = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if !bare {
        return Err("leave out everything after the host and port".into());
    }
    Ok(url)
}
