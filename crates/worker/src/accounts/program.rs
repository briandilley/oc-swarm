//! Asks the small program with root rights that makes accounts, see `crates/accounts/README.md`. Each
//! request has a connection of its own. Numbers and paths in its answers end up in names of files, so
//! nothing that looks unusual gets through.

use std::{
    collections::{HashMap, HashSet},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    pin::pin,
    time::Duration,
};

use anyhow::{Context, anyhow, bail, ensure};
use swarm_protocol::v1::Limits;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};
use uuid::Uuid;

use super::system::{NO_ANSWER, NOT_ALLOWED, TURNED_OFF, nobody_there};
use crate::backend::{Failure, System};

/// Of the requests and answers. The program says the same one.
const VERSION: u32 = 1;
/// That program gives none twice, and none outside of these.
const NUMBERS: std::ops::RangeInclusive<u32> = 70_000..=99_998;
/// For what only looks. Shorter than what the worker gives each backend to say how it is.
pub const LONGEST_LOOK: Duration = Duration::from_secs(4);
/// How long checking the computer may take. The program itself gives up after about 30 seconds.
const LONGEST_CHECK: Duration = Duration::from_secs(60);
/// Longer than the program's own limit for one request, which is 10 minutes.
const LONGEST_REQUEST: Duration = Duration::from_secs(610);
/// Longer than sending the files and what systemd may take together.
const LONGEST_START: Duration = Duration::from_secs(120);
const LARGEST_ANSWER: u64 = 1 << 20;
const LONGEST_LINE: usize = 4096;
const LONGEST_FOLDER: usize = 200;

const TOO_SLOW: &str = "The program that makes accounts for sandboxes takes too long on this host.";

#[derive(Clone)]
pub struct Program {
    socket: PathBuf,
    system: System,
}

/// A sandbox's account.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub stage: Stage,
    pub number: u32,
    /// Has `home`, `workspace` and `programs` in it.
    pub folder: String,
    /// Somebody's containers may use this number by now.
    pub is_shared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// Nothing ever ran in it.
    Making,
    /// Complete. Says nothing about what runs.
    Ready,
    /// Some of its files may be gone.
    Deleting,
}

/// What a sandbox may use while it runs.
pub struct Size {
    pub memory_mb: u32,
    pub processes: u32,
    /// Of one processor.
    pub percent: u32,
}

/// What the program says about this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    /// What all sandboxes may use together.
    pub most: Limits,
    /// What an administrator should know about the accounts.
    pub used_up: Option<String>,
    /// Why sandboxes can't run here, if so.
    pub problem: Option<String>,
    /// The same for agents, or empty if they can. Missing where they never can.
    pub agents_problem: Option<String>,
}

impl Program {
    pub fn at(socket: &Path) -> Self {
        Self {
            socket: socket.into(),
            system: System::HOST,
        }
    }

    /// Whether sandboxes and agents could be made and started now. An older program on a Mac doesn't know that
    /// request, and refuses it. So neither can.
    pub async fn check(&self) -> Result<Checked, Failure> {
        let is_mac = self.system == System::MacOs;
        let request = if is_mac { "check each" } else { "check" };
        let lines = self.ask(request, LONGEST_CHECK).await?;
        let (problem, agents_problem) = if is_mac {
            let sandboxes = problem_of(&lines, "sandboxes")?;
            let agents = problem_of(&lines, "agents")?;
            (sandboxes, Some(agents.unwrap_or_default()))
        } else {
            (None, None)
        };
        Ok(Checked {
            most: limits(&lines)?,
            used_up: used_up(&lines)?,
            problem,
            agents_problem,
        })
    }

    pub async fn list(&self) -> Result<HashMap<String, Account>, Failure> {
        let lines = self.ask("list", LONGEST_LOOK).await?;
        Ok(accounts(&lines)?)
    }

    /// Accounts on a Mac can't be deleted. So the program there asks whom it is for, and only gives an account
    /// to its own person again, and never one of a sandbox to a daemon. It also remembers that for `start`.
    pub async fn make(&self, id: &str, owner: &str, daemon: bool) -> Result<(), Failure> {
        let kind = if daemon { " agent" } else { "" };
        let request = match self.system {
            System::Linux => format!("make {}", valid(id)?),
            System::MacOs => format!("make {} {}{kind}", valid(id)?, valid(owner)?),
        };
        self.ask(&request, LONGEST_REQUEST).await.map(drop)
    }

    /// Returns once nothing runs in the account any more.
    pub async fn stop(&self, id: &str) -> Result<(), Failure> {
        self.change("stop", id).await
    }

    pub async fn delete(&self, id: &str) -> Result<(), Failure> {
        self.change("delete", id).await
    }

    /// How many bytes the files of each sandbox take. Can take minutes.
    pub async fn measure(&self) -> Result<HashMap<String, u64>, Failure> {
        let lines = self.ask("measure", LONGEST_REQUEST).await?;
        Ok(sizes(&lines)?)
    }

    /// Runs the first of these files in the account. The connection is its input and output, and
    /// everything in the account ends with it.
    pub async fn start(
        &self,
        id: &str,
        size: &Size,
        files: &[Vec<u8>; 3],
    ) -> Result<UnixStream, Failure> {
        let Size {
            memory_mb,
            processes,
            percent,
        } = size;
        let lengths = files.each_ref().map(|file| file.len().to_string());
        let line = format!(
            "{VERSION} start {} {memory_mb} {processes} {percent} {}\n",
            valid(id)?,
            lengths.join(" ")
        );
        let mut stream = self.connect().await?;
        let first = {
            let (mut from, mut to) = stream.split();
            let send = async {
                to.write_all(line.as_bytes()).await?;
                for file in files {
                    to.write_all(file).await?;
                }
                io::Result::Ok(())
            };
            let talk = async {
                let (mut send, mut answer) = (pin!(send), pin!(first_line(&mut from)));
                // It may refuse before it has read everything. Then sending fails, but there is an
                // answer that says why.
                tokio::select! {
                    first = &mut answer => first,
                    _ = &mut send => answer.await,
                }
            };
            timeout(LONGEST_START, talk).await.map_err(|_| too_slow())?
        };
        answer(&first?)?;
        Ok(stream)
    }

    async fn change(&self, what: &str, id: &str) -> Result<(), Failure> {
        let request = format!("{what} {}", valid(id)?);
        self.ask(&request, LONGEST_REQUEST).await.map(drop)
    }

    /// Returns what follows the first line of the answer.
    async fn ask(&self, request: &str, longest: Duration) -> Result<String, Failure> {
        let talk = async {
            let mut stream = self.connect().await?;
            // If this fails, there may be an answer that says why.
            let _ = stream
                .write_all(format!("{VERSION} {request}\n").as_bytes())
                .await;
            let mut said = Vec::new();
            let mut limited = stream.take(LARGEST_ANSWER);
            match limited.read_to_end(&mut said).await {
                Ok(_) => {}
                // It didn't read everything, but answered.
                Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                Err(error) => return Err(error.into()),
            }
            let said = String::from_utf8(said).context("the answer about accounts isn't text")?;
            answer(&said).map(str::to_owned)
        };
        timeout(longest, talk).await.map_err(|_| too_slow())?
    }

    async fn connect(&self) -> Result<UnixStream, Failure> {
        UnixStream::connect(&self.socket).await.map_err(|error| {
            let problem = match error.kind() {
                ErrorKind::NotFound => nobody_there(),
                ErrorKind::ConnectionRefused => TURNED_OFF,
                ErrorKind::PermissionDenied => NOT_ALLOWED,
                _ => return Failure::Unexpected(error.into()),
            };
            Failure::Explained(problem.into())
        })
    }
}

pub fn too_slow() -> Failure {
    Failure::Explained(TOO_SLOW.into())
}

/// The program knows IDs only in this form.
fn valid(id: &str) -> anyhow::Result<&str> {
    let is_valid = Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id);
    ensure!(is_valid, "a sandbox or its owner has an unusable ID");
    Ok(id)
}

/// Takes one byte at a time, because whatever follows belongs to the sandbox.
async fn first_line(from: &mut (impl AsyncRead + Unpin)) -> Result<String, Failure> {
    let mut line = Vec::new();
    loop {
        match from.read_u8().await {
            Ok(b'\n') => break,
            Ok(byte) if line.len() < LONGEST_LINE => line.push(byte),
            Ok(_) => return Err(anyhow!("the answer about accounts is too long").into()),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
                ) =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(String::from_utf8(line).context("the answer about accounts isn't text")?)
}

/// What follows the first line, if that says that it worked.
fn answer(said: &str) -> Result<&str, Failure> {
    let explained = |problem: String| Err(Failure::Explained(problem));
    let (first, rest) = said.split_once('\n').unwrap_or((said, ""));
    if first.is_empty() {
        return explained(NO_ANSWER.into());
    }
    let (version, words) = first.split_once(' ').unwrap_or((first, ""));
    let version: u32 = version
        .parse()
        .context("an unusable answer about accounts")?;
    if version != VERSION {
        let which = if version < VERSION { "older" } else { "newer" };
        return explained(format!(
            "The program that makes accounts for sandboxes is {which} than this host's worker. \
             Install the one that came with the worker."
        ));
    }
    match words.split_once(' ').unwrap_or((words, "")) {
        ("ok", "") => Ok(rest),
        ("problem", problem) => {
            explained(problem.chars().filter(|one| !one.is_control()).collect())
        }
        _ => Err(anyhow!("an unusable answer about accounts").into()),
    }
}

/// The lines before the last one. Without that, sandboxes would seem to be gone.
fn complete(lines: &str) -> anyhow::Result<impl Iterator<Item = &str>> {
    let lines = lines.strip_suffix("end\n");
    let lines = lines.filter(|lines| lines.is_empty() || lines.ends_with('\n'));
    Ok(lines
        .context("an answer about accounts was cut off")?
        .lines())
}

/// Lines such as `ID ready folder=/var/lib/swarm-sandboxes/70001`, with more words after that.
fn accounts(lines: &str) -> anyhow::Result<HashMap<String, Account>> {
    let (mut all, mut numbers) = (HashMap::new(), HashSet::new());
    for line in complete(lines)? {
        let account = account(line);
        let (id, account) = account.with_context(|| format!("an unusable account: {line:?}"))?;
        let is_new = numbers.insert(account.number) && all.insert(id, account).is_none();
        ensure!(is_new, "two accounts are the same: {line:?}");
    }
    Ok(all)
}

fn account(line: &str) -> anyhow::Result<(String, Account)> {
    let mut words = line.split(' ');
    let id = valid(words.next().unwrap_or_default())?.to_owned();
    let stage = match words.next() {
        Some("making") => Stage::Making,
        Some("ready") => Stage::Ready,
        Some("deleting") => Stage::Deleting,
        _ => bail!("an unknown stage"),
    };
    let (mut folder, mut is_shared) = (None, false);
    for word in words {
        match word.split_once('=') {
            Some(("folder", path)) if folder.is_none() => folder = Some(path),
            Some(("folder", _)) => bail!("two folders"),
            _ => is_shared |= word == "number-shared",
        }
    }
    let folder = folder.context("no folder")?;
    let account = Account {
        stage,
        number: number_of(folder).context("an unusable folder")?,
        folder: folder.into(),
        is_shared,
    };
    Ok((id, account))
}

/// Each folder is named after the number of its account.
fn number_of(folder: &str) -> Option<u32> {
    let is_plain = |name: &str| {
        let fits = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
        !name.is_empty() && !name.starts_with('.') && name.chars().all(fits)
    };
    let mut names = folder.strip_prefix('/')?.split('/');
    let fits = folder.len() <= LONGEST_FOLDER && names.clone().all(is_plain);
    let name = names.next_back().filter(|_| fits)?;
    let number: u32 = name.parse().ok()?;
    (NUMBERS.contains(&number) && number.to_string() == name).then_some(number)
}

/// From lines such as `all-memory 4096`. Nothing if there is no such line.
fn number(lines: &str, name: &str) -> anyhow::Result<Option<u32>> {
    let mut words = complete(lines)?.filter_map(|line| line.split_once(' '));
    let number = words.find(|(first, _)| *first == name);
    let number = number.map(|(_, number)| number.parse()).transpose();
    number.with_context(|| format!("an unusable number of accounts: {name}"))
}

/// From lines such as `agents ok` or `agents problem This doesn't work.` Never yes without such a line.
fn problem_of(lines: &str, kind: &str) -> anyhow::Result<Option<String>> {
    let mut found = complete(lines)?.filter_map(|line| line.split_once(' '));
    let said = found.find(|(first, _)| *first == kind);
    let (_, said) = said.with_context(|| format!("nothing says whether {kind} can run"))?;
    match said.split_once(' ').unwrap_or((said, "")) {
        ("ok", "") => Ok(None),
        ("problem", why) if !why.trim().is_empty() => {
            Ok(Some(why.chars().filter(|one| !one.is_control()).collect()))
        }
        _ => bail!("an unusable answer about {kind}: {said:?}"),
    }
}

/// Accounts stay on a Mac, so it can run out of them. This tells an administrator before that.
fn used_up(lines: &str) -> anyhow::Result<Option<String>> {
    let number = |name| number(lines, name);
    let (Some(spent @ 1..), Some(all), Some(most)) = (
        number("spent-accounts")?,
        number("accounts")?,
        number("most-accounts")?,
    ) else {
        return Ok(None);
    };
    let left = match most.saturating_sub(all) {
        0 => "No more can be made".into(),
        1 => "1 more can be made".into(),
        left => format!("{left} more can be made"),
    };
    let are = if spent == 1 { "is" } else { "are" };
    Ok(Some(format!(
        "{spent} of the {most} accounts that this Mac's settings allow {are} used up, and nobody can \
         use {} again. {left}. Something stayed in there that macOS doesn't let anybody delete, such as \
         after somebody ran a Mac app with Apple's App Sandbox. Only a \
         person can remove such accounts, see the guide \"Use a Mac as a host\".",
        if spent == 1 { "it" } else { "them" }
    )))
}

/// Leaves out the lines that this version doesn't know.
fn limits(lines: &str) -> anyhow::Result<Limits> {
    let number = |name: &str| {
        let number = number(lines, name)?;
        number.with_context(|| format!("the limits of accounts have no {name}"))
    };
    let percent = number("all-processors")?;
    Ok(Limits {
        sandboxes: Some(number("most-accounts")?),
        cpu_millis: Some(percent.saturating_mul(10)),
        memory_mb: Some(number("all-memory")?),
        ..Default::default()
    })
}

/// Lines such as `ID 4096`.
fn sizes(lines: &str) -> anyhow::Result<HashMap<String, u64>> {
    let size = |line: &str| {
        let (id, bytes) = line.split_once(' ')?;
        Some((valid(id).ok()?.to_owned(), bytes.parse().ok()?))
    };
    let sizes = complete(lines)?.map(|line| {
        size(line).with_context(|| format!("an unusable size of an account: {line:?}"))
    });
    sizes.collect()
}

#[cfg(test)]
mod tests {
    use tokio::{net::UnixListener, task::JoinHandle};

    use super::*;

    const ONE: &str = "0b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";
    const TWO: &str = "1b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";

    #[test]
    fn only_takes_accounts_that_can_be_real() {
        let good = format!(
            "{ONE} ready folder=/var/lib/swarm-sandboxes/70000 number-shared\n\
             {TWO} deleting later=1 folder=/srv/a/99998 unknown\nend\n"
        );
        let all = accounts(&good).unwrap();
        assert_eq!(all.len(), 2);
        let expected = Account {
            stage: Stage::Ready,
            number: 70_000,
            folder: "/var/lib/swarm-sandboxes/70000".into(),
            is_shared: true,
        };
        assert_eq!(all[ONE], expected);
        let two = &all[TWO];
        assert_eq!(
            (two.stage, two.number, two.is_shared),
            (Stage::Deleting, 99_998, false)
        );
        assert_eq!(accounts("end\n").unwrap().len(), 0);

        // Cut off anywhere, it says nothing instead of too little.
        for length in 0..good.len() {
            assert!(accounts(&good[..length]).is_err(), "{length}");
        }
        for (from, to) in [
            (ONE, TWO),
            (ONE, "../../etc"),
            (ONE, "0B1C2D3E-4F50-4A6B-8C7D-9E8F70615243"),
            (" ready ", " new "),
            (" ready ", "  ready "),
            ("sandboxes/70000", "sandboxes/99998"),
            ("sandboxes/70000", "sandboxes/0"),
            ("sandboxes/70000", "sandboxes/1000"),
            ("sandboxes/70000", "sandboxes/99999"),
            ("sandboxes/70000", "sandboxes/070000"),
            ("sandboxes/70000", "sandboxes/70000/"),
            ("sandboxes/70000", "sandboxes/../70000"),
            ("/var/lib", "var/lib"),
            ("/var/lib", "/var/%2f"),
            ("folder=/var", "place=/var"),
            ("number-shared", "folder=/var/70002"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good);
            assert!(accounts(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_takes_limits_that_are_complete() {
        let good = "most-accounts 20\nall-memory 4096\nall-processes 4000\nall-processors 250\n\
                    later x\nend\n";
        let expected = Limits {
            sandboxes: Some(20),
            cpu_millis: Some(2500),
            memory_mb: Some(4096),
            ..Default::default()
        };
        assert_eq!(limits(good).unwrap(), expected);
        for length in 0..good.len() {
            assert!(limits(&good[..length]).is_err(), "{length}");
        }
        for (from, to) in [("20", "-1"), ("all-memory ", "memory "), ("4096", "")] {
            assert!(limits(&good.replacen(from, to, 1)).is_err(), "{from}");
        }
    }

    #[tokio::test]
    async fn a_mac_answers_for_sandboxes_and_agents_apart() {
        const LIMITS: &str =
            "most-accounts 5\nall-memory 4096\nall-processes 4000\nall-processors 200\n";
        let ask = async |system, says: String| {
            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("socket");
            let listener = UnixListener::bind(&socket).unwrap();
            let heard = tokio::spawn(async move {
                let (mut worker, _) = listener.accept().await.unwrap();
                let mut said = vec![0; 100];
                let length = worker.read(&mut said).await.unwrap();
                worker.write_all(says.as_bytes()).await.unwrap();
                String::from_utf8(said[..length].into()).unwrap()
            });
            let answer = Program { socket, system }.check().await;
            let answer = answer.map(|one| (one.problem, one.agents_problem));
            (heard.await.unwrap(), answer)
        };
        let some = |text: &str| Some(text.to_owned());
        for (lines, expected) in [
            ("sandboxes ok\nagents ok\n", (None, some(""))),
            (
                "sandboxes problem Not yet.\nagents ok\n",
                (some("Not yet."), some("")),
            ),
            (
                "sandboxes ok\nagents problem Not yet.\n",
                (None, some("Not yet.")),
            ),
            // As the program said before it could do either.
            (
                "sandboxes problem Not yet.\nagents problem Not yet.\n",
                (some("Not yet."), some("Not yet.")),
            ),
        ] {
            let (heard, answer) = ask(System::MacOs, format!("1 ok\n{LIMITS}{lines}end\n")).await;
            assert_eq!(heard, "1 check each\n");
            assert_eq!(answer.unwrap(), expected, "{lines}");
        }
        // What isn't said clearly is never a yes.
        for lines in [
            "",
            "sandboxes ok\n",
            "agents ok\n",
            "sandboxes ok\nagents\n",
            "sandboxes ok\nagents okay\n",
            "sandboxes ok\nagents ok then\n",
            "sandboxes ok\nagents problem\n",
            "sandboxes problem \nagents ok\n",
        ] {
            let (_, answer) = ask(System::MacOs, format!("1 ok\n{LIMITS}{lines}end\n")).await;
            assert!(matches!(answer, Err(Failure::Unexpected(_))), "{lines}");
        }
        let older = "1 problem The program for accounts doesn't know this request.\n";
        let (_, answer) = ask(System::MacOs, older.into()).await;
        assert!(matches!(answer, Err(Failure::Explained(_))));

        let (heard, answer) = ask(System::Linux, format!("1 ok\n{LIMITS}end\n")).await;
        assert_eq!((&*heard, answer.unwrap()), ("1 check\n", (None, None)));
    }

    #[test]
    fn says_how_many_accounts_are_used_up() {
        let of = |all: u32, spent: u32| {
            let lines = format!("most-accounts 5\naccounts {all}\nspent-accounts {spent}\nend\n");
            used_up(&lines).unwrap()
        };
        assert_eq!(used_up("most-accounts 5\nend\n").unwrap(), None);
        assert_eq!(of(4, 0), None);
        for (all, spent, says) in [
            (
                2,
                1,
                ["1 of the 5 accounts", "is used up", "3 more can be made"],
            ),
            (
                4,
                3,
                ["3 of the 5 accounts", "are used up", "1 more can be made"],
            ),
            (
                5,
                2,
                ["2 of the 5 accounts", "are used up", "No more can be made"],
            ),
            (
                7,
                2,
                ["2 of the 5 accounts", "are used up", "No more can be made"],
            ),
        ] {
            let said = of(all, spent).unwrap();
            for part in says {
                assert!(said.contains(part), "{said}");
            }
        }
        assert!(used_up("most-accounts 5\naccounts x\nspent-accounts 1\nend\n").is_err());
    }

    #[test]
    fn only_takes_sizes_that_are_complete() {
        let all = sizes(&format!("{ONE} 0\n{TWO} 4096\nend\n")).unwrap();
        assert_eq!(all, HashMap::from([(ONE.into(), 0), (TWO.into(), 4096)]));
        for bad in [
            "",
            "end",
            &format!("{ONE} 0\n"),
            &format!("{ONE} 0end\n"),
            &format!("{ONE} -1\nend\n"),
            &format!("{ONE}\nend\n"),
            "../etc 1\nend\n",
        ] {
            assert!(sizes(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn says_which_side_does_not_fit() {
        let problem = |said: &str| answer(said).unwrap_err().describe();
        assert_eq!(answer("1 ok\nmore\n").unwrap(), "more\n");
        assert!(problem("0 ok\n").contains("older than this host's worker"));
        assert!(problem("2 problem Too new\n").contains("newer than this host's worker"));
        assert_eq!(problem("1 problem It \x1b[2Jfails.\n"), "It [2Jfails.");
        assert_eq!(problem(""), NO_ANSWER);
        for damaged in ["ok\n", "1\n", "1 okay\n", "1 ok then\n", "hello there\n"] {
            let refused = answer(damaged);
            assert!(matches!(refused, Err(Failure::Unexpected(_))), "{damaged}");
        }
    }

    /// Answers one request, once it has read this many bytes.
    fn program(reads: usize, says: &'static str) -> (tempfile::TempDir, Program, JoinHandle<()>) {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("socket");
        let listener = UnixListener::bind(&socket).unwrap();
        let answers = tokio::spawn(async move {
            let (mut worker, _) = listener.accept().await.unwrap();
            worker.read_exact(&mut vec![0; reads]).await.unwrap();
            worker.write_all(says.as_bytes()).await.unwrap();
        });
        (folder, Program::at(&socket), answers)
    }

    const SMALL: Size = Size {
        memory_mb: 64,
        processes: 10,
        percent: 50,
    };

    #[tokio::test]
    async fn hears_why_it_was_refused_although_sending_failed() {
        let files = [vec![1; 5_000_000], vec![2; 5_000_000], vec![3; 10]];
        for reads in [0, 60, 100_000] {
            let (_folder, program, answers) = program(reads, "1 problem It is full.\n");
            let refused = program.start(ONE, &SMALL, &files).await.unwrap_err();
            assert_eq!(refused.describe(), "It is full.", "{reads}");
            answers.await.unwrap();
        }
        let (_folder, program, _answers) = program(0, "1 problem Only the worker may ask.\n");
        let refused = program.list().await.unwrap_err();
        assert_eq!(refused.describe(), "Only the worker may ask.");
    }

    #[tokio::test]
    async fn what_follows_the_answer_belongs_to_the_sandbox() {
        let line = format!("1 start {ONE} 64 10 50 1 1 1\n");
        let (_folder, program, _answers) = program(line.len() + 3, "1 ok\n1 ok\nhello");
        let files = [vec![1], vec![2], vec![3]];
        let mut stream = program.start(ONE, &SMALL, &files).await.unwrap();
        let mut rest = String::new();
        stream.read_to_string(&mut rest).await.unwrap();
        assert_eq!(rest, "1 ok\nhello");
    }

    #[tokio::test]
    async fn a_mac_also_hears_whose_sandbox_it_is() {
        for (system, daemon, line) in [
            (System::Linux, false, format!("1 make {ONE}\n")),
            (System::MacOs, false, format!("1 make {ONE} {TWO}\n")),
            (System::MacOs, true, format!("1 make {ONE} {TWO} agent\n")),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("socket");
            let listener = UnixListener::bind(&socket).unwrap();
            let heard = tokio::spawn(async move {
                let (mut worker, _) = listener.accept().await.unwrap();
                let mut said = vec![0; 200];
                let length = worker.read(&mut said).await.unwrap();
                worker.write_all(b"1 ok\n").await.unwrap();
                String::from_utf8(said[..length].into()).unwrap()
            });
            let program = Program { socket, system };
            program.make(ONE, TWO, daemon).await.unwrap();
            assert_eq!(heard.await.unwrap(), line);
        }
        let mac = Program {
            socket: "/nowhere".into(),
            system: System::MacOs,
        };
        for owner in ["", "riley", &format!("{TWO} x"), &TWO.to_uppercase()] {
            let refused = mac.make(ONE, owner, false).await;
            assert!(matches!(refused, Err(Failure::Unexpected(_))), "{owner}");
        }
    }

    #[tokio::test]
    async fn never_asks_about_something_else() {
        let nowhere = Program::at(Path::new("/nowhere"));
        for id in [
            "",
            "../etc",
            "a\nb",
            &format!("{ONE} x"),
            &ONE.to_uppercase(),
        ] {
            let refused = nowhere.delete(id).await;
            assert!(matches!(refused, Err(Failure::Unexpected(_))), "{id}");
            let refused = nowhere.start(id, &SMALL, &Default::default()).await;
            assert!(matches!(refused, Err(Failure::Unexpected(_))), "{id}");
        }
        let missing = nowhere.delete(ONE).await.unwrap_err().describe();
        assert_eq!(missing, nobody_there());
    }
}
