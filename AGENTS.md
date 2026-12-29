## Before implementation

Before writing application code, discuss the server-side architecture with
the user and agree on the design. Treat the current requirements and diagrams
as inputs to that discussion.

## Branches

Work goes to `develop`, not to `main`. Start each branch from `develop`, and open pull requests to it. Each push to `develop` that changes code
publishes a beta, and each push to `main` a stable version. So never push to either, tag or release without being asked.
A change of only the guides or the website may go to `main` at once. Then merge `main` back into `develop`.
See [How versions come out](docs/releasing.md).

## OpenCode comes first

People who write code do it in OpenCode, so it's the main interface. The web page is for administration, for setting things up once,
and for checking on agents from a phone or another computer. Whatever someone needs while coding has to work in OpenCode, with its
own commands, keys and looks. Guides explain it there first.

## Documentation

People read `README.md`, `docs/guide/` and the website in `site/`. A change isn't done until they match it, in the same commit or
pull request:

- **What people see or do changed** (a page, a button, a command, a setting, a limit): change its guide. Use the exact words from the
  screen.
- **Something new:** put it where its reader looks for it, and link it from `docs/guide/README.md`. Only what sets the swarm apart goes
  into `README.md` and onto the website.
- **Always keep the website up to date.** [ocswarm.com](https://ocswarm.com/) is `site/index.html`, written by hand, and nothing updates
  it by itself. With every change to the README or a guide, look whether the website says the same thing, and change it in the same
  commit. Look above all at its install steps, commands, AI services, and "What works today", which has to match
  `docs/guide/status.md`. A push to `main` publishes it, so a change that is on
  `develop` shows once `main` moves there.
- **What belongs on the website:** only what the README and the guides say too, in the same words, with links to them for the rest. It
  uses their pictures and loads nothing from other servers. Only phones and tablets get the drawing of a swarm as HTML instead, so when
  `docs/pictures/swarm.svg` changes, change that too. After a change, look at it on a phone's width and a wide one, by day and
  by night.
- **A page or OpenCode looks different:** take its picture again, with `npm run pictures` in `web/`, or `plugin/pictures/run`. Look at the
  picture before you commit it.
- **Something was tried for real, or a limit went away:** change `docs/guide/status.md`. Never claim more there than was tried.

Guides say how things are now, not how they were. Reasons go into `docs/adr/`, parts and protocols into `docs/architecture.md`.
`node docs/check.mjs` finds dead links and missing pictures, also on the website, and commands and settings that no guide names.
`./check` runs it too.

## Agent skills

### Reviews

`.agents/skills/oc-swarm-review` checks a change against this project's own rules. Use it:

- **Before you open a pull request,** on your branch. Fix what it finds, or say in the description why not.
- **After larger changes to an open pull request,** such as after a review. Not for a typo.
- **For someone else's pull request,** when a person asks for a review. Show them the result. Only post it if they ask for that.

Someone who didn't write the change sees more, so give it to an agent with a fresh context if you can. It doesn't replace tests or a
person's review. After a change to the skill, see `docs/agents/review-evals.md`.

### Issue tracker

Specs and tickets live in GitHub Issues, managed with `gh`. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default labels, each named after its role. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one glossary and one set of architecture decisions. See `docs/agents/domain.md`.

Use Alex and Riley for example users in project docs, diagrams, and examples.
