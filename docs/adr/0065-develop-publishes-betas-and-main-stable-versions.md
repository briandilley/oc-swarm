# develop publishes betas, and main stable versions

[ADR 0064](0064-versions-are-tags-and-channels-are-branches.md) had one branch for all work, and a maintainer who published
each version by hand. Versions then came out rarely, and `main`, which everybody gets by default, had half finished things in it. This
replaces those parts. A version is still a tag, and no file has its number.

**Work goes to `develop`, and each push there that changes code publishes a beta.** `main` only has what is meant to be stable, and each push
there publishes a stable version. It is GitHub's default branch, so whoever chooses nothing gets stable versions. The planned branches
`beta` and `stable` never existed.

**What a copy gets is the newest version of its branch that is out, not the branch's newest commit.** The checks of that one may still run, and
GitHub can't hold a push back until they end. A version is out once it has a tag and its release is public. `./version --newest` is the one
place that knows this. If GitHub doesn't answer, it says so instead of guessing.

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

The last job of the workflow makes a draft with all files, gives the images their names, makes the tag, and then shows the release. Each step
can run again.

The tag has the checksum of each download, and servers and hosts trust only that. So the tag decides: once it is there, a run that goes on takes
the checksums from it and the files from the draft, and never what was built again. Before that, everything can still be replaced. Checksums
only get into the tag from the file of the build, line by line in a fixed form, and nothing else in the tag comes from commits or tickets.

A run can end between the tag and the release. That tag isn't a version yet, so nobody gets it, and the next version's notes begin at the one
before it. Its number stays used.

- GitHub's own token may only push a tag if some branch has the same workflows at its newest commit. If a later push changed them
  meanwhile, publishing fails, and that push gets the number instead.
- The same token may not name a commit for a release at all if its workflows differ from those on `main`. So the draft names none, and the
  tag decides.
- We decided against a key that may do more, because everyone who can change a workflow could use it.

## `main` can wait

Guides, the website and OpenCode's plugin come from `main`, also before the project wants a stable version. So `main` publishes versions only if
the repository's variable `STABLE_VERSIONS` is `on`. Without it, a push gets the quick check, and nothing else happens. If someone forgets
to set it, nothing comes out by accident.

## Consequences

- Only a push to one of the two branches of this repository can publish. Pull requests run without secrets and can only read.
- Whoever may push to `develop` or `main` can publish, without a second person who looks at it.
- If a stable version comes out while a beta is being checked, that beta keeps the number that it had, such as `0.1.0-beta.9` after `0.1.0`.
  Nothing goes by the order of numbers, so this does no harm.
- Notes come from the titles of the tickets that commits name. Nobody edits them before they are out.
