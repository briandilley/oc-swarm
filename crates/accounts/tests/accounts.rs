//! The real program with root rights, in a container of its own. A small script stands in for
//! systemd: it listens, and starts the program for each connection.
#![cfg(target_os = "linux")]

use std::{
    env::consts::ARCH,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::Path,
    process::{Command, Stdio, id},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

const DOCKERFILE: &str = include_str!("computer.Dockerfile");
const WORKER: u32 = 1500;
/// Of an ordinary person on the computer.
const RILEY: u32 = 1501;
const SETTINGS: &str = "worker = 1500\nfolder = /var/lib/swarm-sandboxes\nmost-accounts = 5\n\
     all-memory = 4096\nall-processes = 4000\nall-processors = 200\n";
/// Everything that belongs to one of our accounts, wherever it is.
const LEFT: &str = "find / -xdev \\( -uid +69999 -uid -100000 -o -gid +69999 -gid -100000 \\) \
     -not -path '/proc/*'; cat /etc/passwd /etc/shadow /etc/group /etc/gshadow /etc/subuid \
     /etc/subgid | grep swarm-7; ls /var/lib/swarm-sandboxes /var/lib/swarm-accounts";
/// What is there after everything was deleted.
const NOTHING_LEFT: &str =
    "/var/lib/swarm-accounts:\nnext\nnumbers.lock\n\n/var/lib/swarm-sandboxes:\n";

/// Ends when dropped.
struct Computer(String);

impl Computer {
    fn new(options: &[&str]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let computer = Self(format!("swarm-test-accounts-{}-{count}", id()));
        let image = image();
        let start = ["run", "-d", "--rm", "--init", "--network=none", "--name"];
        let program = [
            "sh",
            "-c",
            "echo /accounts > /program; exec timeout 900 perl /listen",
        ];
        docker(&[&start[..], &[&computer.0], options, &[&image], &program].concat());
        let built = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/sandbox/swarm-accounts-{ARCH}"));
        let into = format!("{}:/accounts", computer.0);
        docker(&["cp", built.to_str().expect("a plain path"), &into]);
        computer.write("/etc/swarm-accounts.conf", SETTINGS);
        computer.root("until [ -S /run/swarm ]; do sleep 0.05; done");
        computer
    }

    /// Returns what it printed, also if it failed.
    fn run(&self, user: u32, script: &str) -> String {
        let user = format!("--user={user}:{user}");
        let mut command = Command::new("docker");
        let command = command.args(["exec", &user, &self.0, "timeout", "300", "sh", "-c", script]);
        let done = command.output().unwrap();
        String::from_utf8(done.stdout).unwrap() + &String::from_utf8_lossy(&done.stderr)
    }

    fn root(&self, script: &str) -> String {
        self.run(0, script)
    }

    fn write(&self, path: &str, text: &str) {
        assert_eq!(self.root(&format!("cat > {path} <<'END'\n{text}\nEND")), "");
    }

    /// Runs something in the background, in a session of its own.
    fn start(&self, user: u32, script: &str) {
        let user = format!("--user={user}:{user}");
        docker(&["exec", "-d", &user, &self.0, "sh", "-c", script]);
    }

    fn ask_as(&self, user: u32, request: &str) -> String {
        self.run(user, &format!("perl /ask '{request}'"))
    }

    fn ask(&self, request: &str) -> String {
        self.ask_as(WORKER, request)
    }

    #[track_caller]
    fn refuses(&self, request: &str, reason: &str) {
        let answer = self.ask(request);
        let expected = answer.starts_with("1 problem ") && answer.contains(reason);
        assert!(expected, "{request}: {answer}");
        assert_eq!(answer.lines().count(), 1, "{answer}");
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-fv", &self.0]).output();
    }
}

fn docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

/// Its name says what it was made from, because another version of this project may make its own at
/// the same time.
fn image() -> String {
    // Docker refuses one of two builds that make the same image at once, if it had nothing of it before.
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(make_image).clone()
}

fn make_image() -> String {
    let mut version = DefaultHasher::new();
    DOCKERFILE.hash(&mut version);
    let name = format!("swarm-test-accounts:{:016x}", version.finish());
    let mut build = Command::new("docker")
        .args(["build", "-q", "-t", &name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut file = build.stdin.take().unwrap();
    file.write_all(DOCKERFILE.as_bytes()).unwrap();
    drop(file);
    assert!(build.wait().unwrap().success());
    name
}

fn sandbox(number: u32) -> String {
    format!("0b1c2d3e-4f50-4a6b-8c7d-9e8f{number:08}")
}

#[test]
fn only_the_worker_may_ask() {
    let computer = Computer::new(&[]);
    assert_eq!(computer.ask("1 list"), "1 ok\nend\n");
    for other in [0, RILEY] {
        let answer = computer.ask_as(other, "1 list");
        assert_eq!(answer, "1 problem Only the worker may ask.\n");
    }
    // Nor does it work for somebody who starts it, without a connection or without root rights.
    let answer = computer.root("echo '1 list' | /accounts 2>&1");
    assert!(answer.contains("Can't tell who asks"), "{answer}");
    let answer = computer.run(WORKER, "/accounts 2>&1 < /dev/null");
    assert!(answer.contains("needs root rights"), "{answer}");
    let answer = computer.root("/accounts limits 2>&1; echo code $?");
    assert!(
        answer.contains("doesn't run in swarm-sandboxes.slice"),
        "{answer}"
    );
    assert!(answer.ends_with("code 1\n"), "{answer}");
}

#[test]
fn requests_have_limits() {
    let computer = Computer::new(&[]);
    computer.refuses("1 shell id", "doesn't know this request");
    computer.refuses("2 list", "speaks version 1");
    computer.refuses(&"x".repeat(100_000), "too long");
    let start = Instant::now();
    let answer = computer.run(WORKER, "perl /ask '1 list' open");
    assert_eq!(answer, "1 problem The request took too long.\n");
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[test]
fn only_root_changes_the_settings() {
    let computer = Computer::new(&[]);
    let file = "/etc/swarm-accounts.conf";
    computer.root(&format!("chown {WORKER} {file}"));
    computer.refuses("1 list", "only root can change");
    computer.root(&format!("chown 0 {file}; chmod 666 {file}"));
    computer.refuses("1 list", "only root can change");
    computer.root(&format!("mv {file} /x; chmod 644 /x; ln -s /x {file}"));
    computer.refuses("1 list", "Can't read");
    computer.root(&format!(
        "mv /x {file}; mkdir -m 777 /var/lib/swarm-accounts"
    ));
    computer.refuses("1 list", "only root can open");
}

/// The limits need systemd, see `machine.pl`. Everything else comes before them.
#[test]
fn says_early_what_is_wrong_with_a_computer() {
    let computer = Computer::new(&[]);
    computer.write("/etc/subuid", "nonsense");
    computer.refuses("1 check", "Can't understand line 1 of /etc/subuid");
    computer.write("/etc/subuid", "riley:99999:1");
    computer.refuses("1 check", "Somebody else has the number 99999");
    computer.root("rm /etc/subuid; chmod 777 /var/lib/swarm-sandboxes");
    computer.refuses("1 check", "Somebody else than root can change");
    computer.root("rmdir /var/lib/swarm-sandboxes; mv /usr/sbin/userdel /away");
    computer.refuses("1 check", "This computer has no /usr/sbin/userdel");
    computer.root("mv /away /usr/sbin/userdel");
    computer.refuses("1 check", "Can't run /usr/bin/systemctl");
}

#[test]
fn makes_and_deletes_an_account() {
    let computer = Computer::new(&[]);
    let (alex, riley) = (sandbox(1), sandbox(2));
    // Asked twice, as after an answer that got lost.
    for _ in 0..2 {
        assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    }
    assert_eq!(computer.ask(&format!("1 make {riley}")), "1 ok\n");
    let all = computer.ask("1 list");
    let mut all: Vec<_> = all.lines().collect();
    all[1..3].sort_unstable();
    let line = |id: &str, number| format!("{id} ready folder=/var/lib/swarm-sandboxes/{number}");
    assert_eq!(
        all,
        ["1 ok", &line(&alex, 70000), &line(&riley, 70001), "end"]
    );

    let home = "/var/lib/swarm-sandboxes/70000/home";
    let account =
        format!("swarm-70000:x:70000:70000:Sandbox of OpenCode Swarm:{home}:/usr/sbin/nologin\n");
    assert_eq!(computer.root("getent passwd 70000"), account);
    assert_eq!(computer.run(70000, "id -G"), "70000\n");
    // No password, and expired since 1970.
    assert_eq!(
        computer.root("grep swarm-70000 /etc/shadow | cut -d: -f2,8"),
        "!:1\n"
    );
    assert_eq!(
        computer.root("cat /etc/subuid /etc/subgid | grep swarm"),
        ""
    );
    let rights = "cd /var/lib/swarm-sandboxes; stat -c '%n %a %u %g' . 70000 70000/*";
    assert_eq!(
        computer.root(rights),
        ". 711 0 0\n70000 710 0 70000\n70000/home 700 70000 70000\n\
         70000/programs 750 0 70000\n70000/workspace 700 70000 70000\n"
    );
    // Its own folders are all that it can change, and nobody else gets in.
    let own = "cd /var/lib/swarm-sandboxes/70000 && echo mine > home/a && echo mine > workspace/a
         ls programs; for place in . .. programs ../70001 ../70001/home; do
             touch $place/b 2>/dev/null && echo wrote to $place; done";
    assert_eq!(computer.run(70000, own), "");
    let others = "cat /var/lib/swarm-sandboxes/70000/*/a /var/lib/swarm-sandboxes/70000/home/a \
         2>/dev/null; ls /var/lib/swarm-sandboxes 2>/dev/null";
    for other in [70001, WORKER, RILEY] {
        assert_eq!(computer.run(other, others), "");
    }

    assert_eq!(computer.ask(&format!("1 delete {alex}")), "1 ok\n");
    assert_eq!(
        computer.root("getent passwd 70000 70001 | cut -d: -f1"),
        "swarm-70001\n"
    );
    // Asked again, and for one that never existed.
    for one in [&alex, &riley, &sandbox(3)] {
        assert_eq!(computer.ask(&format!("1 delete {one}")), "1 ok\n");
    }
    assert_eq!(computer.root(LEFT), NOTHING_LEFT);
    // The same sandbox would get another number.
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    assert_eq!(computer.root("ls /var/lib/swarm-sandboxes"), "70002\n");
}

/// Each is held right before it makes a folder, so both have seen that the one for all is missing.
#[test]
fn the_first_two_sandboxes_can_come_at_once() {
    let computer = Computer::new(&[]);
    assert_eq!(computer.ask("1 list"), "1 ok\nend\n");
    let calls = "?mkdir,?mkdirat";
    let hold = format!("strace -qq -o /dev/null -e trace={calls} -e inject={calls}:delay_enter=2s");
    computer.write("/program", &format!("{hold} /accounts"));
    let both = format!(
        "perl /ask '1 make {}' & perl /ask '1 make {}' & wait",
        sandbox(1),
        sandbox(2)
    );
    assert_eq!(computer.run(WORKER, &both), "1 ok\n1 ok\n");
    let rights = "stat -c '%a %u %g' /var/lib/swarm-sandboxes; ls /var/lib/swarm-sandboxes";
    assert_eq!(computer.root(rights), "711 0 0\n70000\n70001\n");
}

#[test]
fn what_it_didnt_make_stays() {
    let computer = Computer::new(&[]);
    // Everything looks like ours, but there is no record of it.
    computer.root(
        "cd /var/lib; mkdir -p swarm-sandboxes/70000/home swarm-sandboxes/70003/home
         useradd -u 70000 -d /var/lib/swarm-sandboxes/70000/home swarm-70000
         groupadd -g 70001 friends
         useradd -u 5000 swarm-70002
         echo kept | tee swarm-sandboxes/70000/home/file swarm-sandboxes/70003/home/file",
    );
    let others = "cat /var/lib/swarm-sandboxes/7000[03]/home/file; getent group 70001
         getent passwd swarm-70000 swarm-70002 | cut -d: -f3";
    let before = computer.root(others);
    assert_eq!(before, "kept\nkept\nfriends:x:70001:\n70000\n5000\n");
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    assert_eq!(
        computer.root("cut -d' ' -f1 /var/lib/swarm-accounts/*-*[0-9]"),
        "70004\n"
    );
    assert_eq!(computer.ask(&format!("1 delete {alex}")), "1 ok\n");
    assert_eq!(computer.ask(&format!("1 delete {}", sandbox(2))), "1 ok\n");
    assert_eq!(computer.root(others), before);

    // Somebody has replaced the account by one with the same name.
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    computer.root("userdel swarm-70005; useradd -u 5001 swarm-70005");
    computer.refuses(&format!("1 delete {alex}"), "has the number 5001 now");
    assert_eq!(computer.root("id -u swarm-70005"), "5001\n");
    assert_eq!(
        computer.ask("1 list"),
        format!("1 ok\n{alex} deleting folder=/var/lib/swarm-sandboxes/70005\nend\n")
    );
    computer.refuses(&format!("1 make {alex}"), "Delete it first");
    computer.root("userdel swarm-70005");
    assert_eq!(computer.ask(&format!("1 delete {alex}")), "1 ok\n");
    assert_eq!(computer.root(others), before);
}

#[test]
fn some_places_are_refused() {
    let computer = Computer::new(&[]);
    let make = format!("1 make {}", sandbox(1));
    let set = |folder: &str| {
        let settings = SETTINGS.replace("/var/lib/swarm-sandboxes", folder);
        computer.write("/etc/swarm-accounts.conf", &settings);
    };
    let long = |length| format!("/srv/{}", "x".repeat(length - "/srv//70000/home".len()));
    set(&long(83));
    computer.refuses(&make, "would have 83 bytes, and only 82 work");
    computer.root(&format!(
        "mkdir /srv/riley; chown {RILEY} /srv/riley; ln -s /etc /srv/link"
    ));
    set("/srv/riley/sandboxes");
    computer.refuses(&make, "Somebody else than root can change");
    set("/tmp/sandboxes");
    computer.refuses(&make, "Somebody else than root can change");
    set("/srv/link/sandboxes");
    computer.refuses(&make, "Can't open");
    // Nothing was recorded or made on the way.
    assert_eq!(computer.ask("1 list"), "1 ok\nend\n");
    let made = "ls /etc | grep sandboxes; ls /srv /srv/riley; getent passwd 70000";
    assert_eq!(computer.root(made), "/srv:\nlink\nriley\n\n/srv/riley:\n");
    set(&long(82));
    assert_eq!(computer.ask(&make), "1 ok\n");

    // The folder that it was made in counts, whatever the settings say later.
    set("/var/lib/swarm-sandboxes");
    for number in 2..=5 {
        assert_eq!(
            computer.ask(&format!("1 make {}", sandbox(number))),
            "1 ok\n"
        );
    }
    computer.refuses(&format!("1 make {}", sandbox(6)), "already has 5 sandboxes");
    let first = format!("{} ready folder={}/70000\n", sandbox(1), long(82));
    let all = computer.ask("1 list");
    assert!(all.contains(&first), "{all}");
    computer.root("mv /srv/x* /srv/away");
    let delete = format!("1 delete {}", sandbox(1));
    computer.refuses(&delete, "Can't open");
    computer.root("mkdir $(cut -d' ' -f3 /var/lib/swarm-accounts/*01)");
    computer.refuses(&delete, "is missing");
    computer.root("rmdir /srv/x*; mv /srv/away $(cut -d' ' -f3 /var/lib/swarm-accounts/*01)");
    assert_eq!(computer.ask(&delete), "1 ok\n");
    assert_eq!(computer.root("ls /srv/x*; getent passwd 70000"), "");
}

#[test]
fn deleting_never_leaves_the_folder() {
    let computer = Computer::new(&[]);
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    computer.root(
        "mkdir -p /srv/shared/inside; echo kept > /srv/shared/inside/file
         echo kept > /srv/shared/file; chmod 777 /srv/shared /srv/shared/inside",
    );
    let tricks = "cd /var/lib/swarm-sandboxes/70000/workspace || exit 1
         ln -s /srv/shared to-folder; ln -s /srv/shared/file to-file; ln -s ../../.. up
         mkdir -p moved-1/moved-2/moved-3 moved-4 a/b; echo x > moved-5; ln -s /srv/shared a/b/c
         ln -s /srv/shared moved-6; echo x > \"$(printf 'line\\nand \\377 spaces')\"
         mkfifo a/pipe; mkdir a/closed; echo x > a/closed/file; chmod 0 a/closed/file a/closed
         for i in $(seq 3000); do echo x > a/b/$i; done
         perl -e 'for (1..3500) { mkdir \"d\"; chdir \"d\" or die \"$_ $!\" } mkdir \"../moved-\"'
         echo done";
    assert_eq!(computer.run(70000, tricks), "done\n");
    // Files of others in there go as well, but one that has a second name stays under that.
    computer.root(
        "cd /var/lib/swarm-sandboxes/70000/home; echo x > of-root; chmod 600 of-root
         ln /srv/shared/file second; mkdir -p roots/own; echo x > roots/own/file
         mkdir -p /var/spool/cron/crontabs; cd /var/spool/cron/crontabs
         echo x | tee mine others; chown 70000 mine; chown 1501 others",
    );

    // Whatever still runs ends first.
    computer.start(70000, "exec sleep 600");
    assert_eq!(computer.ask(&format!("1 delete {alex}")), "1 ok\n");
    assert_eq!(computer.root(LEFT), NOTHING_LEFT);
    let shared = "cat /srv/shared/file /srv/shared/inside/file; stat -c %h /srv/shared/file
         ls /var/spool/cron/crontabs";
    assert_eq!(computer.root(shared), "kept\nkept\n1\nothers\n");
}

/// What `measure` says about the first sandbox.
fn measured(computer: &Computer) -> (u64, bool) {
    let said = computer.ask("1 measure");
    let line = said
        .strip_prefix(&format!("1 ok\n{} ", sandbox(1)))
        .and_then(|rest| rest.strip_suffix("\nend\n"));
    let line = line.unwrap_or_else(|| panic!("{said}"));
    let bytes = line.strip_suffix(" incomplete");
    (bytes.unwrap_or(line).parse().unwrap(), bytes.is_none())
}

#[test]
fn measuring_never_leaves_the_folder() {
    let computer = Computer::new(&[]);
    assert_eq!(computer.ask("1 measure"), "1 ok\nend\n");
    assert_eq!(computer.ask(&format!("1 make {}", sandbox(1))), "1 ok\n");
    let (empty, is_all) = measured(&computer);
    assert!(empty < 100_000 && is_all, "{empty}");
    computer.root(
        "mkdir -m 755 /srv/shared; head -c 50000000 /dev/zero > /srv/shared/large
         chmod 644 /srv/shared/large; echo x > /srv/shared/small",
    );
    let files = "cd /var/lib/swarm-sandboxes/70000/workspace || exit 1
         ln -s /srv/shared to-folder; ln -s /srv/shared/large to-file; ln -s ../../.. up
         ln -s . itself; mkfifo pipe; mkdir -p a/b closed; head -c 3000000 /dev/zero > a/b/one
         ln a/b/one two; ln a/b/one ../home/three; truncate -s 900G sparse
         head -c 1000000 /dev/zero > closed/file; chmod 0 closed/file closed; echo done";
    assert_eq!(computer.run(70000, files), "done\n");
    let (used, is_all) = measured(&computer);
    let added = used - empty;
    assert!((4_000_000..4_100_000).contains(&added) && is_all, "{added}");
    // What `du` says, which also counts a file with several names once.
    let du = computer.root("du -s --block-size=1 /var/lib/swarm-sandboxes/70000 | cut -f1");
    assert!(
        du.trim().parse::<u64>().unwrap().abs_diff(used) < 10_000,
        "{du}"
    );

    let deep = "cd ~ && perl -e 'for (1..3500) { mkdir \"d\"; chdir \"d\" or die \"$_ $!\" }' && echo done";
    let home = "export HOME=/var/lib/swarm-sandboxes/70000/home";
    assert_eq!(computer.run(70000, &format!("{home}; {deep}")), "done\n");
    let (deep, is_all) = measured(&computer);
    // Folders take nothing on some disks.
    assert!(deep >= used && !is_all, "{deep}, {is_all}");
}

/// Held right in the middle of measuring.
#[test]
fn measuring_holds_up_nothing() {
    let computer = Computer::new(&[]);
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    let hold = "strace -qq -o /dev/null -e trace=openat2 -e inject=openat2:delay_enter=15s";
    computer.write("/program", &format!("{hold} /accounts"));
    computer.start(WORKER, "perl /ask '1 measure' > /tmp/measured");
    let begin = Instant::now();
    computer.root("sleep 1; until pgrep -x accounts; do sleep 0.1; done");
    computer.write("/program", "/accounts");
    computer.start(70000, "exec sleep 600");
    for request in ["list", "stop ID", "make ID", "delete ID"] {
        let answer = computer.ask(&format!("1 {}", request.replace("ID", &alex)));
        assert!(answer.starts_with("1 ok\n"), "{request}: {answer}");
    }
    let took = begin.elapsed();
    assert_eq!(
        computer.root("pgrep -cx accounts; cat /tmp/measured"),
        "1\n"
    );
    assert!(took < Duration::from_secs(12), "{took:?}");
    // It was deleted meanwhile.
    computer.root("while pgrep -x accounts; do sleep 0.1; done; sleep 0.2");
    assert_eq!(computer.root("cat /tmp/measured"), "1 ok\nend\n");
}

/// Somebody whose containers may use one of our numbers could open that sandbox's files.
#[test]
fn numbers_of_containers_are_left_out() {
    let computer = Computer::new(&[]);
    let ranges = |users: &str, groups: &str| {
        computer.write("/etc/subuid", users);
        computer.write("/etc/subgid", groups);
    };
    let make = |number| format!("1 make {}", sandbox(number));
    let numbers = "cut -d' ' -f1 /var/lib/swarm-accounts/*-*[0-9] 2>/dev/null";

    ranges("riley:99999:1", "");
    computer.refuses(&make(1), "Somebody else has the number 99999");
    ranges("riley:65536:34463", "");
    computer.refuses(&make(1), "Other people's containers may use every number");
    ranges("", "riley:7000:lots");
    computer.refuses(&make(1), "Can't understand line 1 of /etc/subgid");
    computer.root("rm /etc/subuid; mkdir /etc/subuid; : > /etc/subgid");
    computer.refuses(&make(1), "Can't read /etc/subuid");
    assert_eq!(
        computer.root(&format!("{numbers}; getent passwd | grep swarm")),
        ""
    );

    computer.root("rmdir /etc/subuid");
    ranges("riley:69990:20", "riley:70010:5");
    assert_eq!(computer.ask(&make(1)), "1 ok\n");
    assert_eq!(computer.root(numbers), "70015\n");

    // Whoever gets a range later.
    let folder = "folder=/var/lib/swarm-sandboxes/70015";
    let list = |warning: &str| format!("1 ok\n{} ready {folder}{warning}\nend\n", sandbox(1));
    assert_eq!(computer.ask("1 list"), list(""));
    ranges("", "riley:70015:1");
    assert_eq!(computer.ask("1 list"), list(" number-shared"));
    ranges("riley:99999:1", "");
    assert_eq!(computer.ask("1 list"), list(" number-shared"));
    ranges("nonsense", "");
    assert_eq!(computer.ask("1 list"), list(" number-unchecked"));
    assert_eq!(computer.ask(&format!("1 delete {}", sandbox(1))), "1 ok\n");
}

/// Programs of the whole computer read these lists, also those that don't run as root.
#[test]
fn lists_of_accounts_keep_their_rights() {
    let computer = Computer::new(&[]);
    // As after an administrator made somebody an account, so that the copies are there too.
    computer.root("useradd -m riley; useradd -m sam; groupadd friends; userdel sam");
    let rights = "stat -c '%n %a %u %g' /etc/passwd /etc/passwd- /etc/group /etc/group- /etc/shadow \
         /etc/shadow- /etc/gshadow /etc/gshadow- /etc/subuid /etc/subuid- /etc/subgid /etc/subgid-; \
         ls /etc";
    let before = computer.root(rights);
    assert!(before.contains("/etc/passwd 644 0 0\n"), "{before}");
    assert!(!before.contains("No such file"), "{before}");
    let alex = sandbox(1);
    for request in ["make", "delete"] {
        assert_eq!(computer.ask(&format!("1 {request} {alex}")), "1 ok\n");
        assert_eq!(computer.root(rights), before, "{request}");
    }
}

/// A power cut may only find an account whose record is on disk, with every folder that leads there.
#[test]
fn the_record_is_on_disk_before_the_account() {
    let computer = Computer::new(&[]);
    let calls = "?mkdir,?mkdirat,fsync,?rename,?renameat,?renameat2,?clone,?clone3,?vfork,?fork";
    // Making this one would save the names in /var/lib as well.
    computer.root("mkdir -m 711 /var/lib/swarm-sandboxes");
    computer.root(&format!(
        "echo strace -y -o /calls -e trace={calls} /accounts > /program"
    ));
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    let calls = computer.root("cat /calls");
    let calls: Vec<_> = calls.lines().collect();
    let first = |words: &[&str]| {
        let has_all = |call: &&str| words.iter().all(|word| call.contains(word));
        let found = calls.iter().position(has_all);
        found.unwrap_or_else(|| panic!("no {words:?} in {calls:#?}"))
    };
    let order = [
        first(&["mkdir", "/var/lib/swarm-accounts\""]),
        first(&["fsync(", "</var/lib>"]),
        first(&["rename", "/next\""]),
        first(&["rename", &format!("/{alex}\"")]),
    ];
    assert!(order.is_sorted(), "{order:?} in {calls:#?}");
    // Each new name is on disk before anything else begins.
    for renamed in &order[2..] {
        assert!(
            calls[renamed + 1].contains("</var/lib/swarm-accounts>"),
            "{calls:#?}"
        );
    }
    let runs = |call: &&str| call.contains("fork") || call.contains("clone");
    let last = calls.iter().rposition(runs).unwrap();
    let after = calls[order[3]..].iter().position(runs).unwrap() + order[3];
    // `groupadd`, `useradd`, `usermod` and the look at its number.
    assert!(
        calls[after..=last].iter().filter(|call| runs(call)).count() == 4,
        "{calls:#?}"
    );
}

/// Which programs run with these as their real numbers, without those that have ended.
fn programs(computer: &Computer, users: &str) -> String {
    let script = format!(
        "for one in /proc/[0-9]*; do
             awk '/^State:/ {{ state = $2 }} /^Uid:/ {{ user = $2 }}
                  END {{ if (state !~ /[ZX]/) print user }}' $one/status 2>/dev/null
         done | grep -E '^({users})$' | sort | uniq -c | tr -s ' '"
    );
    computer.root(&script)
}

fn wait_for_programs(computer: &Computer, users: &str, expected: &str) {
    let late = Instant::now() + Duration::from_secs(30);
    while programs(computer, users) != expected {
        let found = programs(computer, users);
        assert!(Instant::now() < late, "{found:?}, not {expected:?}");
    }
}

#[test]
fn stopping_ends_everything_and_nothing_else() {
    let computer = Computer::new(&["--cpus=2", "--pids-limit=500"]);
    for number in 1..=2 {
        assert_eq!(
            computer.ask(&format!("1 make {}", sandbox(number))),
            "1 ok\n"
        );
    }
    for user in [0, RILEY, 70001] {
        computer.start(user, "exec sleep 601");
    }
    computer.start(70000, "exec sleep 600");
    computer.start(70000, "trap '' TERM INT HUP; sleep 604; :");
    computer.start(70000, "sleep 602 & kill -STOP $!; wait");
    // One that root's program could go back from.
    computer.start(0, "exec setpriv --ruid 70000 --clear-groups sleep 603");
    wait_for_programs(&computer, "1501|7000.", " 1 1501\n 6 70000\n 1 70001\n");
    // Twenty that are always replaced by a new one, so that no list of them is ever right.
    let hop = "perl -e 'for (1..20) { next if fork; while (1) { exit if fork; select undef, undef, undef, 0.001 } }'";
    computer.start(70000, hop);
    computer.root("echo kept > /var/lib/swarm-sandboxes/70000/home/file; sleep 1");

    let stop = format!("1 stop {}", sandbox(1));
    let start = Instant::now();
    assert_eq!(computer.ask(&stop), "1 ok\n");
    println!("stopped after {:?}", start.elapsed());
    assert_eq!(programs(&computer, "1501|7000."), " 1 1501\n 1 70001\n");
    assert_eq!(computer.root("pgrep -cf '^sleep 601'"), "3\n");
    assert_eq!(
        computer.root("cat /var/lib/swarm-sandboxes/70000/home/file"),
        "kept\n"
    );
    // Again, and for one that never existed.
    assert_eq!(computer.ask(&stop), "1 ok\n");
    assert_eq!(computer.ask(&format!("1 stop {}", sandbox(3))), "1 ok\n");
}

const NOTHING: [&str; 0] = [];

/// Starts this script in the account and stops the sandbox, again and again. Says how often something
/// was left, or how the request failed.
fn fight(script: &str, rounds: u32) -> Vec<String> {
    let computer = Computer::new(&["--cpus=2", "--pids-limit=300"]);
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    let started = "open(my $started, '>', '/tmp/started') or die; close $started;\n";
    computer.write("/fight", &format!("{started}{script}"));
    computer.write(
        "/rounds",
        &format!(
            r#"
for round in $(seq {rounds}); do
  rm -f /tmp/started
  setpriv --reuid 70000 --regid 70000 --clear-groups setsid perl /fight > /dev/null 2>&1 &
  # Otherwise it could be so late that it only starts after everything was ended.
  tries=0
  until [ -e /tmp/started ] || [ $tries = 500 ]; do sleep 0.02; tries=$((tries + 1)); done
  [ -e /tmp/started ] || echo "round $round: nothing to stop"
  start=$(date +%s%N)
  answer=$(timeout 60 setpriv --reuid 1500 --regid 1500 --clear-groups perl /ask "1 stop {alex}" 2>&1)
  echo "took $((($(date +%s%N) - start) / 1000000))" >> /took
  [ "$answer" = "1 ok" ] || echo "round $round: ${{answer:-no answer}}"
  for look in 1 2 3 4 5; do
    left=$(cat /proc/[0-9]*/status 2>/dev/null | awk '
      /^State:/ {{ state = $2 }} /^Uid:/ && $2 == 70000 && state !~ /[ZX]/ {{ n++; all = all state }} END {{ print n + 0 all }}')
    [ "$left" = 0 ] || {{
      sleep 1; still=$(ps -eo uid,pid,ppid,stat,etimes,args | grep "^ *70000" | tr '\n' ';')
      echo "round $round: $left left, and a second later: $still"; break; }}
  done
  # Whatever this is about, the next round starts with nothing left.
  tries=0
  while [ $tries -lt 300 ] && grep -q "^Uid:.70000" /proc/[0-9]*/status 2>/dev/null; do
    setpriv --reuid 70000 --regid 70000 --clear-groups perl -e 'kill 9, -1'; tries=$((tries + 1))
  done
done
echo "ended""#
        ),
    );
    let said = computer.root("timeout 280 sh /rounds");
    let longest = computer.root("cut -d' ' -f2 /took | sort -n | tail -1");
    println!("the longest stop took {} ms", longest.trim());
    let mut lines: Vec<_> = said.lines().map(str::to_owned).collect();
    assert_eq!(lines.pop().as_deref(), Some("ended"), "{said}");
    lines
}

/// If the process that sends the signal had the account's number like any other program in there,
/// these would end it.
#[test]
fn a_sandbox_cant_end_what_ends_it() {
    assert_eq!(fight("while (1) { kill 9, -1 }", 30), NOTHING);
    // Several, which leave each other alone and hit whatever starts next.
    let several = "sub newest { open(my $file, '<', '/proc/loadavg'); (split ' ', <$file>)[4] }
         for (1..7) { fork or last }
         select(undef, undef, undef, 0.03);
         my $first = newest() + 1;
         while (1) {
             my $last = newest() + 4;
             for my $one (($last - 8 > $first ? $last - 8 : $first)..$last) {
                 setpriority(0, $one, 19); kill 9, $one;
             }
         }";
    assert_eq!(fight(several, 30), NOTHING);
}

#[test]
fn a_sandbox_cant_halt_what_ends_it() {
    assert_eq!(fight("while (1) { kill 'STOP', -1 }", 10), NOTHING);
}

/// Nothing else runs in the account, so a list of processes can miss it.
#[test]
fn a_program_that_always_replaces_itself_ends() {
    assert_eq!(fight("while (1) { exit if fork }", 60), NOTHING);
}

/// Held right before it sends the signal, when it has the account's number.
#[test]
fn a_sandbox_cant_reach_what_ends_it() {
    let computer = Computer::new(&[]);
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    let hold = "strace -qq -o /dev/null -e trace=kill -e inject=kill:delay_enter=20s";
    computer.start(0, &format!("exec {hold} /accounts end {alex}"));
    wait_for_programs(&computer, "99999", " 1 99999\n");
    let held = computer.root("pgrep -xf '/accounts end .*'");
    let users = computer.root(&format!("grep ^Uid: /proc/{}/status", held.trim()));
    assert_eq!(users, "Uid:\t99999\t70000\t99999\t70000\n");
    // Linux decides about reading these the same way as about attaching to it.
    let look = |process: &str| {
        let script = format!(
            "cd /proc/{process} && for one in environ maps exe fd/0; do
                 head -c 1 $one > /dev/null 2>&1; [ $? = 0 ] && echo $one; done; echo looked"
        );
        computer.run(70000, &script)
    };
    assert_eq!(look(held.trim()), "looked\n");
    for signal in ["KILL", "STOP"] {
        let said = computer.run(70000, &format!("kill -{signal} {} 2>&1", held.trim()));
        assert!(said.contains("not permitted"), "{said}");
    }
    computer.root("pkill -9 -f '/accounts end'");
    assert_eq!(computer.ask(&format!("1 stop {alex}")), "1 ok\n");
    computer.start(70000, "exec sleep 600");
    wait_for_programs(&computer, "70000", " 1 70000\n");
    // It can look into its own programs, so the above says something.
    let own = look(computer.root("pgrep -xf 'sleep 600'").trim());
    assert!(own.contains("environ\nmaps\n"), "{own}");
}

/// What ends one sandbox can end what ends another one, so that has to start again.
#[test]
fn sandboxes_can_stop_at_the_same_time() {
    let computer = Computer::new(&[]);
    for number in 1..=5 {
        let made = computer.ask(&format!("1 make {}", sandbox(number)));
        assert_eq!(made, "1 ok\n");
    }
    let all = "for round in $(seq 40); do for one in 1 2 3 4 5; do
             perl /ask \"1 stop 0b1c2d3e-4f50-4a6b-8c7d-9e8f0000000$one\" & done; wait; done";
    assert_eq!(computer.run(WORKER, all), "1 ok\n".repeat(200));
}

/// The real program, in ways that would let its signal reach others.
#[test]
fn the_signal_is_never_sent_with_other_rights() {
    let computer = Computer::new(&[]);
    let alex = sandbox(1);
    assert_eq!(computer.ask(&format!("1 make {alex}")), "1 ok\n");
    computer.start(70000, "exec sleep 600");
    computer.start(RILEY, "exec sleep 600");
    let all = " 1 1501\n 1 70000\n";
    wait_for_programs(&computer, "1501|7000.", all);
    let end = |before: &str, id: &str, reason: &str| {
        let said = computer.root(&format!("{before} /accounts end {id} 2>&1; echo code $?"));
        assert!(said.contains(reason) && said.contains("code 1"), "{said}");
        assert_eq!(programs(&computer, "1501|7000."), all, "{said}");
    };
    // Linux then leaves root's capabilities to whoever becomes somebody else.
    end(
        "setpriv --securebits +no_setuid_fixup",
        &alex,
        "still has capabilities",
    );
    end("", &sandbox(2), "no record of this sandbox");
    end("", "70000", "isn't the ID of a sandbox");
    end(
        &format!("setpriv --reuid {RILEY} --clear-groups"),
        &alex,
        "only root can open",
    );
    end(
        "setpriv --bounding-set -setuid",
        &alex,
        "Can't become the sandbox's account",
    );
    let record = format!("/var/lib/swarm-accounts/{alex}");
    computer.root(&format!(
        "cp {record} /record; sed -i s/70000/{RILEY}/ {record}"
    ));
    end("", &alex, "is damaged");
    computer.root(&format!("cp /record {record}"));
    assert_eq!(
        computer.root(&format!("/accounts end {alex}; echo code $?")),
        "code 0\n"
    );
    wait_for_programs(&computer, "1501|7000.", " 1 1501\n");
}

/// Both kinds: another file system, and a part of one that is mounted at a second place.
#[test]
fn deleting_stops_at_what_is_mounted() {
    let below = "/srv/70050/workspace/a/b";
    let part = format!("--volume={below}/part");
    let disk = format!("--tmpfs={below}/disk");
    let computer = Computer::new(&[&part, &disk, "--tmpfs=/srv/70050/top"]);
    let alex = sandbox(1);
    assert_eq!(computer.ask("1 list"), "1 ok\nend\n");
    let record = format!("/var/lib/swarm-accounts/{alex}");
    computer.root(&format!(
        "echo 70050 ready /srv > {record}
         echo kept | tee {below}/disk/file {below}/part/file /srv/70050/top/file /srv/70050/file
         head -c 5000000 /dev/zero | tee {below}/disk/large {below}/part/large > /srv/70050/top/large"
    ));
    let (used, is_all) = measured(&computer);
    assert!(used < 100_000 && is_all, "{used}");
    computer.refuses(&format!("1 delete {alex}"), "mounted at /srv/70050/");
    let kept = format!("cat {below}/*/file /srv/70050/top/file /srv/70050/file {record}");
    assert_eq!(
        computer.root(&kept),
        "kept\nkept\nkept\nkept\n70050 ready /srv\n"
    );
}

/// A power cut, or an administrator who ends the program, can come at any moment. So this ends it at
/// each of its calls to Linux that change something, one after the other.
#[test]
fn it_can_be_interrupted_anywhere() {
    let computer = Computer::new(&[]);
    let alex = sandbox(1);
    computer.write(
        "/interrupt",
        &format!(
            r#"
export LC_ALL=C
nothing=$(cat /nothing)
asks() {{ setpriv --reuid 1500 --regid 1500 --clear-groups perl /ask "1 $1 {alex}"; }}
fails() {{ echo "$what at $call $at: $*"; exit 1; }}
interrupted() {{
  strace="strace -qq -o /dev/null -e trace=$call -e inject=$call:signal=KILL:when=$at"
  echo "$strace /accounts" > /program
  answer=$(asks $1); echo /accounts > /program
}}
count=0
asks make > /dev/null; asks delete > /dev/null
for what in make delete; do
  for call in fsync ?rename,?renameat,?renameat2 ?mkdir,?mkdirat fchown ?fchmod ?unlink,?unlinkat \
      ?clone,?clone3,?vfork,?fork wait4; do
    at=1
    while :; do
      [ $at -lt 200 ] || fails "never ends"
      if [ $what = delete ]; then
        [ "$(asks make)" = "1 ok" ] || fails "can't make it"
        own=$(ls -d /var/lib/swarm-sandboxes/7*)
        mkdir -p $own/home/a/b/c/d; echo x > $own/home/a/b/c/file
      fi
      interrupted $what
      if [ "$answer" != "1 ok" ]; then
        [ -z "$answer" ] || fails "$answer"
        count=$((count + 1))
        # Nothing of it is there without a record.
        if ! ls /var/lib/swarm-accounts/{alex} > /dev/null 2>&1; then
          found=$(getent passwd | grep swarm-7; ls /var/lib/swarm-sandboxes 2>/dev/null)
          [ -z "$found" ] || fails "no record, but $found"
        fi
      fi
      [ "$(asks delete)" = "1 ok" ] || fails "can't delete: $(asks delete)"
      mkdir -p /var/lib/swarm-sandboxes; chmod 711 /var/lib/swarm-sandboxes
      rm -f /var/lib/swarm-accounts/next.new # The next sandbox replaces it.
      left=$({LEFT})
      [ "$left" = "$nothing" ] || fails "left: $left"
      [ "$answer" = "1 ok" ] && break
      at=$((at + 1))
    done
  done
done
echo "interrupted $count times""#
        ),
    );
    computer.write("/nothing", NOTHING_LEFT.trim_end());
    let done = computer.root("timeout 280 sh /interrupt 2>&1");
    println!("{done}");
    let count = done.trim().strip_prefix("interrupted ");
    let count = count.and_then(|text| text.strip_suffix(" times")?.parse::<u32>().ok());
    assert!(count.is_some_and(|count| count > 40), "{done}");
}
