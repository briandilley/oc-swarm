//! What runs on this computer, for people.

use std::{fs, path::Path, process::Command};

use crate::{Computer, answer, release::Release, settings::Settings};

const WORKER: &str = "/usr/local/lib/swarm-worker/swarm-worker";

pub fn show(computer: &Computer, release: &Release) -> anyhow::Result<()> {
    println!("oc-swarm {}", release.version());
    let server = server(computer)?;
    let host = host();
    if server.is_none() && host.is_none() {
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
    let project = computer.project();
    let filter = |label: &str| format!("label=com.docker.compose.{label}");
    let found = answer(Command::new("docker").args([
        "ps",
        "--all",
        "--filter",
        &filter(&format!("project={project}")),
        "--filter",
        &filter("service=server"),
        "--filter",
        &filter("oneoff=False"),
        "--format",
        "{{.ID}} {{.State}}",
    ]));
    let mut lines = Vec::new();
    match found {
        None => lines.push(
            "Server: Docker doesn't say whether it runs. Is Docker started, and may you use it?"
                .into(),
        ),
        Some(found) => {
            let mut found = found.split_whitespace();
            match (found.next(), found.next()) {
                (Some(id), Some("running")) => {
                    let about = "{{index .Config.Labels \"org.opencontainers.image.version\"}}\
                        {{range .Config.Env}}\n{{.}}{{end}}";
                    let about =
                        answer(Command::new("docker").args(["inspect", "--format", about, id]));
                    let about = about.unwrap_or_default();
                    let version = about.lines().next().filter(|version| !version.is_empty());
                    lines.push(match version {
                        Some(version) => format!("Server: runs, version {version}"),
                        None => "Server: runs".into(),
                    });
                    if let Some(address) = about
                        .lines()
                        .find_map(|line| line.strip_prefix("SWARM_URL="))
                    {
                        lines.push(format!("Address: {address}"));
                    }
                }
                (Some(_), _) => lines.push("Server: stopped. To start it: oc-swarm server".into()),
                _ => lines.push("Server: doesn't run. To start it: oc-swarm server".into()),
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

fn host() -> Option<Vec<String>> {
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
