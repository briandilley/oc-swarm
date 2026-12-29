//! `release`, `update` and `version` at the top of the repository, against a repository on this disk.
//! GitHub is a stand-in, because nothing here may publish anything.

use std::{
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tempfile::TempDir;

/// A maintainer's copy in `work`, what is at GitHub in `origin.git`, and copies of other people.
struct Project {
    folder: TempDir,
}

struct Ended {
    worked: bool,
    text: String,
}

const GH: &str = r#"
echo "$*" >> "$GITHUB/asked"
case "$1 $2" in
  'auth status') ;;
  'issue list') printf '7 CLOSED Show the \\n "size"\n8 OPEN Share a machine\n9 CLOSED Not in any commit\n' ;;
  'release view') exec test -f "$GITHUB/$3" ;;
  'release create')
    tag=$3 place=$(echo "$*" | grep -Eo -- '--(prerelease|latest)')
    while [ "$1" != --notes-file ]; do shift; done
    { echo "$place"; cat "$2"; } > "$GITHUB/$tag" ;;
  *) echo "Nobody expected gh $*" >&2; exit 1 ;;
esac"#;

impl Project {
    fn new() -> Self {
        let project = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        for name in ["bin", "github", "work"] {
            fs::create_dir(project.path(name)).unwrap();
        }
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
            .env("EDITOR", "true")
            .env("SWARM_RELEASE_CHECK", "echo x >> ../checks")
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

    /// Adds one to main, also at GitHub.
    fn commit(&self, message: &str) -> String {
        fs::write(self.path("work/file"), message).unwrap();
        self.at("work", &["add", "-A"]);
        self.at("work", &["commit", "-q", "-m", message]);
        self.at("work", &["push", "-q", "origin", "main"]);
        self.at("work", &["rev-parse", "HEAD"])
    }

    fn release_with(&self, arguments: &[&str], answer: &str, settings: &[(&str, &str)]) -> Ended {
        fs::write(self.path("answer"), format!("{answer}\n")).unwrap();
        let mut command = self.command("./release", &self.path("work"));
        command
            .args(arguments)
            .envs(settings.iter().copied())
            .stdin(fs::File::open(self.path("answer")).unwrap())
            // So that the test can end all of it at once.
            .process_group(0);
        ended(command)
    }

    fn release(&self, arguments: &[&str], answer: &str) -> Ended {
        self.release_with(arguments, answer, &[])
    }

    #[track_caller]
    fn publish(&self, arguments: &[&str]) {
        let published = self.release(arguments, "yes");
        assert!(published.worked, "{}", published.text);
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

    /// All tags and branches at GitHub, with their commits.
    fn published(&self) -> Vec<String> {
        let all = self.at("origin.git", &["for-each-ref", "--format=%(refname:short)"]);
        all.lines().map(str::to_owned).collect()
    }

    fn times_checked(&self) -> usize {
        let checks = fs::read_to_string(self.path("checks"));
        checks.unwrap_or_default().lines().count()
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
    project.publish(&["beta"]);
    assert_eq!(project.version("work"), "0.1.0-beta.1");
    // Not one of ours, because nobody signed it with a date.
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
fn a_beta_is_only_published_after_a_check_and_a_yes() {
    let project = Project::new();
    let commit = project.commit("Two\n\nRefs #8");
    project.commit("Fix a word");
    let before = project.published();

    for answer in ["no", "", "y", "YES"] {
        let shown = project.release(&["beta"], answer);
        shown.refused("Nothing was published");
        for part in [
            "0.1.0-beta.1",
            "Alex <alex@example.test>",
            // As GitHub has it, whatever a shell would make of it.
            r#"- Show the \n "size" (#7)"#,
            "Begun, and not finished yet",
            "- Share a machine (#8)",
        ] {
            assert!(shown.text.contains(part), "no {part} in\n{}", shown.text);
        }
        assert!(!shown.text.contains("(#9)"));
    }
    let first = project.release(&["beta"], "no");
    // Only the maintainer hears what is missing in the notes, and the check ran once for all of them.
    assert!(
        first
            .text
            .contains("Your notes from before are still there")
    );
    assert_eq!(project.times_checked(), 1);
    assert_eq!(project.published(), before);

    let editor = (
        "EDITOR",
        "sed -i.old -e 's/Share a machine/Share machines/'",
    );
    let published = project.release_with(&["beta"], "yes", &[editor]);
    published.says("0.1.0-beta.1 is published");
    assert_eq!(project.published(), ["beta", "main", "v0.1.0-beta.1"]);
    let page = project.page("0.1.0-beta.1");
    assert!(page.starts_with("--prerelease\n") && page.contains("Share machines"));
    let kind = ["cat-file", "-t", "v0.1.0-beta.1"];
    assert_eq!(project.at("origin.git", &kind), "tag");
    let text = project.at("origin.git", &["cat-file", "tag", "v0.1.0-beta.1"]);
    assert!(text.contains("Share machines"), "{text}");
    assert!(!text.contains(&commit), "{text}");

    project.release(&["beta"], "yes").refused("Nothing is new");
    project.commit("Three\n\nRefs #7");
    project.publish(&["beta"]);
    assert_eq!(project.version("work"), "0.1.0-beta.2");
    // Only what is new since the last one.
    assert!(!project.page("0.1.0-beta.2").contains("#8"));
    assert_eq!(project.times_checked(), 2);
}

#[test]
fn nothing_is_published_from_anything_but_a_checked_commit_of_main() {
    let project = Project::new();
    let before = project.published();
    let tries = |why: &str, settings: &[(&str, &str)]| {
        project
            .release_with(&["beta"], "yes", settings)
            .refused(why);
        assert_eq!(project.published(), before);
    };
    tries("The check failed", &[("SWARM_RELEASE_CHECK", "false")]);
    let touches = ("SWARM_RELEASE_CHECK", "echo more >> file");
    tries("changed during the check", &[touches]);
    tries("This copy has changes", &[]);
    project.at("work", &["checkout", "-q", "file"]);
    fs::write(project.path("work/new"), "").unwrap();
    tries("This copy has changes", &[]);
    fs::remove_file(project.path("work/new")).unwrap();
    let commits = "git commit -q --allow-empty -m Sneaky";
    tries(
        "changed during the check",
        &[("SWARM_RELEASE_CHECK", commits)],
    );
    tries("isn't on main at GitHub", &[]);
    project.at("work", &["reset", "-q", "--hard", "origin/main"]);
    project.at("work", &["switch", "-q", "-c", "other"]);
    tries("only come from main", &[]);
    project.at("work", &["switch", "-q", "main"]);
    tries("notes are empty", &[("EDITOR", "sh -c ': > \"$1\"' sh")]);
    tries("editor failed", &[("EDITOR", "false")]);
    project.at("work", &["tag", "-a", "v0.3.0", "-m", "mine"]);
    tries("only in this copy", &[]);
    project.at("work", &["tag", "-d", "v0.3.0"]);
    project
        .release(&["stable"], "yes")
        .refused("There is no beta yet");
    project.program("gh", "exit 1");
    tries("Sign in to GitHub first", &[]);
    assert_eq!(project.published(), before);
}

#[test]
fn a_stable_version_is_the_same_commit_as_its_beta() {
    let project = Project::new();
    project.publish(&["beta"]);
    let checked = project.times_checked();
    let beta = project.at("work", &["rev-parse", "HEAD"]);
    project.commit("Two\n\nRefs #8");
    project.publish(&["beta"]);
    let newer = project.commit("Not tried by anyone\n\nRefs #7");

    let wrong = project.release(&["stable", "0.1.0-beta.7"], "yes");
    wrong.refused("no beta 0.1.0-beta.7");
    let published = project.release(&["stable", "0.1.0-beta.1"], "yes");
    published.says("Everyone who follows stable gets it");
    assert_eq!(project.times_checked(), checked + 1);
    for name in ["v0.1.0^{commit}", "stable"] {
        assert_eq!(project.at("origin.git", &["rev-parse", name]), beta);
    }
    assert!(project.page("0.1.0").starts_with("--latest\n"));
    let copy = |version: &str| {
        project.at("work", &["checkout", "-q", version]);
        let version = project.version("work");
        project.at("work", &["checkout", "-q", "main"]);
        version
    };
    assert_eq!(copy("v0.1.0-beta.1"), "0.1.0");

    project
        .release(&["stable"], "yes")
        .refused("0.1.0 is a stable version already");
    // The number of the next beta is higher by itself, or as someone says.
    project
        .release(&["beta", "0.1.0"], "yes")
        .refused("would be older");
    project
        .release(&["beta", "2"], "yes")
        .refused("Say which version");
    project.publish(&["beta"]);
    assert_eq!(project.version("work"), "0.2.0-beta.1");
    assert_eq!(project.at("origin.git", &["rev-parse", "beta"]), newer);
    project.commit("Four\n\nRefs #7");
    project
        .release(&["beta", "0.1.9"], "yes")
        .refused("would be older");
    project.publish(&["beta", "0.10.0"]);
    project.commit("Five\n\nRefs #7");
    project.publish(&["beta"]);
    assert_eq!(project.version("work"), "0.10.0-beta.2");
}

/// Ends it at each use of Git or GitHub from the first change on, and runs it again.
#[test]
fn a_release_that_was_ended_goes_on_the_next_time() {
    let mut cuts = 0;
    for kind in ["beta", "stable"] {
        for call in 1.. {
            let project = Project::new();
            if kind == "stable" {
                project.publish(&["beta"]);
            }
            let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|folder| folder.join("git"))
                .find(|path| path.exists())
                .unwrap();
            let cut = format!(
                r#"case "$*" in *mktag*) echo 0 > "$GITHUB/calls" ;; esac
                if [ -f "$GITHUB/calls" ]; then
                  n=$(($(cat "$GITHUB/calls") + 1)); echo $n > "$GITHUB/calls"
                  [ $n != {call} ] || {{ touch "$GITHUB/cut"; kill -9 0; }}
                fi"#
            );
            project.program("git", &format!("{cut}\nexec {} \"$@\"", real.display()));
            project.program("gh", &format!("{cut}\n{GH}"));
            let first = project.release(&[kind], "yes");
            fs::remove_file(project.path("bin/git")).unwrap();
            project.program("gh", GH);
            let version = if kind == "beta" {
                "0.1.0-beta.1"
            } else {
                "0.1.0"
            };
            if !project.path("github/cut").exists() {
                assert!(first.worked && call > 6, "{}", first.text);
                break;
            }
            cuts += 1;
            // Nobody has half of a version.
            let has_branch = project.published().contains(&kind.to_owned());
            let has_page = project.path("github").join(format!("v{version}")).exists();
            assert!(has_page || !has_branch, "{kind} {call}");

            let again = project.release(&[kind], "yes");
            // It may have been done already.
            assert!(
                again.worked || (has_branch && again.text.contains("0.1.0")),
                "{kind} {call}: {}",
                again.text
            );
            assert!(project.page(version).contains("(#7)"), "{kind} {call}");
            let commit = project.at("work", &["rev-parse", "HEAD"]);
            for name in [kind, &format!("v{version}^{{commit}}")] {
                assert_eq!(project.at("origin.git", &["rev-parse", name]), commit);
            }
            let asked = fs::read_to_string(project.path("github/asked")).unwrap();
            let made = format!("release create v{version} ");
            assert!(asked.matches(&made).count() <= 2, "{asked}");
            assert_eq!(project.times_checked(), 1);
        }
    }
    assert!(cuts > 12, "{cuts}");
}

#[test]
fn a_copy_gets_the_newest_version_of_what_it_follows() {
    let project = Project::new();
    project.clone("riley", &[]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    riley(&["stable"]).refused("There is no stable version yet");
    riley(&["beta"]).refused("There is no beta yet");
    riley(&[]).says("newest version of main already");

    project.publish(&["beta"]);
    riley(&["stable"]).refused("./update beta follows the betas");
    let head = ["symbolic-ref", "--short", "HEAD"];
    assert_eq!(project.at("riley", &head), "main");
    riley(&["beta"]).says("already: 0.1.0-beta.1");
    assert_eq!(project.at("riley", &head), "beta");
    // Nobody who follows betas gets anything in between.
    project.commit("Two\n\nRefs #7");
    riley(&[]).says("already: 0.1.0-beta.1");
    project.publish(&["beta"]);
    riley(&[]).says("0.1.0-beta.2 now. Before, it was 0.1.0-beta.1");
    // Git's own command does the same.
    project.commit("Three\n\nRefs #7");
    project.publish(&["beta"]);
    project.at("riley", &["pull", "-q", "--ff-only", "--tags"]);
    assert_eq!(project.version("riley"), "0.1.0-beta.3");

    project.publish(&["stable"]);
    project.commit("Four\n\nRefs #7");
    project.publish(&["beta"]);
    project.clone("new", &["--branch", "stable"]);
    assert_eq!(project.version("new"), "0.1.0");
    project.clone("thin", &["--branch", "stable", "--depth", "1"]);
    let thin = project.update("thin", &["beta"]);
    thin.says("0.2.0-beta.1 now. Before, it was 0.1.0.");
    project.commit("Five\n\nRefs #7");
    project.update("new", &["main"]).says("0.2.0-beta.1+1.");
}

#[test]
fn a_copy_never_goes_back_unless_someone_says_so() {
    let project = Project::new();
    project.publish(&["beta"]);
    project.publish(&["stable"]);
    let newer = project.commit("Two\n\nRefs #7");
    project.clone("riley", &[]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    let head = || project.at("riley", &["rev-parse", "HEAD"]);

    riley(&["stable"]).says("the newest of stable is older");
    riley(&[]).says("the newest of stable is older");
    assert_eq!(head(), newer);
    riley(&["0.1.0"]).refused("./update --older 0.1.0");
    assert_eq!(head(), newer);
    // It follows stable all the same, and gets the next one.
    project.publish(&["beta"]);
    project.publish(&["stable"]);
    project.commit("Three\n\nRefs #7");
    riley(&[]).says("newest version of stable already: 0.2.0");
    riley(&["--older", "0.1.0"]).says("0.1.0 now. Before, it was 0.2.0");
    riley(&["0.2.0"]).says("0.2.0 now");

    // Exactly what a server shows, also between two versions.
    let shown = project.version("work");
    assert!(shown.starts_with("0.2.0+1."), "{shown}");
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
    project.publish(&["beta"]);
    project.clone("riley", &["--branch", "beta"]);
    let riley = |arguments: &[&str]| project.update("riley", arguments);
    let head = || project.at("riley", &["rev-parse", "HEAD"]);
    let before = head();
    let second = project.commit("Two\n\nRefs #7");
    project.publish(&["beta"]);

    fs::write(project.path("riley/file"), "mine").unwrap();
    riley(&[]).refused("file");
    let kept = fs::read_to_string(project.path("riley/file")).unwrap();
    assert_eq!((kept.as_str(), head()), ("mine", before.clone()));
    project.at("riley", &["commit", "-q", "-a", "-m", "Mine"]);
    let mine = head();
    riley(&[]).refused("commits of its own");
    riley(&["main"]).refused("commits of its own");
    assert_eq!(head(), mine);
    // Also those on a branch that isn't in use.
    project.at("riley", &["switch", "-q", "--detach", "origin/main"]);
    riley(&[]).refused("doesn't follow anything yet");
    riley(&["beta"]).refused("The branch beta here has commits of its own");
    assert_eq!(project.at("riley", &["rev-parse", "beta"]), mine);

    // A commit that nobody released.
    project.clone("other", &["--branch", "beta"]);
    project.commit("Three\n\nRefs #7");
    project.at("work", &["push", "-q", "origin", "main:beta"]);
    project.update("other", &[]).refused("isn't a version");
    // One that is no part of main.
    project.at("work", &["switch", "-q", "-c", "side", "HEAD~1"]);
    fs::write(project.path("work/file"), "bad").unwrap();
    project.at("work", &["commit", "-q", "-a", "-m", "Bad"]);
    project.at("work", &["tag", "-a", "v0.1.0-beta.3", "-m", "Bad"]);
    let bad = ["push", "-qf", "origin", "v0.1.0-beta.3", "side:beta"];
    project.at("work", &bad);
    project.update("other", &[]).refused("isn't part of main");
    // Someone moved a version that this copy has.
    project.at("work", &["tag", "-f", "-a", "v0.1.0-beta.2", "-m", "Bad"]);
    project.at("work", &["push", "-qf", "origin", "v0.1.0-beta.2"]);
    let noticed = project.update("other", &[]);
    noticed.refused("Stop: a version was changed");
    assert!(noticed.text.contains("v0.1.0-beta.2"), "{}", noticed.text);
    assert_eq!(project.at("other", &["rev-parse", "HEAD"]), second);
    // So does the copy of another maintainer.
    project.at("other", &["switch", "-q", "main"]);
    let mut second = project.command("./release", &project.path("other"));
    second.arg("beta").stdin(Stdio::null());
    ended(second).refused("someone changed a version");
}
