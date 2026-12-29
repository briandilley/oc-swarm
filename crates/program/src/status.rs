//! What runs on this computer, for people.

use std::{fs, path::Path, process::Command};

use crate::{
    Computer, Server, answer, is_refused_by_docker, release::Release, server_of_others,
    settings::Settings, system,
};

const WORKER: &str = "/usr/local/lib/swarm-worker/swarm-worker";

pub fn show(computer: &Computer, release: &Release) -> anyhow::Result<()> {
    println!("oc-swarm {}", release.version());
    let server = server(computer)?;
    let host = about_host();
    let of_others = server_of_others(computer);
    if let Some(said) = &of_others {
        println!("\n{said}");
    }
    if server.is_none() && of_others.is_none() && is_refused_by_docker() {
        println!(
            "\nYou may not use Docker here, so this can't see whether root or someone else has a server. To look as root:\n  \
             {} status",
            system::with_sudo()
        );
    } else if server.is_none() && host.is_none() && of_others.is_none() {
        println!(
            "\nNothing of the swarm is on this computer yet. To start a server: oc-swarm server"
        );
    }
    for lines in [server, host].into_iter().flatten() {
        println!("\n{}", lines.join("\n  "));
    }
    Ok(())
}

fn server(computer: &Computer) -> anyhow::Result<Option<Vec<String>>> {
    if !computer.has_server() {
        return Ok(None);
    }
    let settings = Settings::of(computer);
    let mut lines = Vec::new();
    match computer.server() {
        Server::Unknown => lines.push(
            "Server: Docker doesn't say whether it runs. Is Docker started, and may you use it?"
                .into(),
        ),
        Server::Missing => {
            lines.push("Server: doesn't run. To start it: oc-swarm server".into());
        }
        Server::Stopped => lines.push("Server: stopped. To start it: oc-swarm server".into()),
        Server::Runs(id) => {
            let about = "{{index .Config.Labels \"org.opencontainers.image.version\"}}\
                {{range .Config.Env}}\n{{.}}{{end}}";
            let about = answer(Command::new("docker").args(["inspect", "--format", about, &id]));
            let about = about.unwrap_or_default();
            let version = about.lines().next().filter(|version| !version.is_empty());
            lines.push(match version {
                Some(version) => format!("Server: runs, version {version}"),
                None => "Server: runs".into(),
            });
            let mut settings = about.lines();
            if let Some(address) = settings.find_map(|line| line.strip_prefix("SWARM_URL=")) {
                lines.push(format!("Address: {address}"));
            }
        }
    }
    lines.push(format!("Keys and settings: {}", computer.folder.display()));
    let folder = settings.get("SWARM_BACKUP_FOLDER")?;
    let folder = folder.map_or_else(|| computer.folder.join("backups"), Into::into);
    lines.push(match newest_backup(&folder) {
        Some(name) => format!("Newest backup: {}", folder.join(name).display()),
        None => format!(
            "Newest backup: none in {}. To make one: oc-swarm backup",
            folder.display()
        ),
    });
    Ok(Some(lines))
}

/// Their names have the time in them, after a part that is the same for each server.
fn newest_backup(folder: &Path) -> Option<String> {
    let files = fs::read_dir(folder).ok()?.flatten();
    let names = files.filter_map(|file| file.file_name().into_string().ok());
    let backups = names.filter(|name| name.starts_with("oc-swarm-") && name.ends_with(".backup"));
    backups.max_by_key(|name| name.splitn(4, '-').nth(3).map(str::to_owned))
}

fn about_host() -> Option<Vec<String>> {
    if !Path::new(WORKER).exists() {
        return None;
    }
    let version = answer(Command::new(WORKER).arg("--version")).unwrap_or_default();
    let version = version
        .trim()
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .to_owned();
    let runs = answer(Command::new("systemctl").args(["is-active", "swarm-worker"])).is_some();
    let runs = if runs { "runs" } else { "doesn't run" };
    let mut lines = vec![format!("Host: its worker {runs}, version {version}")];
    lines.push("What it says: sudo journalctl -u swarm-worker".into());
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_backup_goes_by_its_time() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(newest_backup(folder.path()), None);
        for name in [
            "oc-swarm-ffffffff-20260101-000000.backup",
            "oc-swarm-00000000-20261229-120000.backup",
            "oc-swarm-00000000-20261228-120000.backup",
            "notes",
        ] {
            fs::write(folder.path().join(name), "").unwrap();
        }
        let newest = newest_backup(folder.path()).unwrap();
        assert_eq!(newest, "oc-swarm-00000000-20261229-120000.backup");
    }
}
