# develop publishes betas, and main stable versions

[ADR 0064](0064-versions-are-tags-and-channels-are-branches.md) had one branch for all work, and a maintainer who published
each version by hand. Versions then came out rarely, and `main`, which everybody gets by default, had half finished things in it. This
replaces those parts. A version is still a tag, and no file has its number.

**Work goes to `develop`, and each push there that changes code publishes a beta.** `main` only has what is meant to be stable, and each push
there publishes a stable version. It is GitHub's default branch, so whoever chooses nothing gets stable versions. The planned branches
`beta` and `stable` never existed.

**What a copy gets is the newest tag of its branch, not the branch's newest commit.** The checks of that one may still run, and GitHub can't
hold a push back until they end. `./version --newest` is the one place that knows this.

**Each number comes from Git alone.** It is the next patch after the newest stable version, unless a commit since then has the line
`Next version: 0.2.0`. Both branches use the same rule. So `main` gets the number that its betas were for, and nothing has to be agreed
between them. We decided against reading kinds of changes out of messages, such as `feat:`, because one wrong word would choose a number.

**`main` moves to a commit that was a beta.** Then the stable version has the same source that people tried. A merge commit from GitHub's
button works too, and so does a fix that starts from `main`. Afterward, `main` has something that `develop` lacks, so it has to be merged back.

**The complete check only runs for stable versions.** It needs virtual machines and many computers at once. A beta comes out after the quick
check, so it reaches people soon, and can have a mistake that only the complete one finds.

## Newer means to have everything

A fix on `main` can come out after a beta that lacks it, while the beta has things that the fix lacks. Then neither is newer than the
other. A server's database may already fit only the beta. So `./update` moves a copy only to something that has everything the copy has,
and otherwise leaves it as it is.

## Nobody gets half a version

The last job of the workflow makes a draft with all files, then the tag, and then shows the release. Everything looks for the tag, so nothing
is visible before all files are there. Each step can run again.

- GitHub's own token may only push a tag if some branch has the same workflows at its newest commit. If a later push changed them
  meanwhile, publishing fails, and that push gets the number instead.
- The same token may not name a commit for a release at all if its workflows differ from those on `main`. So the draft names none, and the
  tag decides.
- We decided against a key that may do more, because everyone who can change a workflow could use it.

## Consequences

- Only a push to one of the two branches of this repository can publish. Pull requests run without secrets and can only read.
- Whoever may push to `develop` or `main` can publish, without a second person who looks at it.
- If a stable version comes out while a beta is being checked, that beta keeps the number that it had, such as `0.1.0-beta.9` after `0.1.0`.
  Nothing goes by the order of numbers, so this does no harm.
- Notes come from the titles of the tickets that commits name. Nobody edits them before they are out.
