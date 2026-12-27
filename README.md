# OpenCode Swarm

Run coding agents on machines you control from one [OpenCode](https://opencode.ai/) client.

**Status: design and feasibility testing.** This repository contains the
requirements, interactive walkthroughs, and integration findings. There is
no installable plugin or server yet.

## How it would work

Riley works locally in OpenCode and sends a test run to a shared Linux
machine. Before launch, Riley reviews the task, repository, model, and
permissions. The remote agent runs in its own sandbox. Riley can check its
progress, review a diff, or answer a permission request from the same
terminal. Closing the laptop leaves the remote task running.

The first deployment should fit on one Linux machine. Administrators can
add machines over a VPN and decide who can use each machine or shared
model. Users keep their own accounts, credentials, and workspaces.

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
