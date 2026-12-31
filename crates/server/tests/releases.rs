//! `release`, `update` and `version` at the top of the repository, against a repository on this disk.
//! GitHub is a stand-in, because nothing here may publish anything.

use std::{
    cell::Cell,
    fs,
    io::{ErrorKind, Read, Write},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// The owner's copy in `work`, what is at GitHub in `origin.git`, what each run gets in `run-1` and so on, and copies of
/// other people.
struct Project {
    folder: TempDir,
    /// Where the files of releases are, for whoever has no login.
    downloads: String,
    runs: Cell<usize>,
    commits: Cell<u64>,
    /// The second of each commit. The real clock would make tests pass or fail by chance.
    dates: Box<dyn Fn(u64) -> u64>,
}

struct Ended {
    worked: bool,
    text: String,
}

/// What `./release plan` tells the jobs after it.
struct Plan {
    /// The copy of this run.
    copy: String,
    version: String,
    check: bool,
    text: String,
}

/// Each release is a file, whose first line says whether everybody can see it. What is attached is in a folder beside it.
const GH: &str = r#"
echo "$*" >> "$GITHUB/asked"
seen() { for one in "$GITHUB"/v*; do [ ! -f "$one" ] || [ "$(head -n 1 "$one")" != "$1" ] || echo "${one##*/}"; done; }
case "$*" in
  'api --paginate repos/{owner}/{repo}/releases?per_page=100 --jq .[] | select(.draft | not) | .tag_name') seen out ;;
  'api --paginate repos/{owner}/{repo}/releases?per_page=100 --jq .[] | select(.draft and .tag_name == '*)
    for one in $(seen draft); do case "$*" in *"\"$one\""*) echo "$one" ;; esac; done ;;
  'api -X DELETE repos/{owner}/{repo}/releases/'*) [ "$(head -n 1 "$GITHUB/${4##*/}")" = draft ] && rm -r "$GITHUB/${4##*/}" "$GITHUB/files-${4##*/}" ;;
  'api --paginate repos/{owner}/{repo}/actions/runs?head_sha='*) [ ! -f "$GITHUB/passed" ] || echo 5 ;;
  'api --paginate repos/{owner}/{repo}/actions/runs/5/jobs?'*) cat "$GITHUB/passed" ;;
  'issue list '*) printf '7 CLOSED Show the \\n "size"\n8 OPEN Share a machine\n9 CLOSED Not in any commit\n10 CLOSED Ask @riley for <b>*it*</b>\n' ;;
  'release create '*' --draft '*)
    file=$GITHUB/$3 all=$*
    # GitHub says so if a copy has a tag that isn't there.
    ! git rev-parse -q --verify "refs/tags/$3" >/dev/null || git ls-remote --exit-code -q origin "refs/tags/$3" >/dev/null || exit 1
    [ ! -e "$file" ] || { echo "There is one already" >&2; exit 1; }
    mkdir -p "$GITHUB/files-$3"
    tag=$3
    while [ "$1" != --notes-file ]; do shift; done
    for one; do [ "$one" = "$2" ] || [ ! -f "$one" ] || cp "$one" "$GITHUB/files-$tag/"; done
    { echo draft; echo "$all"; cat "$2"; } > "$file.new" && mv "$file.new" "$file" ;;
  'release download '*' --dir '*) [ -f "$GITHUB/$3" ] && cp "$GITHUB/files-$3"/* "$5/" ;;
  'release edit '*' --verify-tag --draft=false '*)
    git ls-remote --exit-code -q origin "refs/tags/$3" >/dev/null || exit 1
    { echo out; echo "$*"; sed 1d "$GITHUB/$3"; } > "$GITHUB/$3.new" && mv "$GITHUB/$3.new" "$GITHUB/$3" ;;
  *) echo "Nobody expected gh $*" >&2; exit 1 ;;
esac"#;

impl Project {
    fn new() -> Self {
        Self::with_dates(|commit| commit)
    }

    fn with_dates(dates: impl Fn(u64) -> u64 + 'static) -> Self {
        let project = Self {
            folder: tempfile::tempdir().unwrap(),
            downloads: String::new(),
            runs: Cell::new(0),
            commits: Cell::new(0),
            dates: Box::new(dates),
        };
        for name in [
            "bin",
            "github",
            "work",
            "work/deploy",
            "work/deploy/ready-made",
        ] {
            fs::create_dir(project.path(name)).unwrap();
        }
        let project = Self {
            downloads: serve(project.path("github")),
            ..project
        };
        project.build("first");
        let name = project.path("work/deploy/ready-made/name");
        let script = "#!/bin/sh\nset -eu\n[ -f \"$2\" ]\ngit --version >/dev/null\necho \"$1\" >> \"$GITHUB/named\"\n";
        fs::write(&name, script).unwrap();
        fs::set_permissions(&name, fs::Permissions::from_mode(0o755)).unwrap();
        project.program("gh", GH);
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for name in ["release", "update", "version"] {
            fs::copy(top.join(name), project.path("work").join(name)).unwrap();
        }
        let folder = project.folder.path();
        run(project.git(
            folder,
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        ));
        project.at("work", &["init", "-q", "-b", "main"]);
        project.at("work", &["remote", "add", "origin", "../origin.git"]);
        project.commit("Begin\n\nRefs #7");
        project.at("work", &["switch", "-q", "-c", "develop"]);
        project.at("work", &["push", "-q", "origin", "develop"]);
        project
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.path("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Nothing of the person who runs the tests gets into it, such as their settings of Git.
    fn command(&self, program: &str, folder: &Path) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(folder)
            .env_clear()
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("GITHUB", self.path("github"))
            .env("SWARM_FILES_FROM", &self.downloads)
            .env("STABLE_VERSIONS", "on")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null");
        let date = 1_700_000_000 + (self.dates)(self.commits.get());
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_DATE"), format!("{date} +0000"))
                .env(format!("GIT_{role}_NAME"), "Alex")
                .env(format!("GIT_{role}_EMAIL"), "alex@example.test");
        }
        command
    }

    fn git(&self, folder: &Path, arguments: &[&str]) -> Command {
        let mut command = self.command("git", folder);
        command.args(arguments);
        command
    }

    fn at(&self, copy: &str, arguments: &[&str]) -> String {
        run(self.git(&self.path(copy), arguments))
    }

    fn head(&self, copy: &str) -> String {
        self.at(copy, &["rev-parse", "HEAD"])
    }

    /// Changes this file on the branch that `work` is on, also at GitHub.
    fn change(&self, file: &str, message: &str) -> String {
        let path = self.path("work").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, message).unwrap();
        self.commits.set(self.commits.get() + 1);
        self.at("work", &["add", "-A"]);
        self.at("work", &["commit", "-q", "-m", message]);
        self.at("work", &["push", "-q", "origin", "HEAD"]);
        self.head("work")
    }

    fn commit(&self, message: &str) -> String {
        self.change("file", message)
    }

    /// What `build.yml` leaves for the last job. Each build has other files. Returns their lines.
    fn build(&self, what: &str) -> String {
        let folder = self.path("files");
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let mut lines = String::new();
        let mut add = |part: &str, arch: &str, file: Option<&str>| {
            let contents = format!("{part} {arch} {what}");
            let sum = Sha256::digest(&contents);
            let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
            lines += &format!("download {part} {arch} sha256:{sum} {}\n", contents.len());
            if let Some(system) = file {
                fs::write(folder.join(format!("{system}-{arch}.tar.gz")), contents).unwrap();
            }
        };
        for arch in ["amd64", "arm64"] {
            for part in ["server", "builder", "phones"] {
                add(part, arch, None);
            }
            add("worker", arch, Some("oc-swarm-worker-linux"));
        }
        add("macworker", "arm64", Some("oc-swarm-worker-macos"));
        // Built after everything else.
        for arch in ["amd64", "arm64"] {
            add("program", arch, Some("oc-swarm-linux"));
            add("macprogram", arch, Some("oc-swarm-macos"));
        }
        fs::write(folder.join("oc-swarm-downloads.txt"), &lines).unwrap();
        lines
    }

    /// What the tag of a version says about its downloads, as servers and hosts read it.
    fn lines_in(&self, version: &str) -> String {
        let tag = format!("v{version}");
        let text = self.at("origin.git", &["cat-file", "tag", &tag]);
        let lines = text.lines().filter(|line| line.contains("download "));
        lines.map(|line| format!("{line}\n")).collect()
    }

    /// Takes the release of a version back, as if its run had ended right after the tag.
    fn hide(&self, version: &str) {
        let page = self.path("github").join(format!("v{version}"));
        let text = fs::read_to_string(&page).unwrap();
        fs::write(page, text.replacen("out", "draft", 1)).unwrap();
    }

    /// Goes on with this branch in `work`.
    fn on(&self, branch: &str) {
        self.at("work", &["switch", "-q", branch]);
    }

    /// As GitHub's button does, with a commit of its own.
    fn merge(&self, from: &str, to: &str) -> String {
        self.on(to);
        self.commits.set(self.commits.get() + 1);
        self.at("work", &["merge", "-q", "--no-ff", "-m", "Merge", from]);
        self.at("work", &["push", "-q", "origin", to]);
        self.head("work")
    }

    /// Moves main to what develop has.
    fn forward(&self) {
        self.at("work", &["push", "-q", "origin", "develop:main"]);
        self.at("work", &["fetch", "-q", "origin", "main:main"]);
    }

    /// The first job of a run for that commit, in a copy that knows what GitHub has now.
    fn try_plan(&self, branch: &str, commit: &str) -> (String, Ended) {
        self.runs.set(self.runs.get() + 1);
        let copy = format!("run-{}", self.runs.get());
        self.clone(&copy, &[]);
        self.at(&copy, &["checkout", "-q", "--detach", commit]);
        let mut command = self.command("./release", &self.path(&copy));
        command.args(["plan", branch]);
        (copy, ended(command))
    }

    #[track_caller]
    fn plan(&self, branch: &str, commit: &str) -> Plan {
        let (copy, planned) = self.try_plan(branch, commit);
        assert!(planned.worked, "{}", planned.text);
        let of = |name: &str| {
            let mut lines = planned.text.lines();
            let value = lines.find_map(|line| line.strip_prefix(&format!("{name}=")));
            value.unwrap().to_owned()
        };
        let version = of("version");
        assert_eq!(of("publish"), (!version.is_empty()).to_string());
        assert_eq!(
            of("channel"),
            if branch == "main" { "stable" } else { "beta" }
        );
        Plan {
            check: of("check") == "true",
            text: planned.text.clone(),
            copy,
            version,
        }
    }

    /// The last job of the same run.
    fn publish(&self, plan: &Plan) -> Ended {
        let mut command = self.command("./release", &self.path(&plan.copy));
        command.args(["publish", &plan.version, "../files"]);
        // So that a test can end all of it at once.
        command.process_group(0);
        ended(command)
    }

    /// A whole run for the newest commit of a branch. Says which version came out, if any.
    #[track_caller]
    fn push(&self, branch: &str) -> String {
        let commit = self.at("origin.git", &["rev-parse", branch]);
        let plan = self.plan(branch, &commit);
        if !plan.version.is_empty() {
            self.publish(&plan).says("is published");
        }
        plan.version
    }

    fn clone(&self, name: &str, options: &[&str]) {
        let origin = format!("file://{}", self.path("origin.git").display());
        let all = [&["clone", "-q"], options, &[origin.as_str(), name]].concat();
        run(self.git(self.folder.path(), &all));
    }

    fn update(&self, copy: &str, arguments: &[&str]) -> Ended {
        let mut command = self.command("./update", &self.path(copy));
        command.args(arguments);
        ended(command)
    }

    fn version(&self, copy: &str) -> String {
        run(self.command("./version", &self.path(copy)))
    }

    /// Fetches the tags first, as only `./update` does otherwise.
    fn version_of(&self, commit: &str) -> String {
        self.at("work", &["fetch", "-q", "--tags", "origin"]);
        let branch = self.at("work", &["symbolic-ref", "--short", "HEAD"]);
        self.at("work", &["checkout", "-q", "--detach", commit]);
        let version = self.version("work");
        self.on(&branch);
        version
    }

    /// All tags and branches at GitHub.
    fn published(&self) -> Vec<String> {
        let all = self.at("origin.git", &["for-each-ref", "--format=%(refname:short)"]);
        all.lines().map(str::to_owned).collect()
    }

    fn page(&self, version: &str) -> String {
        fs::read_to_string(self.path("github").join(format!("v{version}"))).unwrap()
    }
}

/// Answers as GitHub does for the files of releases: with where they are, or that there is nothing.
fn serve(github: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/files", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut asked = [0; 2000];
            let length = connection.read(&mut asked).unwrap_or(0);
            let asked = String::from_utf8_lossy(&asked[..length]).into_owned();
            let tag = asked.split('/').nth(2).unwrap_or_default();
            let page = fs::read_to_string(github.join(tag)).unwrap_or_default();
            let is_out = page.starts_with("out\n") && asked.contains("/oc-swarm-downloads.txt ");
            let status = if github.join("silent").exists() {
                "503 Service Unavailable"
            } else if is_out {
                "302 Found"
            } else {
                "404 Not Found"
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = connection.write_all(answer.as_bytes());
        }
    });
    address
}

#[track_caller]
fn run(command: Command) -> String {
    let ended = ended(command);
    assert!(ended.worked, "{}", ended.text);
    ended.text.trim().to_owned()
}

fn ended(mut command: Command) -> Ended {
    command.stderr(Stdio::piped());
    let mut tries = 0;
    let output = loop {
        match command.output() {
            // Another test may just have started a program while this one was written. Until that runs, it
            // has the file open too.
            Err(error) if error.kind() == ErrorKind::ExecutableFileBusy && tries < 100 => {
                tries += 1;
                sleep(Duration::from_millis(20));
            }
            output => break output.unwrap(),
        }
    };
    Ended {
        worked: output.status.success(),
        text: String::from_utf8([output.stdout, output.stderr].concat()).unwrap(),
    }
}

impl Ended {
    #[track_caller]
    fn refused(&self, why: &str) {
        assert!(!self.worked && self.text.contains(why), "{}", self.text);
    }

    #[track_caller]
    fn says(&self, what: &str) {
        assert!(self.worked && self.text.contains(what), "{}", self.text);
    }
}

#[test]
fn a_version_says_how_far_it_is_from_the_last_one() {
    let project = Project::new();
    let short = || project.at("work", &["rev-parse", "--short=8", "HEAD"]);
    let is = |version: &str| {
        let mut command = project.command("./version", &project.path("work"));
        command.args(["--is", version]);
        ended(command).worked
    };
    assert_eq!(project.version("work"), format!("0.0.0+{}", short()));
    assert_eq!(project.push("develop"), "0.1.0-beta.1");
    assert_eq!(project.version_of("develop"), "0.1.0-beta.1");
    // Not one of ours, because it has no date and no text.
    project.at("work", &["tag", "v9.0.0"]);
    assert_eq!(project.version("work"), "0.1.0-beta.1");
    project.at("work", &["tag", "-d", "v9.0.0"]);
    project.commit("Two\n\nRefs #7");
    let later = format!("0.1.0-beta.1+1.{}", short());
    assert_eq!(project.version("work"), later);
    assert!(is(&later) && !is("0.1.0-beta.1") && !is("0.1.0-beta.2"));
    fs::write(project.path("work/file"), "mine").unwrap();
    assert_eq!(project.version("work"), format!("{later}.changed"));
    assert!(!is(&later));
    project.at("work", &["checkout", "-q", "v0.1.0-beta.1", "--force"]);
    fs::write(project.path("work/file"), "mine").unwrap();
    assert_eq!(project.version("work"), "0.1.0-beta.1+changed");

    // An archive has no Git, and may be in another repository.
    fs::create_dir(project.path("work/archive")).unwrap();
    let copy = project.path("work/archive/version");
    fs::copy(project.path("work/version"), copy).unwrap();
    assert_eq!(project.version("work/archive"), "unknown");
}

/// Otherwise, whoever clones after a change to the guides would build everything.
#[test]
fn newer_guides_alone_are_still_the_same_version() {
    let project = Project::new();
    let ask = |copy: &str, arguments: &[&str]| {
        let mut command = project.command("./version", &project.path(copy));
        command.args(arguments);
        ended(command)
    };
    let commit_of = |copy: &str| ask(copy, &["--commit"]).text.trim().to_owned();
    project.push("develop");
    let released = project.head("work");
    for file in [
        "docs/guide/new.md",
        "site/index.html",
        "crates/README.md",
        ".agents/skills/new/run.sh",
        ".claude/skills/new",
        "skills-lock.json",
        ".gitignore",
    ] {
        project.change(file, "Say it better");
        assert_eq!(project.version_of("develop"), "0.1.0-beta.1", "{file}");
        assert_eq!(commit_of("work"), released);
        assert!(ask("work", &["--is", "0.1.0-beta.1"]).worked);
    }
    project.clone("riley", &["--branch", "develop"]);
    let newer = project.head("riley");
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    // The second is what a host's owner types, with the version of the server.
    riley(&[]).says("newest beta already: 0.1.0-beta.1");
    riley(&["0.1.0-beta.1"]).says("0.1.0-beta.1 already");
    assert_eq!(project.head("riley"), newer);

    // Nobody else has this, not even if it is only a guide.
    let short = project.at("riley", &["rev-parse", "--short=8", "HEAD"]);
    fs::write(project.path("riley/site/index.html"), "mine").unwrap();
    let changed = format!("0.1.0-beta.1+7.{short}.changed");
    assert_eq!(project.version("riley"), changed);
    assert!(!ask("riley", &["--is", "0.1.0-beta.1"]).worked);
    project.at("riley", &["checkout", "-q", "."]);

    // Something that runs comes after the guides, and then more guides.
    let code = project.commit("Two\n\nRefs #7");
    assert!(project.version_of("develop").starts_with("0.1.0-beta.1+8."));
    assert_eq!(commit_of("work"), code);
    assert!(!ask("work", &["--is", "0.1.0-beta.1"]).worked);
    let last = project.change("docs/more.md", "Explain it");
    assert!(project.version_of("develop").starts_with("0.1.0-beta.1+9."));
    assert_eq!(commit_of("work"), last);
}

#[test]
fn each_push_that_changes_code_is_the_next_version() {
    let project = Project::new();
    project.commit("Two\n\nRefs #8");
    // One version for all commits of a push.
    let first = project.commit("Three");
    assert_eq!(project.push("develop"), "0.1.0-beta.1");
    assert_eq!(project.published(), ["develop", "main", "v0.1.0-beta.1"]);
    assert_eq!(project.push("develop"), "");
    for file in [
        "docs/guide/new.md",
        "docs/pictures/new.png",
        "site/index.html",
        "README.md",
        "crates/accounts/README.md",
        ".claude/skills/new",
    ] {
        project.change(file, "Say it better");
        assert_eq!(project.push("develop"), "", "{file}");
    }

    // The check of this one failed, so the next push publishes it too, whatever that one changes.
    let failed = project.change(".github/workflows/build.yml", "Four");
    assert_eq!(project.plan("develop", &failed).version, "0.1.0-beta.2");
    let fixed = project.change("docs/more.md", "Explain it");
    assert_eq!(project.push("develop"), "0.1.0-beta.2");
    let tag = project.at("origin.git", &["rev-parse", "v0.1.0-beta.2^{commit}"]);
    assert_eq!(tag, fixed);

    // main moves to a commit that was a beta, and gets the number that this one was for.
    project.at("work", &["push", "-q", "origin", &format!("{first}:main")]);
    assert_eq!(project.push("main"), "0.1.0");
    assert_eq!(project.version_of(&first), "0.1.0");
    assert_eq!(project.version_of(&fixed), "0.1.0-beta.2");
    project.commit("Five");
    assert_eq!(project.push("develop"), "0.1.1-beta.1");
    project.forward();
    assert_eq!(project.push("main"), "0.1.1");
    assert_eq!(project.version_of("develop"), "0.1.1");
    // Nothing changed for people since then.
    project.change("site/index.html", "Another word");
    project.forward();
    assert_eq!(project.push("main"), "");
}

#[test]
fn a_commit_can_ask_for_a_higher_number() {
    let project = Project::new();
    // Neither of these is a line of its own with a number, and one that starts with nothing else is no code.
    project.commit("Two\n\nNext version: 0.3.0; touch ../bad\nNext version: 1.0\nSay Next version: 4.0.0\nNext version: $(id)");
    assert_eq!(project.push("develop"), "0.1.0-beta.1");
    project.forward();
    assert_eq!(project.push("main"), "0.1.0");

    project.commit("Three\r\n\r\nNext version: 0.20.0\r\nRefs #7");
    project.commit("Four");
    // Someone notices the mistake before it is out.
    project.commit("Five\n\nNext version: 0.2.0");
    project.commit("Six");
    assert_eq!(project.push("develop"), "0.2.0-beta.1");
    project.commit("Seven");
    assert_eq!(project.push("develop"), "0.2.0-beta.2");
    project.forward();
    assert_eq!(project.push("main"), "0.2.0");
    // It counts once.
    project.commit("Eight\n\nNext version: 0.1.9");
    let plan = project.plan("develop", "origin/develop");
    assert_eq!(plan.version, "0.2.1-beta.1");
    assert!(plan.text.contains("0.2.0 is out already"), "{}", plan.text);
}

#[test]
fn a_fix_for_a_stable_version_goes_to_main_and_back() {
    let project = Project::new();
    project.push("develop");
    project.forward();
    assert_eq!(project.push("main"), "0.1.0");
    project.commit("New");
    assert_eq!(project.push("develop"), "0.1.1-beta.1");
    project.clone("alex", &["--branch", "develop"]);
    project.clone("riley", &[]);

    project.on("main");
    let fix = project.change("fix", "Fix it");
    let plan = project.plan("main", &fix);
    assert_eq!(plan.version, "0.1.1");
    assert!(
        plan.text.contains("::warning::main has something"),
        "{}",
        plan.text
    );
    project.publish(&plan).says("is published");
    assert_eq!(project.version_of(&fix), "0.1.1");
    // It has less than what Alex runs, so changing to it would lose something.
    project
        .update("alex", &["stable"])
        .says("keeps 0.1.1-beta.1");
    project
        .update("alex", &["0.1.1"])
        .refused("./update --older 0.1.1");
    project
        .update("riley", &[])
        .says("0.1.1 now. Before, it was 0.1.0.");
    project.update("riley", &["beta"]).says("keeps 0.1.1");

    // That number is taken, also before develop has the fix.
    project.on("develop");
    project.commit("Newer");
    assert_eq!(project.push("develop"), "0.1.2-beta.1");
    let back = project.merge("main", "develop");
    let plan = project.plan("develop", &back);
    assert_eq!(plan.version, "0.1.2-beta.2");
    assert!(!plan.text.contains("::warning::"), "{}", plan.text);
    project.publish(&plan).says("is published");
    assert_eq!(project.version_of(&back), "0.1.2-beta.2");
    project
        .update("riley", &["beta"])
        .says("0.1.2-beta.2 now. Before, it was 0.1.1.");

    // With GitHub's button, main has a commit of its own, which changes nothing.
    let merged = project.merge("develop", "main");
    assert_eq!(project.version_of(&merged), "0.1.2-beta.2");
    assert_eq!(project.push("main"), "0.1.2");
    assert_eq!(project.version_of(&merged), "0.1.2");
    assert_eq!(project.version_of("develop"), "0.1.2-beta.2");
    project.update("riley", &["stable"]).says("0.1.2 now");
    project.update("alex", &[]).says("0.1.2 now");
    project.on("develop");
    project.commit("Newest");
    assert_eq!(project.push("develop"), "0.1.3-beta.1");
}

#[test]
fn wrong_dates_of_commits_change_no_version() {
    // All in the same second, all backward, and a clock that gets to the next second at each of the commits.
    let mut clocks: Vec<Box<dyn Fn(u64) -> u64>> =
        vec![Box::new(|_| 0), Box::new(|commit| 100 - commit)];
    for next in 2..=8 {
        clocks.push(Box::new(move |commit| u64::from(commit >= next)));
    }
    for (clock, dates) in clocks.into_iter().enumerate() {
        let project = Project::with_dates(dates);
        let tag = |version: &str| {
            let tag = format!("v{version}");
            project.at("work", &["tag", "-a", "-m", version, &tag]);
            project.at("work", &["push", "-q", "origin", &tag]);
            assert_eq!(project.version("work"), version, "clock {clock}");
        };
        // The same as in the test before this.
        tag("0.1.0-beta.1");
        project.forward();
        tag("0.1.0");
        project.commit("New");
        tag("0.1.1-beta.1");
        project.on("main");
        project.change("fix", "Fix it");
        tag("0.1.1");
        project.on("develop");
        project.commit("Newer");
        tag("0.1.2-beta.1");
        project.merge("main", "develop");
        tag("0.1.2-beta.2");
        project.merge("develop", "main");
        let last = project.change("fix", "Fix it better");
        let expected = format!("0.1.2-beta.2+2.{}", &last[..8]);
        assert_eq!(project.version("work"), expected, "clock {clock}");
        assert_eq!(project.plan("main", &last).version, "0.1.2");
    }
}

#[test]
fn a_corrected_number_can_be_lower() {
    let project = Project::new();
    project.commit("Two\n\nNext version: 0.3.0");
    assert_eq!(project.push("develop"), "0.3.0-beta.1");
    project.commit("Three\n\nNext version: 0.2.0");
    assert_eq!(project.push("develop"), "0.2.0-beta.1");
    assert_eq!(project.version_of("develop"), "0.2.0-beta.1");
    project.clone("riley", &["--branch", "develop"]);
    project.commit("Four");
    assert_eq!(project.push("develop"), "0.2.0-beta.2");
    project
        .update("riley", &[])
        .says("0.2.0-beta.2 now. Before, it was 0.2.0-beta.1.");
}

#[test]
fn notes_have_nothing_twice_if_a_clock_was_far_behind() {
    let project = Project::with_dates(|commit| match commit {
        2..=9 => commit,
        _ => 1000 + commit,
    });
    project.at("work", &["branch", "side"]);
    for _ in 2..=9 {
        project.commit(&format!("Next {}", project.commits.get()));
    }
    assert_eq!(project.push("develop"), "0.1.0-beta.1");
    assert!(project.page("0.1.0-beta.1").contains("(#7)"));
    project.on("side");
    project.change("side", "Beside it\n\nRefs #8");
    project.merge("side", "develop");
    assert_eq!(project.push("develop"), "0.1.0-beta.2");
    let page = project.page("0.1.0-beta.2");
    assert!(page.contains("(#8)") && !page.contains("(#7)"), "{page}");
}

#[test]
fn a_stable_version_needs_the_complete_check_once() {
    let project = Project::new();
    let plan = project.plan("develop", "origin/develop");
    assert!(!plan.check);
    let plan = project.plan("main", "origin/main");
    assert!(plan.check);
    fs::write(project.path("github/passed"), "").unwrap();
    assert!(project.plan("main", "origin/main").check);
    fs::write(project.path("github/passed"), "77\n").unwrap();
    let plan = project.plan("main", "origin/main");
    assert!(!plan.check, "{}", plan.text);
    // Only what is there now belongs to one of the two branches.
    project.at("work", &["checkout", "-q", "-b", "other"]);
    let other = project.commit("Other");
    let refused = |branch: &str, why: &str| project.try_plan(branch, &other).1.refused(why);
    refused("other", "only come from develop and main");
    refused("develop", "isn't on develop any more");
}

#[test]
fn notes_name_tickets_and_nothing_that_someone_smuggled_in() {
    let project = Project::new();
    project.commit("Two\n\nRefs #8\nCloses #10, #404");
    project.push("develop");
    let page = project.page("0.1.0-beta.1");
    for part in [
        "--prerelease",
        "oc-swarm-worker-linux-arm64.tar.gz",
        // As GitHub has it, whatever a shell or a page would make of it.
        r#"- Show the \\n "size" (#7)"#,
        "Begun, and not finished yet\n\n- Share a machine (#8)",
        r"- Ask @<!-- -->riley for \<b\>\*it\*\</b\> (#10)",
        "/blob/v0.1.0-beta.1/docs/guide/updates.md",
        &format!("Commit: {}", project.head("work")),
    ] {
        assert!(page.contains(part), "no {part} in\n{page}");
    }
    assert!(!page.contains("(#9)") && !page.contains("#404"), "{page}");
    let tag = project.at("origin.git", &["cat-file", "tag", "v0.1.0-beta.1"]);
    assert!(tag.contains("tagger github-actions[bot]"), "{tag}");

    project.commit("Three\n\nRefs #7");
    project.push("develop");
    // Only what is new since the last one.
    let page = project.page("0.1.0-beta.2");
    assert!(page.contains("(#7)") && !page.contains("#8"), "{page}");
    assert!(
        page.contains("/compare/v0.1.0-beta.1...v0.1.0-beta.2"),
        "{page}"
    );
    project.commit("Fix a word");
    project.push("develop");
    assert!(project.page("0.1.0-beta.3").contains("belong to no ticket"));
    // A stable version has everything since the last stable one.
    project.forward();
    project.push("main");
    let page = project.page("0.1.0");
    assert!(
        page.contains("(#7)") && page.contains("(#8)") && page.contains("--latest\n"),
        "{page}"
    );
}

/// Ends it at each use of Git or GitHub, and runs it again: only that job, or the whole run.
#[test]
fn publishing_that_was_ended_finishes_the_same_version() {
    let mut cuts = 0;
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("git"))
        .find(|path| path.exists())
        .unwrap();
    for (branch, version) in [("develop", "0.1.0-beta.1"), ("main", "0.1.0")] {
        for call in 1.. {
            let project = Project::new();
            let commit = project.at("origin.git", &["rev-parse", branch]);
            let plan = project.plan(branch, &commit);
            let lines = project.build("first");
            // Those of the stand-in itself don't count.
            let cut = format!(
                r#"if [ -z "${{INSIDE-}}" ]; then
                  export INSIDE=yes
                  n=$(($(cat "$GITHUB/calls" 2>/dev/null || echo 0) + 1)); echo $n > "$GITHUB/calls"
                  [ $n != {call} ] || {{ touch "$GITHUB/cut"; kill -9 0; }}
                fi"#
            );
            project.program("git", &format!("{cut}\nexec {} \"$@\"", real.display()));
            project.program("gh", &format!("{cut}\n{GH}"));
            let first = project.publish(&plan);
            fs::remove_file(project.path("bin/git")).unwrap();
            project.program("gh", GH);
            if !project.path("github/cut").exists() {
                assert!(first.worked && call > 10, "{}", first.text);
                break;
            }
            cuts += 1;
            // If the whole run starts again, everything is built again, and never the same.
            let tagged = project.published().len() == 3;
            let again = if call % 2 == 0 {
                lines.clone()
            } else {
                project.build("again")
            };
            let has = project.published().contains(&format!("v{version}"));
            let page = fs::read_to_string(project.path("github").join(format!("v{version}")));
            // Nobody gets a version whose files aren't there, and nobody sees one without its tag.
            assert!(!has || page.is_ok(), "{branch} {call}");
            assert!(has || page.is_err() || page.unwrap().starts_with("draft\n"));

            if call % 2 == 0 {
                project.publish(&plan).says("published");
            } else {
                let again = project.plan(branch, &commit);
                // It may have been done already.
                if !again.version.is_empty() {
                    assert_eq!(again.version, version, "{call}: {}", again.text);
                    project.publish(&again).says("published");
                }
            }
            let page = project.page(version);
            assert!(
                page.starts_with("out\n") && page.contains("(#7)"),
                "{branch} {call}"
            );
            let name = format!("v{version}^{{commit}}");
            assert_eq!(project.at("origin.git", &["rev-parse", &name]), commit);
            assert_eq!(project.published().len(), 3, "{branch} {call}");
            // The tag and the files fit each other, and once there is a tag, nothing else counts.
            let right = if tagged { &lines } else { &again };
            assert_eq!(&project.lines_in(version), right, "{branch} {call}");
            let files = project.path("github").join(format!("files-v{version}"));
            let list = fs::read_to_string(files.join("oc-swarm-downloads.txt")).unwrap();
            assert_eq!(&list, right, "{branch} {call}");
            assert_eq!(fs::read_dir(files).unwrap().count(), 8);
        }
    }
    assert!(cuts > 24, "{cuts}");
}

#[test]
fn runs_that_get_in_the_way_of_each_other_publish_nothing_twice() {
    let project = Project::new();
    let older = project.commit("Two");
    let slow = project.plan("develop", &older);
    project.commit("Three");
    assert_eq!(project.push("develop"), "0.1.0-beta.1");
    let before = project.published();
    // GitHub doesn't promise their order.
    project.publish(&slow).refused("is another commit already");
    let plan = project.plan("develop", &older);
    assert!(plan.version.is_empty() && plan.text.contains("came out meanwhile"));
    assert_eq!(project.published(), before);

    // The tag is out, but not its release, and the next version is. A run for the first one still finishes it.
    let commit = project.commit("Four");
    let plan = project.plan("develop", &commit);
    project.publish(&plan).says("is published");
    project.hide("0.1.0-beta.2");
    project.commit("Five");
    assert_eq!(project.push("develop"), "0.1.0-beta.3");
    let again = project.plan("develop", &commit);
    assert_eq!(again.version, "0.1.0-beta.2", "{}", again.text);
    project.publish(&again).says("is published");
    let page = project.page("0.1.0-beta.2");
    assert!(
        page.contains("...v0.1.0-beta.2") && page.contains("compare/v0.1.0-beta.1"),
        "{page}"
    );

    // Nor does it publish if someone changed a version, or if GitHub doesn't answer.
    let six = project.commit("Six");
    let plan = project.plan("develop", &six);
    project.at("work", &["tag", "-a", "v0.1.0-beta.3", "-m", "Bad"]);
    project.at("work", &["push", "-qf", "origin", "v0.1.0-beta.3"]);
    project.publish(&plan).refused("someone changed a version");
    let plan = project.plan("develop", &six);
    project.program("gh", "exit 1");
    let before = project.published();
    project.publish(&plan).refused("Nothing was published");
    assert_eq!(project.published(), before);
    let mut wrong = project.command("./release", &project.path(&plan.copy));
    wrong.args(["publish", "0.1.0-beta.1$(id)", "../files"]);
    ended(wrong).refused("isn't a version");
}

#[test]
fn a_tag_has_exactly_the_checksums_of_what_was_built() {
    let project = Project::new();
    let zeros = "0".repeat(64);
    let sneaky = format!("download worker amd64 sha256:{zeros} 1");
    project.commit(&format!("{sneaky}\n\n{sneaky}\nRefs #7\n{sneaky}"));
    let plan = project.plan("develop", "origin/develop");
    let before = project.published();
    let list = project.path("files/oc-swarm-downloads.txt");
    let other = project.build("other");
    let right = project.build("first");
    let first = right.lines().next().unwrap();
    let rest = right.strip_prefix(first).unwrap();
    for wrong in [
        String::new(),
        rest.to_owned(),
        format!("{right}{first}\n"),
        format!("{right}{sneaky}\n"),
        format!("{right}object 1\n"),
        format!("{right}\n"),
        format!("{right}download more amd64 sha256:{zeros} 1\n"),
        format!(" {right}"),
        right.replace('\n', "\r\n"),
        right.replacen("sha256:", "sha256:A", 1),
        right.replacen("server amd64", "server riscv64", 1),
        format!("{first}; touch bad{rest}"),
        // Nobody could check it against the file beside it.
        right.replacen("worker", "tools", 1),
        other,
    ] {
        fs::write(&list, &wrong).unwrap();
        project.publish(&plan).refused("Nothing was published");
        assert_eq!(project.published(), before, "{wrong}");
    }
    fs::remove_file(&list).unwrap();
    project
        .publish(&plan)
        .refused("There is no oc-swarm-downloads.txt");
    project.build("first");
    fs::write(project.path("files/more"), "").unwrap();
    project.publish(&plan).refused("Nothing was published");
    assert!(!project.path("github/named").exists());
    assert!(!project.path("github/v0.1.0-beta.1").exists());

    // Such as if no Mac came.
    for part in ["macprogram amd64", "macworker arm64"] {
        let lines = project.build("first");
        let without = lines.lines().filter(|line| !line.contains(part));
        let without: String = without.map(|line| format!("{line}\n")).collect();
        fs::write(&list, without).unwrap();
        project.publish(&plan).refused("Nothing was published");
        project.build("first");
        let file = match part {
            "macworker arm64" => "oc-swarm-worker-macos-arm64.tar.gz",
            _ => "oc-swarm-macos-amd64.tar.gz",
        };
        fs::remove_file(project.path("files").join(file)).unwrap();
        project.publish(&plan).refused("Nothing was published");
    }
    assert_eq!(project.published(), before);

    let lines = project.build("first");
    project.publish(&plan).says("is published");
    assert_eq!(project.lines_in("0.1.0-beta.1"), lines);
    let named = fs::read_to_string(project.path("github/named")).unwrap();
    assert_eq!(named, "0.1.0-beta.1\n");

    // Someone changed a file of a draft whose tag is out.
    project.hide("0.1.0-beta.1");
    let file = "github/files-v0.1.0-beta.1/oc-swarm-worker-linux-amd64.tar.gz";
    fs::write(project.path(file), "bad").unwrap();
    project
        .publish(&plan)
        .refused("aren't those that its checksums are for");
    assert!(project.page("0.1.0-beta.1").starts_with("draft"));
}

#[test]
fn main_publishes_nothing_before_stable_versions_are_turned_on() {
    let project = Project::new();
    project.push("develop");
    project.forward();
    let before = project.published();
    project.clone("run", &["--branch", "main"]);
    for value in [None, Some(""), Some("off")] {
        let mut command = project.command("./release", &project.path("run"));
        command.args(["plan", "main"]).env_remove("STABLE_VERSIONS");
        if let Some(value) = value {
            command.env("STABLE_VERSIONS", value);
        }
        let planned = ended(command);
        planned.says("aren't turned on");
        // Neither the complete check nor anything after it.
        planned.says("version=\nchannel=stable\npublish=false\ncheck=false\n");
    }
    // Betas don't need it.
    project.on("develop");
    project.commit("Two");
    project.clone("beta", &["--branch", "develop"]);
    let mut command = project.command("./release", &project.path("beta"));
    command
        .args(["plan", "develop"])
        .env_remove("STABLE_VERSIONS");
    ended(command).says("version=0.1.0-beta.2\n");
    assert_eq!(project.published(), before);

    // The same commit gets its version once it is turned on.
    let plan = project.plan("main", "origin/main");
    assert!(plan.check);
    assert_eq!(plan.version, "0.1.0");
}

#[test]
fn a_tag_without_a_release_is_no_version_yet() {
    let project = Project::new();
    project.push("develop");
    project.clone("riley", &["--branch", "develop"]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    let newest = || {
        let mut command = project.command("./version", &project.path("riley"));
        command.args(["--newest", "beta"]);
        ended(command)
    };
    let first = project.head("riley");
    project.commit("Two");
    project.push("develop");
    project.hide("0.1.0-beta.2");
    riley(&[]).says("newest beta already: 0.1.0-beta.1");
    newest().says("0.1.0-beta.1");
    riley(&["0.1.0-beta.2"]).refused("isn't out yet");
    // The next push has everything that didn't come out, whatever it changes itself.
    project.change("docs/more.md", "Explain it");
    assert_eq!(project.push("develop"), "0.1.0-beta.3");
    assert!(
        project
            .page("0.1.0-beta.3")
            .contains("compare/v0.1.0-beta.1..")
    );

    // Nobody moves to something without knowing whether it is out.
    fs::write(project.path("github/silent"), "").unwrap();
    riley(&[]).refused("Nothing was changed");
    riley(&["0.1.0-beta.3"]).refused("Nothing was changed");
    assert!(!newest().worked);
    assert_eq!(project.head("riley"), first);
    fs::remove_file(project.path("github/silent")).unwrap();
    riley(&[]).says("0.1.0-beta.3 now");
    // Before the first one is out, there is none.
    project.forward();
    project.push("main");
    project.hide("0.1.0");
    riley(&["stable"]).says("no stable version yet");
}

#[test]
fn a_copy_gets_the_newest_version_of_what_it_follows() {
    let project = Project::new();
    project.clone("riley", &[]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    // Until there is a version, a copy gets what is on its branch.
    riley(&[]).says("no stable version yet");
    let head = ["symbolic-ref", "--short", "HEAD"];
    assert_eq!(project.at("riley", &head), "main");
    project.commit("Two\n\nRefs #7");
    riley(&["beta"]).says("no beta yet");
    assert_eq!(project.head("riley"), project.head("work"));
    assert_eq!(project.at("riley", &head), "develop");

    project.push("develop");
    riley(&[]).says("newest beta already: 0.1.0-beta.1");
    // Nobody gets anything whose checks still run.
    project.commit("Three\n\nRefs #7");
    riley(&[]).says("already: 0.1.0-beta.1");
    project.push("develop");
    riley(&[]).says("0.1.0-beta.2 now. Before, it was 0.1.0-beta.1");

    project.clone("sam", &[]);
    project.forward();
    let sam = |arguments: &[&str]| project.update("sam", arguments);
    sam(&[]).says("0.1.0-beta.2 now");
    // From the first stable version on, main itself doesn't count any more.
    project.push("main");
    sam(&[]).says("newest stable version already: 0.1.0");
    project.commit("Four\n\nRefs #7");
    project.push("develop");
    project.forward();
    sam(&[]).says("already: 0.1.0");
    // Git's own command gets ahead of it, and that does no harm.
    project.at("sam", &["pull", "-q", "--ff-only", "--tags"]);
    sam(&[]).says("keeps 0.1.1-beta.1");
    project.push("main");
    sam(&[]).says("already: 0.1.1");

    project.clone("thin", &["--depth", "1"]);
    project.commit("Five\n\nRefs #7");
    project.push("develop");
    let thin = project.update("thin", &["develop"]);
    thin.says("0.1.2-beta.1 now. Before, it was ");
    project
        .update("thin", &["--older", "main"])
        .says("0.1.1 now");
    let asks = |arguments: &[&str]| {
        let mut command = project.command("./version", &project.path("thin"));
        command.args(arguments);
        run(command)
    };
    assert_eq!(asks(&["--follows"]), "stable");
    assert_eq!(asks(&["--newest"]), "0.1.1");
    assert_eq!(asks(&["--newest", "beta"]), "0.1.2-beta.1");
}

#[test]
fn a_copy_never_goes_back_unless_someone_says_so() {
    let project = Project::new();
    project.push("develop");
    project.push("main");
    let newer = project.commit("Two\n\nRefs #7");
    project.push("develop");
    project.clone("riley", &["--branch", "develop"]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);

    riley(&["stable"]).says("newest stable version doesn't have all of that");
    riley(&[]).says("newest stable version doesn't have all of that");
    assert_eq!(project.head("riley"), newer);
    riley(&["0.1.0"]).refused("./update --older 0.1.0");
    assert_eq!(project.head("riley"), newer);
    // It follows the stable versions all the same, and gets the next one.
    project.forward();
    project.push("main");
    project.commit("Three\n\nRefs #7");
    riley(&[]).says("newest stable version already: 0.1.1");
    riley(&["--older", "0.1.0"]).says("0.1.0 now. Before, it was 0.1.1");
    riley(&["0.1.1"]).says("0.1.1 now");

    // Exactly what a server shows, also between two versions.
    let shown = project.version_of("develop");
    assert!(shown.starts_with("0.1.1+1."), "{shown}");
    riley(&[&shown]).says(&format!("{shown} now"));
    riley(&[&shown]).says("already");
    riley(&["0.9.0"]).refused("There is no version 0.9.0");
    riley(&["0.1.0+1.ffffffff"]).refused("There is no version");
    riley(&["0.1.0+changed"]).refused("only where it was built");
    for wrong in ["latest", "1", "0.1.0;id", "HEAD~1", "--force", "0.1.0-beta"] {
        assert!(!riley(&[wrong]).worked, "{wrong}");
    }
    assert_eq!(project.version("riley"), shown);
}

#[test]
fn an_update_leaves_changes_alone_and_notices_changed_versions() {
    let project = Project::new();
    project.push("develop");
    project.clone("riley", &["--branch", "develop"]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    let before = project.head("riley");
    let second = project.commit("Two\n\nRefs #7");
    project.push("develop");

    fs::write(project.path("riley/file"), "mine").unwrap();
    riley(&[]).refused("file");
    let kept = fs::read_to_string(project.path("riley/file")).unwrap();
    assert_eq!((kept.as_str(), project.head("riley")), ("mine", before));
    project.at("riley", &["commit", "-q", "-a", "-m", "Mine"]);
    let mine = project.head("riley");
    riley(&[]).refused("commits of its own");
    riley(&["stable"]).refused("commits of its own");
    assert_eq!(project.head("riley"), mine);
    // Also those on a branch that isn't in use.
    project.at("riley", &["switch", "-q", "--detach", "origin/main"]);
    riley(&[]).refused("doesn't follow anything yet");
    riley(&["beta"]).refused("The branch develop here has commits of its own");
    assert_eq!(project.at("riley", &["rev-parse", "develop"]), mine);

    // A version that is no part of a branch is none.
    project.clone("other", &["--branch", "develop"]);
    project.at("work", &["switch", "-q", "-c", "side", "HEAD~1"]);
    fs::write(project.path("work/file"), "bad").unwrap();
    project.at("work", &["commit", "-q", "-a", "-m", "Bad"]);
    project.at("work", &["tag", "-a", "v0.1.0-beta.3", "-m", "Bad"]);
    project.at("work", &["push", "-q", "origin", "v0.1.0-beta.3"]);
    project.update("other", &[]).says("already: 0.1.0-beta.2");
    let sneaky = project.update("other", &["0.1.0-beta.3"]);
    sneaky.refused("isn't part of main or develop");
    // Someone moved a version that this copy has.
    project.at("work", &["tag", "-f", "-a", "v0.1.0-beta.2", "-m", "Bad"]);
    project.at("work", &["push", "-qf", "origin", "v0.1.0-beta.2"]);
    let noticed = project.update("other", &[]);
    noticed.refused("Stop: a version was changed");
    assert!(noticed.text.contains("v0.1.0-beta.2"), "{}", noticed.text);
    assert_eq!(project.head("other"), second);
}
