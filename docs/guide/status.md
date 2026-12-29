# What works today

OpenCode Swarm is young. Large parts have thorough tests with real servers, containers, virtual machines and OpenCode. But tests use
stand-ins for services that need someone's own account. This page says which is which.

## Tried for real

- The server and hosts on Linux with an x86 processor, with sandboxes in Docker and in QEMU
- `./deploy/host` on Debian 13, with everything built there: a new host, updates, and removing it
- OpenCode 2.6.7 on Linux and macOS, with the plugin
- Installing the plugin from GitHub with one command, on Linux
- Building and trying a newer OpenCode version from the real npm registry
- Sign-in with Keycloak, Authentik and Authelia
- Previews and phones behind Caddy and nginx
- Requests to a small model in a real Ollama through the server, with tools, but not yet a whole agent's work

## Tested, but only with a stand-in

Please tell us in an [issue](https://github.com/briandilley/oc-swarm/issues) if you try one of these, whether it works or not.

- **An agent in the swarm with a real AI.** That goes for API keys, for Claude and ChatGPT plans, and for shared local models
- Connecting a real GitHub account
- Updating to a stable version or a beta. None has been published yet
- Updates of the plugin, by itself or with a command. They were tested with a Git repository on the same computer instead of GitHub
- Downloading a version instead of building it, on x86 and from a registry on the same computer
- OpenCode Mobile on an iPhone, which was tried by hand with a stand-in for the swarm

## Not tried yet

- Servers and hosts with an ARM processor
- `./deploy/host` on Fedora and other systems with SELinux, and with Docker as a snap
- A Mac with Apple silicon as a host, or the service for Macs. Sandboxes on a Mac are Linux containers
- OpenCode Mobile on Android
- OpenCode Desktop. It doesn't load the plugin

## Planned

- [Mac tools for building iPhone apps](https://github.com/briandilley/oc-swarm/issues/51)
- [Windows computers as hosts](https://github.com/briandilley/oc-swarm/issues/52) and
  [Windows virtual machines](https://github.com/briandilley/oc-swarm/issues/58)
- [Sandboxes that connect to each other](https://github.com/briandilley/oc-swarm/issues/62)
- [The swarm's health over time](https://github.com/briandilley/oc-swarm/issues/65)

## Known limits

- **There is no limit on disk space for a sandbox.** The pages show how much each uses.
- The web pages list your 200 newest sessions.
- `/models` in OpenCode leaves out AI services that don't list their models. There is
  [a way around it](opencode.md#change-the-model).
