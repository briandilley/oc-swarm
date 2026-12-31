//! Sessions in accounts directly on the host. They need the program that makes those, so this runs in
//! the virtual machine of `directly_on_a_real_host.rs`.

use std::path::{Path, PathBuf};

use reqwest::Method;
use swarm_protocol::ACCOUNTS;
use tokio::process::Command;

use super::*;
use crate::support::commands::Running;

/// The accounts of sandboxes that this computer has.
fn accounts() -> Vec<String> {
    let all = std::fs::read_to_string("/etc/passwd").unwrap();
    let names = all.lines().filter_map(|line| line.split(':').next());
    let ours = names.filter(|name| name.starts_with("swarm-"));
    ours.map(str::to_owned).collect()
}

/// Accounts are named after their number.
fn number(account: &str) -> &str {
    account.strip_prefix("swarm-").unwrap()
}

/// As the guide's settings say.
fn folder_of(account: &str) -> PathBuf {
    Path::new("/var/lib/swarm-sandboxes").join(number(account))
}

/// How many processes run in one of these accounts, whatever the worker says.
fn running(account: &str) -> usize {
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let users = all.filter_map(|process| {
        let status = std::fs::read_to_string(process.path().join("status")).ok()?;
        let user = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
        user.split_whitespace().next().map(str::to_owned)
    });
    users.filter(|user| user == number(account)).count()
}

/// Tries to read what the server, its database, Docker and other people have here, and says what worked.
fn tries(place: &Place, others: &str) -> String {
    let server = place.home.server.process.id().unwrap();
    let settings = std::fs::read_to_string(format!("/proc/{server}/environ")).unwrap();
    let key = settings
        .split('\0')
        .find_map(|one| one.strip_prefix("SWARM_ENCRYPTION_KEY_FILE="))
        .unwrap();
    let worker = place.home.worker_files.state.path().join("worker");
    let worker = worker.display();
    format!(
        "could() {{ name=$1; shift; if \"$@\" > /dev/null 2>&1; then echo \"$name\"; fi; }}
         could docker docker ps
         could settings grep -az DATABASE_URL /proc/{server}/environ
         could key cat {key}
         could worker ls {worker}
         could login psql -w -h 127.0.0.1 -U postgres -c 'SELECT 1'
         could socket psql -w -U postgres -c 'SELECT 1'
         could database ls /var/lib/postgresql/*/main
         could root sudo -n true
         could project ls /home/alex/oc-swarm
         could backups cat /srv/backups/swarm.backup
         could accounts perl -MIO::Socket::UNIX -e \
           'IO::Socket::UNIX->new(\"/run/swarm-accounts.sock\") or exit 1'
         could others cat {others}"
    )
}

async fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let wait = async {
        while !is_so() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    assert!(
        timeout(Duration::from_secs(20), wait).await.is_ok(),
        "{what}"
    );
}

#[tokio::test]
#[ignore = "runs in a virtual machine, see directly_on_a_real_host.rs"]
async fn an_agent_works_directly_on_the_host_until_alex_turns_that_off() {
    let mut place = Place::new().await;
    // A new machine, for which nobody has chosen anything yet.
    let settings = add_machine(&place.home.alex, &place.home.host, "Direct", "linux").await;
    let riley = person(&place.home.alex, "riley").await;
    set_access(&place.home.alex, &settings, &riley, true).await;
    place.home.machine = format!("/machines/{}", id(&settings));
    place.home.settings = settings;
    let home = &place.home;
    let (alex, riley) = (&home.alex, &home.riley);

    // What the guide says to do is enough.
    let host = alex
        .wait_for(&home.host, |host| {
            let mut all = host["backends"].as_array().unwrap().iter();
            all.any(|one| one["name"] == ACCOUNTS)
        })
        .await;
    let mut all = host["backends"].as_array().unwrap().iter();
    let offered = all.find(|one| one["name"] == ACCOUNTS).unwrap();
    let nothing = [Value::Null, json!("")];
    assert!(nothing.contains(&offered["problem"]), "{offered}");
    let most = json!({ "sandboxes": 20, "cpuMillis": 2000, "memoryMb": 4096 });
    assert_eq!(offered["most"], most);
    assert_eq!(host["direct"], false);

    // Off until Alex accepts that the server is on this computer too.
    let network = json!({ "network": { "network": "normal" } });
    done(alex.patch(&home.settings, network).await).await;
    let sandboxes = json!({ "backend": ACCOUNTS, "image": "", "cpuMillis": 500, "memoryMb": 256 });
    let change = json!({ "sandboxes": sandboxes, "shares": shares(5, 5) });
    let refusal = alex.patch(&home.settings, change.clone()).await;
    refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
    let direct = format!("{}/direct", home.host);
    let turn_on = async |server: &str| {
        let answer = json!({ "server": server });
        alex.send(Method::PUT, &direct, answer).await
    };
    let refusal = turn_on("elsewhere").await;
    refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
    done(turn_on("here").await).await;
    done(alex.patch(&home.settings, change).await).await;

    let session = place
        .start("write: notes.txt from the agent\nshell: cat notes.txt; id -un; pwd\nsay: Done")
        .await;
    let first = allowed_turn(&place, &session, 0).await;
    let all = accounts();
    let [account] = &*all else {
        panic!("not one account: {all:?}");
    };
    let output = of(&first, "result")[1]["text"].as_str().unwrap();
    assert!(
        output.contains("from the agent") && output.contains(account),
        "{output}"
    );
    assert_eq!(of(&first, "text")[0]["text"], "Done");
    let told = place.told(&session).await["told"].take();
    let told = told.as_str().unwrap();
    for expected in [
        "an account of its own directly on a computer with Debian ",
        "with 0.5 cores and 256 MB of memory. It may be on the user's own computer,",
        &format!("**Your folder** is {}", folder_of(account).display()),
        "You aren't root here, so install into your home folder.",
        "What you install stays for this session only.\n",
        "**Network:** You can reach the internet.\n",
    ] {
        assert!(told.contains(expected), "{expected}: {told}");
    }
    assert!(place.last_instructions().contains(told));
    let sandbox = place.sandbox(&session).await;
    assert_eq!(
        home.inside(&sandbox, "cat notes.txt").await,
        "from the agent"
    );
    assert_eq!(home.container(&sandbox).await, "");

    // Riley reads what it means there before the agent works without asking.
    let path = format!("{session}/without-asking");
    let told = json!({ "withoutAsking": true, "read": [] });
    let told = done(riley.post(&path, told).await).await;
    let unread = told["unread"].as_array().unwrap().iter();
    let parts: Vec<_> = unread.map(|one| one["part"].as_str().unwrap()).collect();
    assert_eq!(parts, ["general", "network", "direct"], "{told}");
    riley.lets_it_work(&session, true).await;
    let after = last_number(&first);
    place
        .prompt(&session, "shell: touch unasked.txt\nsay: Done")
        .await;
    let entries = turn(&place, &session, after).await;
    assert!(of(&entries, "asks").is_empty(), "{entries:?}");
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    let first = entries;
    home.inside(&sandbox, "rm unasked.txt").await;
    riley.lets_it_work(&session, false).await;

    // Alex has one there too. Neither the server's things nor Alex's can be read from Riley's.
    let own = person(alex, "alex").await;
    set_access(alex, &home.settings, &own, true).await;
    let list = format!("{}/sandboxes", home.machine);
    let of_alex = done(alex.post(&list, json!({ "name": "Own" })).await).await;
    let of_alex = format!("/sandboxes/{}", of_alex["id"].as_str().unwrap());
    let is_running = |sandbox: &Value| sandbox["state"] == "running";
    alex.wait_for(&of_alex, is_running).await;
    let write = "echo hidden > secret; echo $PWD/secret; sleep 1000 > /dev/null 2>&1 &";
    let (secret, ..) = Running::start(alex, &of_alex, write).await.ended().await;
    let script = tries(&place, secret.trim());
    // The same as the worker's user, to see that this would find something.
    let here = Command::new("sh").args(["-c", &script]).output().await;
    let here = String::from_utf8(here.unwrap().stdout).unwrap();
    let expected = ["docker", "settings", "key", "worker", "accounts"];
    assert_eq!(here.lines().collect::<Vec<_>>(), expected);
    assert_eq!(home.inside(&sandbox, &script).await, "");

    // Without access, everything of Riley's ends, also in the background, and nothing of Alex's.
    let background = "setsid sleep 1000 > /dev/null 2>&1 & echo started";
    assert_eq!(home.inside(&sandbox, background).await, "started");
    let account_of_alex = accounts().into_iter().find(|one| one != account).unwrap();
    let before = running(&account_of_alex);
    assert!(running(account) > 0 && before > 0);
    assert!(secret.contains(folder_of(&account_of_alex).to_str().unwrap()));
    let riley_path = person(alex, "riley").await;
    set_access(alex, &home.settings, &riley_path, false).await;
    wait_until("something of Riley's still runs", || running(account) == 0).await;
    assert_eq!(running(&account_of_alex), before);
    set_access(alex, &home.settings, &riley_path, true).await;
    let start = json!({ "running": true });
    done(riley.patch(&sandbox, start.clone()).await).await;
    home.wait_until(&sandbox, "running").await;

    // Alex turns it off. Everything ends, and the files stay.
    done(alex.delete(&direct).await).await;
    let stopped = home.wait_until(&sandbox, "stopped").await;
    let why = stopped["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("turned off"), "{why}");
    let ended = || accounts().iter().all(|one| running(one) == 0);
    wait_until("something still runs", ended).await;
    assert_eq!(accounts().len(), 2);
    let refusal = riley.patch(&sandbox, start.clone()).await;
    refused(refusal, StatusCode::CONFLICT).await;

    // On again, Riley and the agent go on where they were.
    done(turn_on("here").await).await;
    done(riley.patch(&sandbox, start).await).await;
    home.wait_until(&sandbox, "running").await;
    place
        .prompt(&session, "shell: cat notes.txt\nsay: Again")
        .await;
    let second = allowed_turn(&place, &session, last_number(&first)).await;
    let output = of(&second, "result")[0]["text"].as_str().unwrap();
    assert!(output.contains("from the agent"), "{output}");

    // Deleting them leaves no account and no files.
    done(riley.delete(&sandbox).await).await;
    done(alex.delete(&of_alex).await).await;
    wait_until("an account is still there", || accounts().is_empty()).await;
    assert_eq!(running(account), 0);
    for folder in [folder_of(account), folder_of(&account_of_alex)] {
        assert!(!folder.exists(), "{folder:?} is still there");
    }
}
