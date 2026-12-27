# OpenCode Swarm

Run coding agents on machines you control from one [OpenCode](https://opencode.ai/) client.

**Status: early development.** You can start the central server, set up an
administrator and sign in, but it can't manage hosts or run agents yet. There
is no plugin.

## How it would work

Riley works locally in OpenCode and sends a test run to a shared Linux
machine. Before launch, Riley reviews the task, repository, model, and
permissions. The remote agent runs in its own sandbox. Riley can check its
progress, review a diff, or answer a permission request from the same
terminal. Closing the laptop leaves the remote task running.

The first deployment should fit on one Linux machine. Administrators can
add machines over a VPN and decide who can use each machine or shared
model. Users keep their own accounts, credentials, and workspaces.

## Run the server

You need Docker with Compose. This builds the server, starts it with PostgreSQL
and waits until both are ready:

```sh
./deploy/start
```

The first time, it also prints a link for creating the administrator. The link
works once, for one hour.

The server is at `http://localhost:8080`, and only this computer can reach it.
Set `SWARM_PORT` to use another port. To let others connect, put an HTTPS proxy
in front and set `SWARM_URL` to the address people will use. After updating the
source, run `./deploy/start --build`.

## Work on the code

You need Rust and Docker. Run `./check` for formatting, linting and tests.

## Explore the design

- [Interactive walkthroughs](docs/concepts.html) — open `docs/concepts.html`
  locally in a browser to try access rules, sandbox sharing, and task setup.
- [Server architecture](docs/architecture.md) — the parts, where they run, and
  the order we plan to build them
- [Launch requirements](docs/requirements.md) — workflows, security boundaries,
  and open decisions.
- [OpenCode feasibility tests](docs/research/opencode-feasibility.md) — what
  worked with stock OpenCode and where the plugin APIs have limits.
- [Glossary](GLOSSARY.md) and [architecture decisions](docs/adr/) — project
  terminology and the reasoning behind the design.

OpenCode Swarm is an independent project. The existing
[`opencode-swarm` npm package](https://www.npmjs.com/package/opencode-swarm)
belongs to a different project.
