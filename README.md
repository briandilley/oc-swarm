![Bees whose faces are terminal prompts carry an old computer and a laptop through the sky](docs/pictures/bees.svg)

# OpenCode Swarm

**OpenCode-native agents on your own machines, with any AI. Shared by a small team, or by everyone at home.**

[![Stable](https://img.shields.io/github/v/release/briandilley/oc-swarm?label=stable&color=2ea44f)](https://github.com/briandilley/oc-swarm/releases/latest)
[![Beta](https://img.shields.io/github/v/release/briandilley/oc-swarm?include_prereleases&filter=*-beta.*&sort=semver&label=beta&color=d29922)](https://github.com/briandilley/oc-swarm/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

OpenCode Swarm turns the computers you already have into one place where agents work. It's built on [OpenCode](https://opencode.ai/) from
end to end: you use it in the OpenCode you already have, and the agents out there are OpenCode too. Everyone gets their own sandboxes,
sessions and AI accounts. You host all of it yourself, and it's [open source](LICENSE).

![OpenCode with the list of machines and remote sessions](docs/pictures/opencode-swarm.png)

> [!NOTE]
> **This is early.** Expect changes, and keep backups. Only share it with people you trust. [What works today](docs/guide/status.md)
> says what was tried for real, what only our tests have done, and what is planned.

[Website](https://ocswarm.com/) · [Install](#install) · [Step by step](docs/guide/setup.md) · [Your first agent](#your-first-agent) ·
[What it does](#what-it-does) · [How it works](#how-it-works) · [Guides](docs/guide/README.md)

## Why

- **Your laptop is the wrong place for agents.** They need it awake, use up its memory, and can reach all your files. Here they
  work in sandboxes on another computer. Close the lid, and they go on.
- **Your team has machines that nobody uses at night.** Put them into one swarm, and decide who may use which, and how much of it.
- **No AI company should own your setup.** Use the best frontier model today and one on your own GPU tomorrow. You can even
  switch in the middle of a session.

## What it does

### OpenCode native

**OpenCode is where you work.** This isn't another agent, or another client to learn. It's OpenCode at both ends, without a fork:

| | |
| --- | --- |
| **On your laptop** | The stock OpenCode that you installed, plus one plugin. Type `/swarm`, and a remote agent is a normal session in a tab of its own, next to your local work. OpenCode's own keys, `/models` and `/diff` work there |
| **On your machines** | Every agent runs on OpenCode, from the same packages that everyone gets. It follows your repository's `AGENTS.md` and skills |
| **On your phone** | [OpenCode Mobile](docs/guide/phone.md), the app you may already have. The swarm is one more computer in it |

So you keep your habits, your theme and your keys, and new OpenCode versions reach the swarm as well.

![A remote session in OpenCode, where the agent asks before it runs a command](docs/pictures/opencode-session.png)

- **Your local agent can manage the remote ones.** "Have an agent on the Linux tower run the tests, and tell me what fails."
- **Several agents work on one plan.** Your local agent proposes who does what. You read and approve it once, then they start,
  write to each other, and report back into your chat.
- **Remote agents can use tools of your laptop,** such as a browser through Playwright, or any other MCP server. You share each
  one yourself, and each session asks before its first use.
- **Remote ports feel local.** `/swarm-ports` brings a development server or a database from your sandbox to `127.0.0.1`.
- **You choose when agents get a new OpenCode.** Try a new version on one host first, and go back with one click.

[More about OpenCode](docs/guide/opencode.md)

### Any AI, and no lock-in

![Starting a session, with plans, API keys and local models to choose from](docs/pictures/new-session.png)

| | |
| --- | --- |
| **Frontier models by API key** | Anthropic, OpenAI, OpenRouter, or any service that speaks OpenAI's protocol |
| **Plans you already pay for** | Your own Claude plan or ChatGPT plan, also several of them. Each person signs in with their own |
| **Models on your own hardware** | Ollama, vLLM, llama.cpp and others. Add a server once, and choose who may use its models. People take turns when it's busy |

**Mix them as you like.** A session keeps its conversation when you change the model, and asks before that conversation goes to
another company. Nothing ever switches to something more expensive by itself. With local models, no AI company sees your prompts
or your code.

**You see what your agents use:** tokens and an estimated cost by day, model, repository and session, and how long they worked.
Administrators see daily totals for each person, but never their sessions.

![Alex's page Usage, with what their agents used in 30 days, what stands out, and a bar for each day](docs/pictures/usage.png)

[AI connections](docs/guide/ai.md) · [Shared models](docs/guide/shared-models.md)

### Made for several people

- **Everyone has their own account,** with a password, a passkey, or a sign-in service that you already run.
- **Sessions are private.** Nobody else can open yours, not even an administrator.
- **Machines are shared fairly.** Groups decide who may use what, and each person has a share, so nobody takes all of it.
- **Keys stay with their owner.** Nobody else can use your AI accounts, or your GitHub connection.

[People and access](docs/guide/people.md)

### Agents that can't run wild

- **Each sandbox is a container or a small virtual machine.** Agents ask before they run a command, and you see exactly what
  would run. You can also let one [work without asking](docs/guide/opencode.md#let-an-agent-work-without-asking).
- **Your home network stays closed** if you want that. Sandboxes then only reach the sites you approve.
- **Project code can't get your AI key.** The key stays with the agent, in a separate container. Even a malicious package in your
  project can't reach it.
- **Hosts open no ports.** They connect to your server, and check first that it's really yours.

[How it's kept apart](docs/guide/how-it-works.md#what-is-kept-apart)

### There when you're away from your code

OpenCode is where you write code. The browser and your phone are for everything around it.

<img src="docs/pictures/phone-session.png" align="right" width="240" alt="The same question on a phone">

- **On your phone:** answer an agent, read its changes, or start the next task from the sofa. Use the web page, or add the swarm
  to [OpenCode Mobile](docs/guide/phone.md) and get a notification when an agent needs you.
- **In the browser:** look after hosts, people and access. See your development server next to
  the conversation with the agent that builds it, move files, and open a terminal.
- **On another computer:** connect its OpenCode, and all your sessions are there.

<br clear="right">

## Install

**New to this?** [Set up a swarm, step by step](docs/guide/setup.md) shows each step with a picture, from the server to your phone.
This is the short version.

You need a Linux computer or a Mac with [Docker](https://docs.docker.com/engine/install/) and its Compose plugin.

**1. Start the server.**

```sh
curl -fsSL https://ocswarm.com/install.sh | sh
oc-swarm server
```

The first line installs the program `oc-swarm`. The second one starts the server. The first time, it downloads about 350 MB. It then prints the server's address and a link. Open the link to create the first
account. Your browser warns once, because the server made its own certificate.

**2. Add a host.** That's a computer that runs agents, and it can be the same one. In the web page, open **Hosts**, press
**Add host** and give it a name. On its page, press **Create a code**. You then see two commands and the code. Run them on that
computer, and enter the code when it asks. The second command looks like this:

```sh
oc-swarm host https://192.168.1.20:8080 --fingerprint 3f9a…
```

It needs Docker, and nothing else has to be installed. For a Mac, see [Use a Mac as a host](docs/guide/mac.md).

**3. Offer a machine on it.** On the host's page, press **Add machine**. Then choose how its sandboxes are made (Docker, with the
standard setup), what they can connect to, and who may use it. Don't forget yourself.

**4. Invite people** under **People**. Each gets a private link and chooses how they sign in.

**5. Connect OpenCode.** On your own computer, install the plugin:

```sh
opencode plugin add oc-swarm@latest
```

If OpenCode is open, close it and open it again. New versions of the plugin
[install themselves](docs/guide/opencode.md#keep-it-up-to-date), or ask you first if you like that more.

**Later,** `oc-swarm update` brings the server and each host to the newest version, after a backup. If you want to change or build the swarm yourself,
or use it without the internet, [run it from a copy of the source](docs/guide/from-source.md).

## Your first agent

Stay in OpenCode. It opens a web page when it needs one.

1. Run `opencode`, type `/swarm`, and enter your server's address. Compare the fingerprint, and approve the code in your browser.
2. Type `/swarm` again and choose a machine to set up. You do that once, and get a sandbox there that stays yours.
3. Give your agents an AI. `/swarm-add-account` copies an API key that you saved in OpenCode, and `/swarm-chatgpt` signs in to your
   ChatGPT plan. For a Claude plan, open **AI connections** in the web page. If someone shares a local model with you, you need
   none of these.
4. Type `/swarm`, choose the machine, the AI connection and a model. Then tell the agent what to do:

![From /swarm to a finished task](docs/pictures/opencode-flow.gif)

**Then read what it did** with `/diff`. The same changes are on the session's web page, for a look from your phone or to show someone
beside you:

![The changes of an agent in the browser](docs/pictures/changes.png)

**Or let several agents share the work.** Ask your local agent for it, approve its plan, and watch them beside your chat:

![Two remote agents at work on one plan, beside the local chat that proposed it](docs/pictures/opencode-plan.png)

## How it works

![Riley works in OpenCode on a desktop, and Alex answers an agent on a phone. Both connect to the swarm's server. Its three hosts, a Linux tower, a garage server and an old laptop, offer machines with separate sandboxes for each person. The server also reaches two model servers, and the hosts can use AI services](docs/pictures/swarm.svg)

- **The server** knows people, machines and sessions, and passes everything on. It never runs project code.
- **A host** is any computer that you add. It offers one or more **machines**, such as "Linux containers" or "Test VMs", and one
  small program there makes the sandboxes and keeps the limits.
- **Agents and sandboxes:** everyone has their own on each host. Your project and every command run in a sandbox. The agent, which is
  OpenCode like on your laptop, runs in a separate container and sends its commands in.
- **You can lose any connection.** Agents go on while your laptop is closed, and through a short restart of the server. OpenCode then
  catches up with what happened.

[How it works](docs/guide/how-it-works.md) follows a prompt from start to end, and says what is kept apart from what.

## Guides

| For everyone | For whoever runs it |
| --- | --- |
| **[OpenCode](docs/guide/opencode.md)**, where you write code | [The server](docs/guide/server.md) and [a domain](docs/guide/domain.md) |
| [Sandboxes and the web page](docs/guide/sessions.md) | [Hosts and machines](docs/guide/hosts.md) |
| [AI connections](docs/guide/ai.md) | [People and access](docs/guide/people.md) |
| [OpenCode Mobile](docs/guide/phone.md) | [Shared models](docs/guide/shared-models.md) |
| [How it works](docs/guide/how-it-works.md) | [Backups](docs/guide/backups.md) and [updates](docs/guide/updates.md) |

## Open, all the way

The server, the hosts' program, the plugin and the pages are all here under the [MIT license](LICENSE), and nothing is held back
for a paid version. There is no account with us, and the swarm sends us nothing. The reasons behind the design are public too, in
[architecture decisions](docs/adr/) and the [server architecture](docs/architecture.md).

Want to change something? [Work on the code](CONTRIBUTING.md) says how to start.

OpenCode Swarm is an independent project, and isn't made by the people behind OpenCode. The
[`opencode-swarm` npm package](https://www.npmjs.com/package/opencode-swarm) belongs to a different project. Ours is
[`oc-swarm`](https://www.npmjs.com/package/oc-swarm).
