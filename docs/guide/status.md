# What works today

OpenCode Swarm is young. Large parts have thorough tests with real servers, containers, virtual machines and OpenCode. But tests use
stand-ins for services that need someone's own account. This page says which is which.

## Tried for real

- The server and hosts on Linux with an x86 processor, with sandboxes in Docker and in QEMU
- The [program `oc-swarm`](setup.md#1-install-the-server) with everything as it was published in 0.1.0-beta.11, on new computers with
  Ubuntu 24.04 and an x86 processor. They were virtual machines. The install command, the server, a second person, a host on another
  computer, `oc-swarm status` and `oc-swarm backup` worked as the guides say
- `oc-swarm adopt` there, for a server and its host from a copy of the source with 0.1.0-beta.10, and then `oc-swarm update` to beta.11. The
  people, the host, a sandbox with its file, and the server's fingerprint stayed
- `oc-swarm update` from 0.1.0-beta.11 to beta.12 on such a computer that was server and host. The program brought itself, the server and the
  host to the new version. The server was away for about 4 seconds, and the sandbox went on. No agent was at work
- `oc-swarm restore` on the same computer, in place of its server and after all data of the server was deleted. Also `oc-swarm host --remove`, and
  `oc-swarm remove` with the data kept and without
- Installing the program with Homebrew on macOS and Linux, each with an Intel and an ARM processor, on GitHub's computers
- The install command on two real Macs, one with Intel and one with Apple silicon, and then only `oc-swarm --version` and `oc-swarm status`
- From a [copy of the source](from-source.md): installing betas on Ubuntu 22.04 with an x86 processor, in a virtual machine with the real downloads: the server, a host and a sandbox.
  Server and host came back after a restart of the computer
- Updating that server and its host to a newer beta with the real downloads, also after both were built from source. The sandbox went on,
  and its files, the account and the sign-in stayed
- The same update with `sudo`, from beta.5 to beta.6, also of a server that was started with `sudo`
- The same without the internet: installing a server and a host from a folder with everything, and updating both from a newer one
- `./deploy/host` on Debian 13, with everything built there: a new host, updates, and removing it
- The published server for ARM processors, and a host that was built there, on a Mac with Apple silicon and Docker Desktop. The AI was
  a stand-in. Sandboxes on a Mac are Linux containers
- `oc-swarm host` on one Mac with Apple silicon, macOS 15 and Docker Desktop 4.15: a new host, an update, going back from a version that
  doesn't start, and removing it. The sandbox and its agent went on. The server ran on the same Mac, its versions were made up, and
  the AI was a stand-in
- The service that starts the worker on that Mac, also again after a crash
- [macOS's question about the local network](mac.md#if-macos-keeps-the-host-out-of-the-network), in a virtual machine with macOS 15.6.1, with the server in
  another one: a new host, the first update from the published beta.14, the next one without a question, going back from a version that doesn't start,
  **Don't Allow** and turning it on later in System Settings, a restart with beta.14, and another account at the screen while the host's user
  wasn't signed in. Docker was a stand-in, the newer versions were made up, and their script ran directly instead of through `oc-swarm update`
- OpenCode 2.6.7 on Linux and macOS, with the plugin. 2.7.0 only in automatic tests on Linux
- Installing the plugin with one command, from npm on a Mac and on Linux, and from GitHub on Linux. The one from npm on Linux also connected to
  a server with the same published version
- Updating the plugin from beta.11 to beta.12 from npm on Linux, by itself and with `opencode plugin update`
- Building and trying a newer OpenCode version from the real npm registry
- Installing a system package of Debian from its real servers, as root in a sandbox in Docker on Linux. It worked there, and still did after
  the sandbox had gone to sleep and woke up again. A test did that, and didn't wait for the sleep
- Sign-in with Keycloak, Authentik and Authelia
- Previews and phones behind Caddy and nginx
- A preview next to a session's conversation in Chromium on Linux: a plain HTML page, a new React project with Vite, and a new Expo
  project's web version. Changes of the code appeared by themselves in the last two
- Sharing a preview with someone else through its link, in Chromium on Linux
- **An agent in the swarm with a real Claude plan,** in Docker on Linux with 0.1.0-beta.21. It wrote and ran programs, went on after it was
  stopped with Esc, and [worked without asking](opencode.md#let-an-agent-work-without-asking) in one session. It built a small web page and
  kept it running, and installed a system package with `apt-get` that was still there after its sandbox was stopped and started
- A real ChatGPT plan, signed in from OpenCode on macOS: its models appeared, and an agent answered several times and used tools
- [A real GitHub account](opencode.md#choose-a-repository), connected on the web page, with the private repository of an organization: an agent cloned it, pushed a branch and
  opened a draft pull request, without a login of its own. In a separate sandbox that wasn't allowed to use the account, it got the
  repository, but `gh` wasn't signed in
- [OpenCode Mobile](phone.md) on a real iPhone: adding it, working with that agent, and a notification on the locked phone that opened the
  session. A video, a PDF and a text file arrived, and the agent took pictures out of the video and described them. A video of more than 200 MB was
  refused, and the web page said why
- That web page next to its session's conversation, in Safari on the iPhone, after Safari had asked about its certificate in a tab
- Requests to a small model in a real Ollama through the server, with tools, but not yet a whole agent's work

## Tested, but only with a stand-in

Please tell us in an [issue](https://github.com/briandilley/oc-swarm/issues) if you try one of these, whether it works or not.

- **An agent in the swarm with a real API key or a shared local model.** Claude and ChatGPT plans were tried, see above
- Hearing of an [agent that works for long](opencode.md#agents-that-work-for-long). Our tests set the hours instead of waiting for them
- Signing in to ChatGPT on the web page. Somebody tried it with Safari on a real iPhone. The address arrived whole, but
  that didn't sign them in, and we don't know why yet
- The same Claude or ChatGPT plan on several computers
- The [list of repositories](opencode.md#choose-a-repository) of a real GitHub account, several accounts of one person, and an organization with a sign-in of its own (SAML)
- [The image and its script](hosts.md#the-image-and-its-script). Our tests set it up in `debian:13` and `ubuntu:26.04` through a real server and Docker, with the real
  downloads. Its tools worked as root and as the ordinary user, and [in a virtual machine](virtual-machines.md#with-the-tools-of-a-machine).
  That was on Intel. On ARM, only the script itself was run by hand, in a container with the same rights on a Mac with Docker 20.10.21
- Installing system packages of Alpine and Fedora in a sandbox. Real ones were tried in containers with the same rights on Linux, but not in
  the swarm. Neither was one of Debian on a Mac
- [Bots](bots.md). Nobody has connected one to a real Slack workspace, a real Discord server or a real GitHub yet. How Slack and Discord work is from their documentation. That GitHub says what a bot's owner may do is
  from its documentation
- Moving a server to another computer with a backup. Our tests do that with real servers and Docker, but on one computer
- Going back by itself if a new version of the server or of a host can't start. These versions were made up for the test
- Updates of the plugin from GitHub. They were tested with a stand-in for GitHub on the same computer

## Not tried yet

- [Sandboxes directly on a Mac](mac.md#sandboxes-directly-on-the-mac) as `oc-swarm host --macos-sandboxes` sets them up, and an agent that builds
  an iPhone app in one. Their parts were tried on one Mac with Xcode 26.3: building, testing and tapping through a small app in such an account, and a
  copy of the program that makes the accounts. Signing with a certificate from Apple and a real iPhone weren't
- Installing a stable version, or updating to one. None is out yet
- Linux computers with an ARM processor, as a server or a host. Each version has downloads for them. Of those, the
  server has only run on a Mac, and the program was only installed with Homebrew
- `oc-swarm host` on Fedora and other systems with SELinux, and with Docker as a snap
- A restart of a real Mac that is a host, with Docker and its sandboxes. Also sandboxes on a Mac whose server is on another computer, and `oc-swarm host` on
  a Mac with a published version
- How macOS 26 and later ask about the local network. Also a restart of a Mac after somebody allowed beta.16 or newer, and two accounts
  signed in at once
- A database's client through the proxy, with a Mac as the host
- OpenCode Mobile on Android
- A file from OpenCode Mobile for a sandbox that sleeps
- A preview next to a session's conversation in Firefox, or in Safari on a Mac
- OpenCode Desktop. It doesn't load the plugin

## Planned

- [Agents directly on a Mac](https://github.com/briandilley/oc-swarm/issues/51), without Docker, and
  [virtual machines with macOS](https://github.com/briandilley/oc-swarm/issues/107)
- [Windows computers as hosts](https://github.com/briandilley/oc-swarm/issues/52) and
  [Windows virtual machines](https://github.com/briandilley/oc-swarm/issues/58)
- [Sandboxes that connect to each other](https://github.com/briandilley/oc-swarm/issues/62)
- [The swarm's health over time](https://github.com/briandilley/oc-swarm/issues/65)

## Known limits

- **There is no real limit on disk space for a sandbox in a container.** It can fill the host's disk. The pages show how much each uses, and a storage
  limit only stops new ones.
- The web pages list your 200 newest sessions.
