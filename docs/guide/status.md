# What works today

OpenCode Swarm is young. Large parts have thorough tests with real servers, containers, virtual machines and OpenCode. But tests use
stand-ins for services that need someone's own account. This page says which is which.

## Tried for real

- The server and hosts on Linux with an x86 processor, with sandboxes in Docker and in QEMU
- Installing betas on Ubuntu 22.04 with an x86 processor, in a virtual machine with the real downloads: the server, a host and a sandbox.
  Server and host came back after a restart of the computer
- Updating that server and its host to a newer beta with the real downloads, also after both were built from source. The sandbox went on,
  and its files, the account and the sign-in stayed
- The same without the internet: installing a server and a host from a folder with everything, and updating both from a newer one
- `./deploy/host` on Debian 13, with everything built there: a new host, updates, and removing it
- The published server for ARM processors, and a host that was built there, on a Mac with Apple silicon and Docker Desktop. The AI was
  a stand-in. Sandboxes on a Mac are Linux containers
- `oc-swarm host` on one Mac with Apple silicon, macOS 15 and Docker Desktop 4.15: a new host, an update, going back from a version that
  doesn't start, and removing it. The sandbox and its agent went on. The server ran on the same Mac, its versions were made up, and
  the AI was a stand-in
- The service that starts the worker on that Mac, also again after a crash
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
- Going back by itself if a new version of the server or of a host can't start. These versions were made up for the test
- Updates of the plugin, by itself or with a command. They were tested with a Git repository on the same computer instead of GitHub
- OpenCode Mobile on an iPhone, which was tried by hand with a stand-in for the swarm

## Not tried yet

- Installing a stable version, or updating to one. None is out yet
- Linux computers with an ARM processor, as a server or a host. Each version has downloads for them. Of those, only the server has run, and
  only on a Mac
- `./deploy/host` on Fedora and other systems with SELinux, and with Docker as a snap
- A restart of a Mac that is a host, a Mac with a server on another computer, and `oc-swarm host` on a Mac with a published version
- A database's client through the proxy, with a Mac as the host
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
