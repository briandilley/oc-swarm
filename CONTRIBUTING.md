# Work on the code

You need Rust with `rustup`, Node 24 or newer and Docker.

```sh
./check
```

This runs formatting, linting and all tests, and takes a while. Tests of virtual machines only run on Linux with QEMU and
`/dev/kvm`. Elsewhere, `./check` ends by saying that it skipped them. The tests of sandboxes, sessions and the plugin use
containers, and there run a second time with virtual machines. To do that yourself for one of them, set
`SWARM_TEST_BACKEND=qemu`.

| Folder | What is in it |
| --- | --- |
| `crates/server` | The central server, in Rust |
| `crates/worker` | The program on each host, in Rust |
| `crates/helper` | The program in each sandbox, in Rust |
| `agent` | The agent daemon, in TypeScript with OpenCode's SDK |
| `plugin` | The plugin for OpenCode, in TypeScript |
| `web` | The web pages, in TypeScript with React and Mantine |
| `deploy` | Scripts and containers for running all of it |
| `site` | The [website](https://ocswarm.com/), in plain HTML and CSS |

OpenCode installs `plugin` by itself, from npm or straight from Git, and without a build. So it can't use files outside of its folder, and its
`package.json` can't have a script such as `build` or `prepare`, for which npm would install everything that development needs.

To see changes to the web pages as you make them, start the server with `./deploy/start`. Then run `npm install` and
`npm run dev` in `web/`, and use Chrome or Firefox.

`./check` consists of parts. `./check --parts` lists them, and `./check --part rust` runs only that one, after `./check --part build`.

## Pull requests

Start your branch from `develop`, and open the pull request to `develop`. `main` is what people get by default, and has only stable versions.

```sh
git clone --branch develop https://github.com/briandilley/oc-swarm.git
```

GitHub runs the quick part of `./check` for every pull request and every push to `develop` and `main`: formatting, linting, types, the
guides, and the tests that need no sandboxes. It has no secrets and can only read. It leaves out the tests of sandboxes, sessions, virtual
machines and the web pages, so say in the pull request which of those you ran. All of them run before a stable version comes out.

If you use a coding agent, ask it to review your branch with the skill `oc-swarm-review` before you open the pull request, and again after
larger changes. It knows this project's rules, and names the tests that GitHub leaves out. It works for pull requests of others too, and
only posts something if you ask for that. It misses things, so it doesn't replace tests or a person's review.

## The website

It is one page without a framework, and takes its pictures from `docs/pictures`. Phones and tablets get `swarm.svg` as HTML that shows the
same, because its text would be too small there. To see it, put it into a folder, and open
`target/site/index.html` in a browser:

```sh
site/build target/site
node docs/check.mjs
```

The second command finds dead links. It also compares the table in the section "Compare" with the one in [Compared with
others](docs/guide/compared.md): change both together, and set the date on both once you read the sources again. A push to `main` publishes
the page at [ocswarm.com](https://ocswarm.com/). What is only on `develop` shows there once `main` moves on.

The bee is in `docs/pictures/mascot.svg`, and with its friends in `docs/pictures/bees.svg`. On the page, the bees rest for people whose
system asks for less motion.

If the bees or the headline change, also take the picture again that other pages show with a link to the website.
This needs `npm ci` and `npx playwright install chromium` in `web/` once:

```sh
cd web
npx playwright screenshot --viewport-size=1200,630 "file://$PWD/../site/preview.html" ../site/preview.png
```

## Releases

Each push to `develop` that changes code publishes a beta, and each one to `main` a stable version. Name the ticket on a line of its own in the
commit's message, such as `Refs #12`, because the notes come from that. See [How versions come out](docs/releasing.md).

## The design

- [Server architecture](docs/architecture.md): the parts, and how they work together
- [Architecture decisions](docs/adr/): why it is that way
- [Glossary](GLOSSARY.md): what each word means here
- [Requirements](docs/requirements.md): what it has to do, and the limits on what anyone may see
- [Interactive walkthroughs](docs/concepts.html): download the repository and open the file in a browser
- [What stock OpenCode can do](docs/research/opencode-feasibility.md): what worked, and where its plugin API has limits

Ideas and problems go into [GitHub Issues](https://github.com/briandilley/oc-swarm/issues).
