# How versions come out

For maintainers. Nobody publishes by hand. GitHub does it for each push that changes code:

| Push to | It publishes | After |
| --- | --- | --- |
| `develop` | The next beta, such as `0.1.0-beta.4` | The quick check |
| `main` | The next stable version, such as `0.1.0` | Everything that `./check --complete` runs |

A push that only changes these publishes nothing: `docs/`, `site/`, `*.md`, the license, the scripts that take pictures, and `.agents/`,
`.claude/`, `skills-lock.json` and `.gitignore` at the top. Everything else counts, also `.github/`, because its workflows can change what is
built. **Actions > Publish** shows each run, and its first job says which version it will be, or why there is none. The badges in the README,
the [install command](#the-install-command) and [Homebrew](#homebrew) follow by themselves.

A version has the server's images, the worker for Linux and for Macs with Apple silicon, and the program `oc-swarm` for Linux and macOS. The
program is built last, because it has the checksums of everything else in it.

## The standard script for sandboxes

`crates/server/src/setups/standard.sh` sets up the image for new machines. Debian's packages are always the newest ones, but Node, `pnpm`, `uv`, `mise` and `gh` have a
fixed version with a checksum. Nothing raises them by itself, so the maintainers do. Look about once a month whether there are newer ones, and
at once if one of them had a security problem:

1. The script says at which address each maker publishes the checksums. Change the version and both sums. Take the newest Node with long-term support.
2. Try it with Docker on Intel and on ARM. It ends with "Everything is there.":

   ```sh
   docker run --rm -i debian:13 sh < crates/server/src/setups/standard.sh
   docker run --rm -i ubuntu:26.04 sh < crates/server/src/setups/standard.sh
   ```

3. On Linux with Docker, QEMU and KVM, this test sets up a machine with it as people do. Then it uses the tools in sandboxes with and
   without root, and in a virtual machine. It needs a PostgreSQL in `TEST_POSTGRES`, as `./check` starts one:

   ```sh
   cargo build --workspace && ./crates/helper/build
   cargo test -p swarm-server --test standard_setup -- --ignored --nocapture
   ```

4. If a tool now comes from another site, change the list of new machines in a migration too, and name the site in [Update the swarm](guide/updates.md).

Machines keep their script. Their page says that the standard one has changed, and shows the difference.

## Publish a stable version

`main` publishes nothing until someone has [turned on stable versions](#turn-on-stable-versions) once. After that, move `main` to a beta that
has done well:

```sh
git fetch --tags origin
git push origin 'v0.1.0-beta.4^{commit}:refs/heads/main'
```

It gets the number that the beta was for. A pull request from `develop` to `main` works too, with **Create a merge commit**. Afterward, merge
`main` back, as below.

To know before that whether it will pass, open **Actions > Complete check > Run workflow** and choose `develop`. If that passes, the same
commit isn't checked again. GitHub only shows that button once `main` has this workflow.

## Look for new holes in Docker

Before each stable version, and whenever you hear of one, a maintainer reads what is new since the date in
[ADR 0071](adr/0071-agents-are-root-in-their-containers.md#which-versions-are-safe-enough), in the lists of advisories and the release notes that are linked there. The notes name holes that the lists don't have. If one fits root in our containers,
raise the version at the top of `crates/worker/src/docker/root.rs`, and in [the guide](guide/hosts.md#if-the-hosts-docker-is-older), [the setup](guide/setup.md) and
[the updates](guide/updates.md). In any case, add it to the list there, and change the date. Hosts with an older Docker then stop giving root
to new sandboxes by themselves, once they have the new version, and their page says why.

## Choose a higher number

The next version is the next patch, so betas of `0.1.1` follow the stable version `0.1.0`. For `0.2.0` instead, put this line into the message
of any commit on `develop`, by itself:

```
Next version: 0.2.0
```

It counts until that version is stable. If several commits say one, the newest counts, so another commit can correct it. If a beta with
the higher number is out already, the badge in the README keeps showing that one until a version is higher.

## The first version with the program

Once, in this order, so that no guide or page names a command that doesn't work yet:

1. **`main` gets `site/install.sh`,** together with `site/build`, which puts it onto the website. Look whether
   `curl -fsSL https://ocswarm.com/install.sh` shows the script.
2. **`develop` gets the rest.** That publishes the first beta that has the program. Try the install command with it.
3. **[Homebrew's repository](#homebrew)** is made, and its first run writes the formula. Try `brew install briandilley/oc-swarm/oc-swarm`.
4. **`main` gets the guides and the website,** which name both ways.

## Fix a stable version

If `develop` has things that aren't ready, start from `main`:

```sh
git switch -c fix-something origin/main
```

Open the pull request to `main`. Its version comes out once it is merged. Then bring the fix back into `develop`:

```sh
git switch develop && git pull
git merge origin/main
git push origin develop
```

As long as that is missing, each run warns that `main` has something that `develop` doesn't. Guides and the website can go the same way,
if they shouldn't wait for the next version.

## If something fails

- **A check failed:** fix it on the same branch. The next push publishes both changes with the same number. If it only failed by chance, press
  **Re-run jobs > Re-run failed jobs**.
- **Publishing ended in the middle:** press **Re-run failed jobs**. It finishes the same version. Nobody gets a version before all its files are there.
- **`Say if it wasn't published` failed:** another job above it failed or was cancelled. Press **Re-run failed jobs**.
- **`Look what the names of the images are for` or `Say where the named images were built` failed:** the version is out and works. Only `gh attestation verify` doesn't know its images by name
  yet. Press **Re-run failed jobs**.
- **No Mac comes:** the job waits, and later versions of the same branch wait behind it. GitHub gives up after a day. A version never comes out without
  its files for Macs. Look at [githubstatus.com](https://www.githubstatus.com/), and run the failed jobs again later. If the run says that there is no
  `macos-26` any more, take a newer one in each file of `.github/workflows/` that names it.
- **It says something about workflows:** a later push changed the files in `.github/workflows`, and GitHub then doesn't let the run make a tag.
  That push gets the number.
- **A version has a serious problem:** publish the next one. A published version never changes and never goes away.

## Before the first version

Someone who may change the repository's settings does this once, in this order, and before any of these workflows get to `develop` or `main`.
All of it is under **Settings** at GitHub.

1. **General > Releases:** turn on **Enable release immutability**. A published version can't be moved or changed after that. It only counts
   for later versions, so do it first.
2. **General > Pull Requests:** leave only **Allow merge commits** on, and turn off **Allow squash merging** and **Allow rebase merging**. Those
   two make new commits, and `main` and `develop` then no longer know that they have the same changes.
3. **Rulesets > New ruleset > New branch ruleset:** name it `main and develop`, and set **Enforcement status** to **Active**. Under **Target
   branches**, choose **Add target > Include by pattern** for `main` and once more for `develop`. Turn on **Restrict deletions** and
   **Block force pushes**, and nothing else.
4. **Rulesets > New ruleset > New tag ruleset:** name it `versions`, set it to **Active**, and target `v*`. Turn on **Restrict updates**,
   **Restrict deletions** and **Block force pushes**. Leave **Restrict creations** off, because the workflow makes the tags.
5. **Environments > New environment:** make `beta`. Under **Deployment branches and tags**, choose **Selected branches and tags**, press **Add
   deployment branch or tag rule**, and enter `develop`. Make `stable` in the same way, with `main`. Neither needs a secret or a reviewer.
6. **Actions > General:**
   - Under **Actions permissions**, turn on **Require actions to be pinned to a full-length commit SHA**.
   - Under **Approval for running fork pull request workflows from contributors**, choose **Require approval for all external contributors**.
   - Under **Workflow permissions**, choose **Read repository contents and packages permissions**, and leave **Allow GitHub Actions to create
     and approve pull requests** off.

The first push to `develop` after that publishes `0.1.0-beta.1`.

**If that run stops at "Everyone can download the images",** GitHub has made the new packages private. Its documentation doesn't agree with
itself on whether it does. Only the owner of the account can change that, in a browser:

1. On your profile at GitHub, open **Packages**, and then `oc-swarm/server`.
2. Press **Package settings** on the right, and at the bottom, under **Danger Zone**, **Change visibility**.
3. Select **Public**, type the name of the package, and press **I understand the consequences, change package visibility**. That can't be undone.
4. Do the same for `oc-swarm/builder` and `oc-swarm/phones`.
5. Open the run again, and press **Re-run jobs > Re-run failed jobs**. Nothing was published before that.

### Turn on stable versions

First let npm take [stable versions of the plugin](#the-plugin-at-npm).

Until then, a push to `main` only gets the quick check. So guides, the website and tested code for OpenCode's plugin can already come from there.
Once the first stable version may come out, open **Settings > Secrets and variables > Actions > Variables > New repository variable**, and
make `STABLE_VERSIONS` with the value `on`. That alone publishes nothing. The next push to `main` does.

If `main` already is where you want it, open the newest run of **Publish** for `main` and press **Re-run jobs > Re-run all jobs**. Its first job
has to say `This will be 0.1.0`. If it still says that stable versions aren't turned on, push another commit to `main`.

## The install command

`curl -fsSL https://ocswarm.com/install.sh | sh` runs `site/install.sh`. It comes from `main` with the website, so a change on `develop` only counts
once it is on `main`. It has to work with every version that is out, also with those from before the change.

It asks GitHub without a login, and not at `api.github.com`, which only answers 60 times an hour for each address:

| What | From |
| --- | --- |
| The newest stable version | The repository's tags, as Git sees them. The highest number counts |
| The newest beta | `releases.atom`, in GitHub's order, because a [corrected number](#choose-a-higher-number) can be lower |
| Whether it is out, and its checksums | `oc-swarm-downloads.txt` of that release. Drafts and versions that aren't finished have none |

It trusts what someone trusts who clones the repository for the first time: GitHub, and everyone who may write here. The checksums are those of the
version's tag. `./release` compares both before a version comes out, and with immutable releases, nobody can change the file after that.
So the checksum finds a damaged or changed download. It doesn't help against someone who can publish a version.

`node --test site/tests/install.test.mjs` tries it against a stand-in for GitHub, also in Debian and Alpine if it runs on Linux with Docker. The
sh of macOS is only on a Mac, so run it there too after a change.
`./deploy/tests/host-macos` and `./deploy/tests/server-macos` try the scripts for a Mac as a host and a server, without changing the computer. The
second one needs a Mac. The first also runs on Linux, but only a Mac has the shell that runs these scripts there. The quick check runs both, and on GitHub's
Mac also `./deploy/tests/host-on-a-real-mac`, with the real launchd and sudo. That one changes the whole Mac, so don't run it on yours. **None
of them shows what macOS asks about the local network.** Try that by hand in a virtual machine after a change to where the
worker is, how it is signed or how it starts.

## Homebrew

`brew install briandilley/oc-swarm/oc-swarm` takes the formula from a repository of its own, `briandilley/homebrew-oc-swarm`. Its files are in
`site/homebrew` here. After a change there, copy them. Nothing does that by itself, because they run on people's computers.

Each hour, a workflow over there looks for a new version. If there is one, it checks that our workflow built its programs, installs it on macOS and
Linux, and commits the formula with GitHub's own token. So neither repository has a key for the other. Whoever could trick it would only get another
number and other checksums into the formula. It takes the newest stable version. As long as there is none, it takes the beta that came out last, or the
command wouldn't work at all. It passes over versions from before there was a program. After the first stable version, nobody gets a beta from Homebrew any more.

**To make that repository,** once the first version with the program is out:

1. Make a new public repository with the name `homebrew-oc-swarm`, without any files.
2. Copy everything in `site/homebrew` into it, with the hidden folder `.github`, and the file `LICENSE` from here. Push it to `main`.
3. Under **Settings > Actions > General**, turn on **Require actions to be pinned to a full-length commit SHA**, and choose **Read repository
   contents and packages permissions**.
4. Under **Settings > Rules > Rulesets**, make a branch ruleset for `main` with **Restrict deletions** and **Block force pushes**.
5. Open **Actions > Update > Run workflow**. After some minutes, there is a file `Formula/oc-swarm.rb`.

**If Homebrew stays behind,** look at **Actions > Update** over there. GitHub turns such a workflow off after 60 days in which nothing changed in
that repository, and writes an email before. Press **Enable workflow** then.

## Try all of it before it is out

`./check-install` builds two versions as GitHub does, and the server of a third one that goes wrong on purpose. Then it does what people do, from the
install command on, in new virtual machines. These have no internet. Stand-ins in `rehearsal/` answer as GitHub, the registries and the website.
It needs Linux with Docker, QEMU, KVM, Node and OpenSSL. It keeps what it built in `target/install`. Delete that folder after a change of the source. For the step that takes over a copy of the source, it
gets `0.1.0-beta.5` from the real GitHub, once.

`./check-install --from 0.1.0-beta.12` updates from a version that is really out to this source, on a computer with a server, a host, a sandbox
and a phone. It gets that version from GitHub and npm. Run it before a version that changes the database, the scripts or the parts of a version.
`MACHINE_DOCKER=29.10.2 ./check-install …` gives the computers that version of Docker instead of Debian's older one.

## Where the number is

Only in Git's tags, and in the plugin's package at npm. No file here has it, so please don't add one. `./version` says what a copy is:

| It says | That is |
| --- | --- |
| `0.1.0` | that version, perhaps with newer guides, website or pictures |
| `0.1.0+3.af79cc89` | three commits after it, at commit `af79cc89` |
| `0.1.0+changed` | that version, with changes in this copy |
| `0.0.0+af79cc89` | a commit from before the first version |
| `unknown` | a copy without Git, such as a ZIP file |

The server, the worker, the web pages and OpenCode's plugin show the same. Programs that were built for tests say `development`.

## What is protected, and what isn't

- **A version that you have can't change without you noticing.** `./update` never replaces a tag. If someone moved one at GitHub, it stops
  and says so.
- **Whoever gets a version for the first time can't notice.** They trust GitHub, and everyone who may write to this
  repository. With immutable releases, GitHub itself refuses to move a published version, also for maintainers.
- **Someone who takes over a maintainer's account can publish a new version** with anything in it, only by a push. Nothing here prevents that,
  so use a passkey or a second factor at GitHub.
- **Pull requests of others can publish nothing.** They run without secrets and can only read.
- **Only three jobs change what people get,** and only after a push to `develop` or `main`. **Publish** runs nothing but `./release`.
  **Publish the plugin at npm** runs only `plugin/npm/publish.mjs`. The website's job runs `site/build`, only on `main`, and that brings the
  install command too. Three more jobs may write, and start nothing that was built. Before **Publish**, one puts images into the registry, where
  nobody can find them by a name yet, and one signs where the files were built. After it, one signs the same for the names of the images.
- **To compare by hand:** the notes of each version name its full commit. `git rev-parse HEAD` says yours. Git works that number
  out from all files and their history, so two copies with the same number have the same source.

## OpenCode's plugin

### The plugin at npm

Each version also goes to npm as [`oc-swarm`](https://www.npmjs.com/package/oc-swarm), in the last job of the same run. If npm has a
problem, everything else is out already, and that job says what to do.

| Version | Its tag at npm |
| --- | --- |
| Stable | `latest` |
| Beta, as long as npm has no stable version | `latest`, because people would otherwise get the first beta for ever |
| Beta after that | `beta` |

- **There is no token or password for it.** npm trusts the workflow `publish.yml` of this repository in the environment `beta`. So don't
  rename either of them. Each package has a proof of the commit and the run that it was built by.
- **"npm doesn't show it yet":** npm took the version and still works on it, which can take an hour. Don't publish it again.
- **"npm didn't let this workflow publish":** this can be a short problem at npm, so run that one job again: in the run, move over **Publish the
  plugin at npm** and press the button with the two arrows. If it says the same again, npm doesn't know the workflow any more. It forgets a
  new one that publishes nothing within two days. Then set it up again. Someone with the account at npm runs this, and opens the links that it prints:

  ```sh
  npm login
  npm trust list oc-swarm
  npm trust revoke oc-swarm --id <id from the list>
  npm trust github oc-swarm --file publish.yml --repo briandilley/oc-swarm --env beta --allow-publish
  npm logout
  ```

  Then run that job again within two days.
- **Right before the first stable version,** do the same with `--env stable`, and without `revoke`. Otherwise it only comes out at GitHub.
  The job then says so, but doesn't fail. Set it up and run that one job again. If npm says that there is a workflow already, add the second one on the package's page at npm, under
  **Settings > Trusted publishing**.

### The plugin from Git

**A merge into `main` installs itself on people's computers.** OpenCode follows the newest commit of the branch, not the newest version. It
looks whenever its service starts and once a day, and asks nobody. That is also so before the commit has a number, and if its check fails
later. `develop` does the same for everyone who has betas. So only merge what may run on their computers at once, and never try something
out on these branches.

**At the first stable version,** delete "Until a stable version is out" under **Install it from Git** in [OpenCode](guide/opencode.md#install-it-from-git),
and say under **Choose which versions you get** only that `oc-swarm@beta` doesn't work yet. npm's tag `beta` is still at the very first beta
then. Delete that too once the next beta is at npm. The commands stay the same.
