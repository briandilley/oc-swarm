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

To see changes to the web pages as you make them, start the server with `./deploy/start`. Then run `npm install` and
`npm run dev` in `web/`, and use Chrome or Firefox.

## Pull requests

GitHub runs the quick part of `./check` for every pull request and every push to `main`: formatting, linting, types, the guides, and
the tests that need no sandboxes. It has no secrets and can only read. It leaves out the tests of sandboxes, sessions, virtual machines
and the web pages, so say in the pull request which of those you ran. Before a version comes out, `./release` runs all of them.

## Releases

Maintainers publish betas and stable versions with one command. See [Release a version](docs/releasing.md).

## The design

- [Server architecture](docs/architecture.md): the parts, and how they work together
- [Architecture decisions](docs/adr/): why it is that way
- [Glossary](GLOSSARY.md): what each word means here
- [Requirements](docs/requirements.md): what it has to do, and the limits on what anyone may see
- [Interactive walkthroughs](docs/concepts.html): download the repository and open the file in a browser
- [What stock OpenCode can do](docs/research/opencode-feasibility.md): what worked, and where its plugin API has limits

Ideas and problems go into [GitHub Issues](https://github.com/briandilley/oc-swarm/issues).
