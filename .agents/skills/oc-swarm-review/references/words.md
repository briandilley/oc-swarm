# Guides, website and words

`node docs/check.mjs` finds dead links and pictures in the README, `CONTRIBUTING.md`, the guides and the website, commands in `tui.tsx` that no guide
names, and a few settings of `deploy/start`. It is in CI. **Everything below is not.**

## Did the words change with the code?

A change isn't done until they match, in the same pull request (`AGENTS.md`, "Documentation"). Search the base for the old wording and numbers:
`git grep -n '<words>' origin/<base> -- README.md docs site plugin/src web/src`.

| Changed | Guide in `docs/guide/` |
| --- | --- |
| `plugin/` | `opencode.md`, and `updates.md` for its updates |
| Sessions, sandboxes, files, terminals, previews, GitHub | `sessions.md` |
| AI keys and plans | `ai.md` |
| Shared models | `shared-models.md` |
| Phones | `phone.md` |
| Accounts, groups, sign-in, usage, audit log | `people.md` |
| Hosts, networks, limits, sleep | `hosts.md`, `virtual-machines.md`, `directly-on-a-host.md`, `mac.md` |
| `deploy/`, settings | `server.md`, `domain.md`, `backups.md`, `updates.md` |
| The first steps of any of these | `setup.md`, README "Install" and "Your first agent", website "install" |
| What is kept apart, who sees what | `how-it-works.md` |

- **New settings** that `deploy/start` doesn't read as `${SWARM_…:-` and commands outside `tui.tsx` aren't checked by anything. Look for them.
- **Exact words:** what a guide says in bold has to be on the screen like that.
- **Numbers and commands** are often in several places: how much is downloaded, limits, OpenCode's version, the install command.
- **`status.md`:** each claim has to be something that was really tried. A stand-in isn't real. The website's "What works today" has to say the same.
- **Guides** say how it is now. Reasons go into an ADR, and parts and protocols into `docs/architecture.md`. A decision that is hard to take
  back and has no ADR is a question for the author. A new ADR is linked in `docs/architecture.md`, and nothing checks links in ADRs.
- **Pictures:** if a page or OpenCode looks different and a picture shows that part, was it taken again? Look at it.
- **Untrue now:** search for sentences that the change makes false, also in pages and comments.

## The website

`site/index.html` is written by hand. A push to `main` publishes it.

- It says only what the README and guides say, in the same words, and loads nothing from other servers.
- Somebody has to look at it on a phone's width and a wide one, by day and by night. The description says who did. If it is safe to run
  (step 1 of the skill), build it with `site/build <folder>` outside the repository, open it at 390 and 1440 pixels and on both
  sides of each changed breakpoint, in both color schemes and with a phone emulated. Scroll once, so that late pictures load. Compare
  `document.documentElement.scrollWidth` with the width. **Look at the pictures**, and check what a drawing says: which part connects to which.
- The same picture or text may be there twice, for wide and narrow screens. Do both say the same?
- Changed bees or headline: `site/preview.png` too.

## Words

- `GLOSSARY.md` has a word for each thing, with "_Avoid_" lists. Often mixed up: host and machine, session and sign-in, account, sub-agent and
  subagent, plan. New ideas need an entry.
- Texts for people say what happened, why, and what they can do, in plain words. "Can't tell" isn't "no".
- Alex and Riley are the examples. Nothing private: the repository is public.
- Commits name their ticket on a line of its own, `Refs #12`, because the notes of a version come from that. No closing keywords.
