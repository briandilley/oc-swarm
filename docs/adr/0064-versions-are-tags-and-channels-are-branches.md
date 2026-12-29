# Versions are tags, and channels are branches

> [ADR 0065](0065-develop-publishes-betas-and-main-stable-versions.md) replaces some of this: which branches there are, how versions come
> out, and what counts as newer. Those parts are marked. The rest still counts.

People choose between stable versions, betas and `main`. Their copy of the repository updates itself with `./update`, which
`./deploy/upgrade` runs too. Copies out there will go on looking for versions in the way that we choose now, so it is hard to change.

**A version is an annotated tag** on a commit of `main`, such as `v0.1.0-beta.1`. No file has the number. So a stable
version is a second tag on the same commit as its beta, and what the beta's check showed still counts. With the number in a file, a
stable version would be a new commit that nobody has tested. The cost is that a build needs to be told its number, because Docker
doesn't get Git's folder. `./version` works it out, and `deploy/` passes it on.

**A channel is a branch,** `stable` or `beta` (replaced: `main` or `develop`), which only ever moves forward to a version. What a copy follows is the branch that it is
on. We decided against a setting, because it could say something else than what is there. Git's own commands work too, such as
`git clone --branch stable` and `git pull`.

**Older means an earlier commit** (replaced: a copy only moves to what has everything that it has)**.** Whoever changes from `main` to `stable` usually has something newer. They keep it, and
get the first stable version that comes after it. An older server can't use a newer database, so going back needs `--older`.

**The source goes back together with the server.** `./deploy/start` and `./deploy/backup` are part of a version. So the server's image says in a
label which commit it is from, and a failed upgrade returns to that one. The label also works after a power cut, when nobody
remembers what was there before.

**What a commit contains says which version it is.** Not the number of a version, because a commit can correct it: `0.2.0-beta.1` may come
after `0.3.0-beta.1`. Not dates either. `git describe` goes by them, and finds another version or counts wrong after some rebases, or if a
clock was wrong. Even ranges such as `v0.1.0..HEAD` can have too many commits then. So `./version`, `./release` and the plugin compare
complete lists of commits. With 900 commits and 300 versions, that takes about as long as before.

## Consequences

- (Replaced) Nothing may be merged into `stable` or `beta`, and only `./release` moves them.
- (Replaced) A fix for a stable version goes through `main` and a beta like everything else.
- There are no branches for older versions.
- `./deploy/upgrade --without-update <folder>` always has to work. Older versions of that script start newer ones with it.
- The tag is what a copy recognizes a version by. Nothing is signed yet, see [Release a version](../releasing.md).
