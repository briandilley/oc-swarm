# Release a version

For maintainers. There are two kinds of versions, and everybody builds both from source.

- **Beta**, such as `0.1.0-beta.2`: a commit of `main` that passed the full check.
- **Stable version**, such as `0.1.0`: a beta that ran for some days without a serious problem. It is the same commit
  with a second name, so nothing changes between the two.

## Before the first release

1. On GitHub, open **Settings**, and turn on **Enable release immutability** under **Releases**. A published version can't be moved
   to another commit after that. It only counts for versions that are published later, so do it first.
2. In the same settings, add rules for the branches `main`, `beta` and `stable` that forbid force pushes and
   deleting them. `./release` never needs either.
3. Sign in with GitHub's program: `gh auth login`.
4. Look at `git config user.email`. Everybody can read the name and address in a version.

## Publish a beta

```sh
git switch main && git pull
./release beta
```

This does the following, and you can end it at any time:

1. It stops unless this copy is on `main`, has no changes, and its commit is on `main` at GitHub.
2. It runs the full check, which can take an hour or more. It doesn't repeat that for a commit that has passed.
3. It writes notes from the tickets that commits since the last version name with `Refs #12`, and opens them in your
   editor. Tickets that are still open have a part of their own. In the terminal, it lists commits that name no ticket.
4. It shows the version, the commit, your name and address, and the notes. **It publishes only if you type `yes`.**
5. It pushes the tag, makes the page at GitHub, and moves the branch `beta`. Only that last step gives the version to people.

If something ends it, run the same command again. If the tag was pushed already, it finishes that version first.

The number goes up by itself: `0.1.0-beta.2` follows `0.1.0-beta.1`, and `0.2.0-beta.1` follows the stable version
`0.1.0`. For another one, say which version the beta is for: `./release beta 0.1.1`.

### The check needs Linux

`./release` runs `./check --complete`, which needs Linux with QEMU and `/dev/kvm`. On another computer it stops at once, because it
would leave out the tests of virtual machines. From there, use a command that runs all of it on a Linux computer:

```sh
SWARM_RELEASE_CHECK='your-command' ./release beta
```

The command has to test exactly this commit, and has to fail if anything failed or was left out. `./release` can't tell.

## Publish a stable version

```sh
./release stable
```

This takes the newest beta. For an older one, name it: `./release stable 0.1.0-beta.1`. The check doesn't run again, because
the beta passed it with the same commit. The notes have everything since the last stable version. It shows for how many days
the beta has been out, and you decide whether that is enough.

A serious problem in a beta? Fix it on `main` and publish the next beta. A published version never changes and never goes away.

## Where the number is

Only in Git's tags. No file has it, so please don't add one. `./version` says what a copy is:

| It says | That is |
| --- | --- |
| `0.1.0` | exactly that version |
| `0.1.0+3.af79cc89` | three commits after it, at commit `af79cc89` |
| `0.1.0+changed` | that version, with changes in this copy |
| `0.0.0+af79cc89` | a commit from before the first version |
| `unknown` | a copy without Git, such as a ZIP file |

The server, the worker, the web pages and OpenCode's plugin show the same. Programs that were built for tests say `development`.

## What is protected, and what isn't

- **A version that you have can't change without you noticing.** `./update` and `./release` never replace a tag. If someone
  moved one at GitHub, they stop and say so.
- **Whoever gets a version for the first time can't notice.** They trust GitHub, and everyone who may write to this
  repository. With immutable releases, GitHub itself refuses to move a published version, also for maintainers.
- **Someone who takes over a maintainer's account can publish a new version** with anything in it. Nothing here prevents that, so use a
  passkey or a second factor at GitHub. `./update` only refuses commits that aren't on `main`, or that nobody named a version.
- **Nothing is signed by us.** If your Git signs tags, that isn't used, because nobody's copy would check it.
- **To compare by hand:** the notes of each version name its full commit. `git rev-parse HEAD` says yours. Git works that number
  out from all files and their history, so two copies with the same number have the same source.

## OpenCode's plugin

**A merge into `main` installs itself on people's computers.** OpenCode follows the newest commit of the branch, not the newest version. It
looks whenever its service starts and once a day, and asks nobody. That is also so before the commit has a number, and if its check fails
later. `develop` does the same for everyone who has betas. So only merge what may run on their computers at once, and never try something
out on these branches.

**At the first stable version,** delete the sentence "No version is out yet" under **Change the address** in
[OpenCode](guide/opencode.md#change-the-address). The commands stay the same.
