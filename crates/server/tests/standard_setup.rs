//! The standard script with its real downloads, as a new machine starts with it, and what agents do with its
//! tools after that, also in virtual machines. Takes about 10 minutes for each image, and downloads about 500 MB:
//!   cargo test -p swarm-server --test standard_setup -- --ignored --nocapture

mod support;

use std::time::Instant;

use serde_json::{Value, json};
use support::{
    browser::done,
    home::{Home, docker, id, only, shares},
    terminals::{self, Page, show},
};
use tokio::process::Command;

const LOOK: &str = include_str!("../src/agent_text/look.sh");
/// What agents do by themselves, and how the next command shows that it worked.
const TOOLS: [(&str, &str, &str); 5] = [
    (
        "npm",
        "npm install -g --silent cowsay@1.6.0",
        "cowsay from-npm | grep -o from-npm",
    ),
    (
        "pip",
        "pip install -q pycowsay==0.0.0.2",
        "pycowsay from-pip | grep -o from-pip",
    ),
    (
        "uv",
        "uv tool install -q ruff==0.14.0",
        "ruff --version | grep -o 'ruff 0.14.0'",
    ),
    (
        "mise",
        "mise use -g -y node@22 2>&1",
        "node --version | grep -o '^v22'",
    ),
    ("pnpm", "pnpm add -g --silent semver@7.6.3", "semver 1.2.3"),
];
/// What people expect in the standard setup, and something small that each of them does, in this order.
const EACH: [(&str, &str); 31] = [
    (
        "git",
        "git clone -q --depth 1 https://github.com/octocat/Hello-World /tmp/clone",
    ),
    (
        "git-lfs",
        "cd /tmp/clone && git lfs track '*.bin' && grep -q filter=lfs .gitattributes",
    ),
    ("gh", "gh --version"),
    ("rg", "cd /tmp && echo found > a.txt && rg found a.txt"),
    ("fd", "fd a.txt /tmp | grep a.txt"),
    ("jq", "echo '{\"a\": 1}' | jq -e '.a == 1'"),
    (
        "make",
        "cd /tmp && printf 'all:\\n\\techo made' > Makefile && make",
    ),
    (
        "gcc",
        "cd /tmp && echo 'int main(){return 0;}' > a.c && gcc -o a a.c && ./a",
    ),
    (
        "g++",
        "cd /tmp && printf '#include <iostream>\\nint main(){std::cout<<1;}' > b.cpp && g++ -o b b.cpp && ./b",
    ),
    (
        "cmake",
        "mkdir /tmp/c && cd /tmp/c && printf 'cmake_minimum_required(VERSION 3.20)\\nproject(c C)\\n\
        add_executable(c ../a.c)\\n' > CMakeLists.txt && cmake -B out && cmake --build out && out/c",
    ),
    ("pkg-config", "pkg-config --version"),
    ("node", "node -e 'console.log(1 + 1)' | grep 2"),
    ("npm", "npm --version"),
    ("pnpm", "pnpm --version"),
    ("python3", "python3 -c 'print(1 + 1)' | grep 2"),
    ("pip", "pip --version"),
    (
        "venv",
        "python3 -m venv /tmp/venv && /tmp/venv/bin/pip --version",
    ),
    ("uv", "uv --version"),
    ("mise", "mise --version"),
    ("ImageMagick", "convert -size 40x40 xc:red /tmp/a.png"),
    (
        "ffmpeg",
        "ffmpeg -loglevel error -y -loop 1 -i /tmp/a.png -t 1 -pix_fmt yuv420p /tmp/a.mp4",
    ),
    (
        "sqlite3",
        "sqlite3 /tmp/a.db 'create table a (b); insert into a values (1); select b from a' | grep 1",
    ),
    ("psql", "psql --version"),
    ("rsync", "rsync -a /tmp/a.txt /tmp/b.txt && cat /tmp/b.txt"),
    ("zip", "cd /tmp && zip -q a.zip a.txt"),
    ("unzip", "unzip -p /tmp/a.zip a.txt | grep found"),
    ("xz", "xz -c /tmp/a.txt | xz -d | grep found"),
    ("less", "less --version"),
    ("nano", "nano --version"),
    ("vim", "vim --version"),
    ("tmux", "tmux -V"),
];
/// Nothing of how it was set up may be left, wherever programs keep settings.
const LEFT: &str = "env; cat /etc/environment /etc/profile /etc/profile.d/* /etc/bash.bashrc /etc/gitconfig \
    /etc/pip.conf /etc/npmrc /usr/local/etc/npmrc /etc/wgetrc /etc/curlrc /root/.npmrc /root/.gitconfig \
    /root/.config/pip/pip.conf /root/.profile 2>/dev/null; cat /etc/apt/apt.conf /etc/apt/apt.conf.d/* \
    /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null; npm config ls -l; pip config list; true";

/// Prints and returns what a command says, which has to work.
async fn run(home: &Home, sandbox: &str, command: &str) -> String {
    let since = Instant::now();
    let path = format!("{sandbox}/commands");
    let command_of = json!({ "command": format!("({command}) 2>&1; echo \"ended with $?\"") });
    let response = home.riley.post(&path, command_of).await;
    let text = response.text().await.unwrap();
    let mut said = Vec::new();
    for line in text.lines() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let event: Value = serde_json::from_str(line).unwrap();
        if let Some(part) = event["stdout"].as_str() {
            said.extend(STANDARD.decode(part).unwrap());
        }
    }
    let said = String::from_utf8_lossy(&said).into_owned();
    println!("$ {command}\n{said}  after {:?}", since.elapsed());
    let said = said.strip_suffix("ended with 0\n");
    said.unwrap_or_else(|| panic!("{command} failed: {text}"))
        .trim()
        .to_owned()
}

/// A machine with the standard script, once it is ready, and the name of the result.
async fn set_up(image: &str) -> (Home, String) {
    let home = Home::with_both(&[], &[("SWARM_TEST_SLEEP_LOOKS", "1")]).await;
    let shown = home.alex.json(&home.settings).await;
    let script = &shown["setup"]["standard"]["script"];
    let change = json!({
        "sandboxes": {
            "backend": "docker", "image": image, "script": script, "cpuMillis": 2000, "memoryMb": 2048,
        },
        "network": { "network": "proxy" }, "shares": shares(100, 100), "limits": only(json!({})),
    });
    done(home.alex.patch(&home.settings, change).await).await;
    let since = Instant::now();
    let ended = |one: &Value| {
        let state = &one["setup"]["progress"]["state"];
        state == "ready" || state == "failed"
    };
    let shown = home.alex.wait_within(30 * 60, &home.settings, ended).await;
    let progress = &shown["setup"]["progress"];
    println!("after {:?}: {progress}", since.elapsed());
    assert_eq!(progress["state"], "ready");
    assert_eq!(progress["missing"], json!([]));

    let host = id(&home.host);
    let filter = format!("--filter=reference=swarm-setup-{host}");
    let result = docker(&["images", "--format", "{{.Repository}}:{{.Tag}}", &filter]).await;
    assert_eq!(result.lines().count(), 1, "{result}");
    (home, result)
}

/// Like people get one, because only that falls asleep.
async fn personal(home: &Home) -> String {
    let set_up = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&set_up, Value::Null).await).await;
    format!("/sandboxes/{}", made["id"].as_str().unwrap())
}

/// Uses each tool in a sandbox, installs programs with some of them, and uses those too, also after it slept.
async fn tools_work_in(home: &Home, sandbox: &str) {
    for (tool, uses) in EACH {
        println!("== {tool}");
        run(home, sandbox, uses).await;
    }
    for (_, install, _) in TOOLS {
        run(home, sandbox, install).await;
    }
    let works = async || {
        for (tool, _, shows) in TOOLS {
            assert!(!run(home, sandbox, shows).await.is_empty(), "{tool}");
        }
        let terminal = terminals::start(&home.riley, sandbox, "").await;
        let mut page = Page::open(&home.riley, &terminal, show("page")).await;
        // Its prompt depends on the image, and on whether that sandbox has root.
        let line = "node --version; ruff --version; cowsay from-npm; echo end-$((1 + 1))\r";
        page.type_in(&home.riley, line).await;
        let shown = page.until(&home.riley, "end-2").await;
        // Not what was typed, which is shown too.
        for expected in ["v22", "ruff 0.14.0", "< from-npm >"] {
            assert!(shown.contains(expected), "no {expected} in {shown}");
        }
        // Whoever typed in one a moment ago keeps the sandbox awake.
        terminals::end(&home.riley, &terminal, false).await;
    };
    works().await;
    // Nobody uses it for hours, so it falls asleep by itself. The next command wakes it.
    let passes = "UPDATE sandboxes SET used_at = now() - interval '2 hours'";
    home.database.run(passes).await;
    home.wait_until(sandbox, "asleep").await;
    works().await;
}

async fn everything_works_with(image: &str) {
    let (home, result) = set_up(image).await;
    println!("{}", docker(&["history", &result]).await);
    let all = docker(&["image", "inspect", &result]).await;
    let run_in = ["run", "--rm", "--network=none", "--entrypoint=sh"];
    let left = docker(&[&run_in[..], &[&result, "-c", LEFT]].concat()).await;
    for ours in [
        "127.0.0.1",
        "http_proxy",
        "HTTP_PROXY",
        "GIT_CONFIG",
        "SWARM_",
        "/.swarm/setup",
    ] {
        // Debian's own files have examples in comments.
        let counts = |line: &&str| !line.trim_start().starts_with('#');
        let has = |text: &str| text.lines().filter(counts).any(|line| line.contains(ours));
        assert!(!has(&all) && !has(&left), "{ours} is in {left}");
    }

    let host = home.alex.json(&home.host).await;
    let mut backends = host["backends"].as_array().unwrap().iter();
    let docker = backends.find(|one| one["name"] == "docker").unwrap();
    let is_fine = |what: &str| docker[what] == "";
    let choices = [
        ("auto", is_fine("rootProblem") && is_fine("rootWarning")),
        ("on", is_fine("rootProblem")),
        ("off", false),
    ];
    for (choice, gives_root) in choices {
        println!("== with root: {choice}");
        done(
            home.alex
                .patch(&home.settings, json!({ "root": choice }))
                .await,
        )
        .await;
        let sandbox = personal(&home).await;
        home.wait_until(&sandbox, "running").await;
        let known = |one: &Value| !one["root"].is_null();
        let has_root = home.riley.wait_for(&sandbox, known).await["root"] == true;
        assert_eq!(has_root, gives_root, "{choice}");
        // As agents hear it, see `agent_text`.
        let looked = run(&home, &sandbox, LOOK).await;
        for tool in ["apt-get", "mise", "uv", "ffmpeg"] {
            assert!(looked.contains(&format!("tool {tool}")), "{looked}");
        }
        assert!(
            looked.contains("system Debian GNU/Linux 13\n")
                || looked.contains("system Ubuntu 26.04\n")
        );
        assert!(looked.contains(if has_root { "user 0\n" } else { "user 1000\n" }));
        let who = run(&home, &sandbox, "id -u; echo $LANG").await;
        assert_eq!(
            who,
            if has_root {
                "0\nC.UTF-8"
            } else {
                "1000\nC.UTF-8"
            }
        );
        tools_work_in(&home, &sandbox).await;
        if has_root {
            run(
                &home,
                &sandbox,
                "apt-get update -qq && apt-get install -y -qq cowsay",
            )
            .await;
        }
        // Leaves its place to the next one. No session works in it.
        let shown = json!({ "sessions": [] });
        let deleted = home.riley.send(reqwest::Method::DELETE, &sandbox, shown);
        done(deleted.await).await;
    }
}

#[tokio::test]
#[ignore = "downloads about 500 MB"]
async fn everything_works_with_debian() {
    everything_works_with("debian:13").await;
}

#[tokio::test]
#[ignore = "downloads about 500 MB"]
async fn everything_works_with_ubuntu() {
    everything_works_with("ubuntu:26.04").await;
}

/// The steps of docs/guide/virtual-machines.md.
#[tokio::test]
#[ignore = "downloads about 500 MB, and needs QEMU and KVM"]
async fn the_result_also_works_in_virtual_machines() {
    let (home, result) = set_up("debian:13").await;
    let folder = tempfile::tempdir().unwrap();
    let files = folder.path().join("tools.tar.gz");
    let container = docker(&["create", "--network=none", &result]).await;
    let export = format!("docker export {container} | gzip -1 > {}", files.display());
    let exported = Command::new("sh").args(["-c", &export]).status().await;
    docker(&["rm", &container]).await;
    assert!(exported.unwrap().success());
    let mut prepare = home.worker_files.command();
    prepare.args(["prepare-image", "--name", "tools", "--files"]);
    let prepared = prepare.arg(&files).output().await.unwrap();
    assert!(prepared.status.success(), "{prepared:?}");
    println!("{}", String::from_utf8_lossy(&prepared.stdout));

    let ready = |host: &Value| {
        let mut all = host["backends"].as_array().unwrap().iter();
        all.any(|one| one["name"] == "qemu" && one["images"] == json!(["tools"]))
    };
    home.alex.wait_for(&home.host, ready).await;
    let change = json!({ "sandboxes": {
        "backend": "qemu", "image": "tools", "cpuMillis": 2000, "memoryMb": 2048,
    } });
    done(home.alex.patch(&home.settings, change).await).await;
    let sandbox = personal(&home).await;
    home.wait_until(&sandbox, "running").await;
    assert_eq!(home.all_virtual_machines().len(), 1);
    assert_eq!(
        run(&home, &sandbox, "id -u; echo $LANG").await,
        "1000\nC.UTF-8"
    );
    tools_work_in(&home, &sandbox).await;
}
