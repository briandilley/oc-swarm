//! `release`, `update` and `version` at the top of the repository, against a repository on this disk.
//! GitHub is a stand-in, because nothing here may publish anything.

use std::{
    cell::Cell,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tempfile::TempDir;

/// The owner's copy in `work`, what is at GitHub in `origin.git`, what each run gets in `run-1` and so on, and copies of
/// other people.
struct Project {
    folder: TempDir,
    runs: Cell<usize>,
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

/// Each release is a file, whose first line says whether everybody can see it.
const GH: &str = r#"
echo "$*" >> "$GITHUB/asked"
seen() { for one in "$GITHUB"/v*; do [ ! -f "$one" ] || [ "$(head -n 1 "$one")" != "$1" ] || echo "${one##*/}"; done; }
case "$*" in
  'api --paginate repos/{owner}/{repo}/releases?per_page=100 --jq .[] | select(.draft | not) | .tag_name') seen out ;;
  'api --paginate repos/{owner}/{repo}/releases?per_page=100 --jq .[] | select(.draft and .tag_name == '*)
    for one in $(seen draft); do case "$*" in *"\"$one\""*) echo "$one" ;; esac; done ;;
  'api -X DELETE repos/{owner}/{repo}/releases/'*) [ "$(head -n 1 "$GITHUB/${4##*/}")" = draft ] && rm "$GITHUB/${4##*/}" ;;
  'api --paginate repos/{owner}/{repo}/actions/runs?head_sha='*) [ ! -f "$GITHUB/passed" ] || echo 5 ;;
  'api --paginate repos/{owner}/{repo}/actions/runs/5/jobs?'*) cat "$GITHUB/passed" ;;
  'issue list '*) printf '7 CLOSED Show the \\n "size"\n8 OPEN Share a machine\n9 CLOSED Not in any commit\n10 CLOSED Ask @riley for <b>*it*</b>\n' ;;
  'release create '*' --draft '*)
    file=$GITHUB/$3 all=$*
    # GitHub says so if a copy has a tag that isn't there.
    ! git rev-parse -q --verify "refs/tags/$3" >/dev/null || git ls-remote --exit-code -q origin "refs/tags/$3" >/dev/null || exit 1
    [ ! -e "$file" ] || { echo "There is one already" >&2; exit 1; }
    while [ "$1" != --notes-file ]; do shift; done
    { echo draft; echo "$all"; cat "$2"; } > "$file.new" && mv "$file.new" "$file" ;;
  'release edit '*' --verify-tag --draft=false '*)
    git ls-remote --exit-code -q origin "refs/tags/$3" >/dev/null || exit 1
    { echo out; echo "$*"; sed 1d "$GITHUB/$3"; } > "$GITHUB/$3.new" && mv "$GITHUB/$3.new" "$GITHUB/$3" ;;
  *) echo "Nobody expected gh $*" >&2; exit 1 ;;
esac"#;

impl Project {
    fn new() -> Self {
        let project = Self {
            folder: tempfile::tempdir().unwrap(),
            runs: Cell::new(0),
        };
        for name in ["bin", "github", "work", "files"] {
            fs::create_dir(project.path(name)).unwrap();
        }
        fs::write(project.path("files/program with a space"), "").unwrap();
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
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null");
        for role in ["AUTHOR", "COMMITTER"] {
            command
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
        self.at("work", &["add", "-A"]);
        self.at("work", &["commit", "-q", "-m", message]);
        self.at("work", &["push", "-q", "origin", "HEAD"]);
        self.head("work")
    }

    fn commit(&self, message: &str) -> String {
        self.change("file", message)
    }

    /// Goes on with this branch in `work`.
    fn on(&self, branch: &str) {
        self.at("work", &["switch", "-q", branch]);
    }

    /// As GitHub's button does, with a commit of its own.
    fn merge(&self, from: &str, to: &str) -> String {
        self.on(to);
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

#[track_caller]
fn run(command: Command) -> String {
    let ended = ended(command);
    assert!(ended.worked, "{}", ended.text);
    ended.text.trim().to_owned()
}

fn ended(mut command: Command) -> Ended {
    let output = command.stderr(Stdio::piped()).output().unwrap();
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
    ] {
        project.change(file, "Say it better");
        assert_eq!(project.push("develop"), "", "{file}");
    }

    // The check of this one failed, so the next push publishes it too, whatever that one changes.
    let failed = project.commit("Four");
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

    // With GitHub's button, main has a commit of its own.
    let merged = project.merge("develop", "main");
    let short = &merged[..8];
    assert_eq!(
        project.version_of(&merged),
        format!("0.1.2-beta.2+1.{short}")
    );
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
        "program with a space",
        // As GitHub has it, whatever a shell or a page would make of it.
        r#"- Show the \\n "size" (#7)"#,
        "Begun, and not finished yet\n\n- Share a machine (#8)",
        r"- Ask @<!-- -->riley for \<b\>\*it\*\</b\> (#10)",
        "/blob/v0.1.0-beta.1/docs/guide/updates.md",
        &format!("Commit: {}", project.head("work")),
    ] {
        assert!(page.contains(part), "no {part} in\n{page}");
    }
    assert!(!page.contains("(#9)") && !page.contains("404"), "{page}");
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
    let page = project.path("github/v0.1.0-beta.2");
    project.publish(&plan).says("is published");
    let text = fs::read_to_string(&page).unwrap();
    fs::write(&page, text.replacen("out", "draft", 1)).unwrap();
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
