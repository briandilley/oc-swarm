# How it works

## The parts

![Riley works in OpenCode on a desktop, and Alex answers an agent on a phone. Both connect to the swarm's server. Its three hosts, a Linux tower, a garage server and an old laptop, offer machines with separate sandboxes for each person. The server also reaches two model servers, and the hosts can use AI services](../pictures/swarm.svg)

| | |
| --- | --- |
| **Swarm** | The server and all hosts that joined it |
| **Host** | A computer that runs agents. It can also be the server's own |
| **Worker** | The one program that a host runs. It makes sandboxes, keeps limits, and connects to the server |
| **Machine** | What a host offers people to choose from, such as "Linux containers" or "Test VMs". A host can have several |
| **Sandbox** | Your private place on a machine, where commands run and files are |
| **Session** | Your conversation with one agent, working in a sandbox |

The [glossary](../../GLOSSARY.md) has all words, and the [architecture](../architecture.md) all details.

## What happens with a prompt

Riley writes "Fix the flaky test" in OpenCode, in a session on the Linux tower:

1. **The server gets the prompt.** It checks that Riley may use this machine, and passes it on to Riley's agent there. From here on,
   Riley can close the laptop.
2. **The agent asks the AI what to do.** It runs on the host in a container of its own, next to Riley's sandbox, and has
   Riley's AI key.
3. **It works in the sandbox.** It reads the test there, and changes files.
4. **It asks before it runs `npm test`.** The question appears in OpenCode, in the browser and on the phone. Riley answers in one of
   them.
5. **The answer comes back.** OpenCode shows what the agent did and wrote, also if Riley opens it hours later.

OpenCode is at both ends. Riley's own one shows the session, and another one on the host does the work, with OpenCode's own way of
calling models, using tools and shortening long conversations. The swarm adds what lies between: people, access, sandboxes and
questions that reach Riley anywhere.

The agent keeps the conversation on the host, and the server has a copy. So you can read
a session while its host is offline, and an agent goes on for a moment without the server.

**After an interruption, nothing runs twice.** Whatever was cut off waits for you, and says why.

## What is kept apart

- **People from each other.** Everyone has agents and sandboxes of their own on each host. Nobody can open another person's
  sessions, files or accounts, and administrators can't either. They see how busy machines are, and how much each person's agents used on
  each day.
- **AI keys from project code.** The agent runs in a separate container and sends its commands into the sandbox. Your AI keys and the
  logins of your plans stay with the agent. Even a malicious package in your project can't reach them.
- **Project code from the host.** How well depends on what the administrator chose for the machine:

| Sandboxes are | Kept apart by | Choose it for |
| --- | --- | --- |
| Containers (Docker) | Linux, which they share with the host. Agents are root in them, [unless you turn that off](hosts.md#let-agents-install-system-packages) | Everyday work, with people who trust each other |
| [Virtual machines](virtual-machines.md) (QEMU) | Their own Linux and the processor | Code you trust less, and people who don't trust each other |
| [Directly on the host](directly-on-a-host.md) | Only an account of the computer | People and projects you trust completely |

- **Sandboxes from your network.** With [the proxy](hosts.md#choose-how-sandboxes-connect), they only reach approved sites, or the public
  internet, and never your home or office network. With the normal network, they reach what the host reaches.
- **Hosts from strangers.** They open no ports. They connect to the server, and recognize it by its key.

**Agents also ask before they run a command,** unless you let one [work without asking](opencode.md#let-an-agent-work-without-asking). Asking is for
mistakes. The sandbox is what holds when code is hostile. If an agent works for hours without you,
the swarm [tells you](opencode.md#agents-that-work-for-long).

### Whom you have to trust

- **Whoever has root on a host** can read what runs there, including the logins of people's Claude and ChatGPT plans.
- **Whoever runs the server** could technically read what passes through it, such as conversations and terminals.
- **The AI service that you choose** gets the whole conversation, with every file the agent read for it.
- **Whoever makes the swarm:** its maintainers, GitHub, and the makers of the packages in it. [Where the programs come from](#where-the-programs-come-from)
  says what is checked.

So put your swarm on computers of people you trust, and use local models for what no company should see.

### Where the programs come from

GitHub's computers build each version from the source in the repository. Servers and hosts download the result:

- **What you download is checked before it runs.** The program `oc-swarm` has the checksums of its version built in, and a [copy of the
  source](from-source.md) has them too. If a download is different, it says so and changes nothing. So nobody can swap it on its way, in GitHub's registry or on a mirror.
- **You trust the version itself,** as with its source. Whoever takes over a maintainer's account can publish a bad one. `oc-swarm update` asks
  GitHub for the checksum of a new version, over an encrypted connection.
- **A bad package in the build would reach everyone,** and the source would look right. If you don't want to rely on what others built,
  [build it yourself](from-source.md#build-it-yourself). That still downloads the same packages.

To see for yourself which commit an image or a file was built from, use GitHub's program `gh`:

```sh
gh attestation verify oc-swarm-worker-linux-amd64.tar.gz --repo briandilley/oc-swarm
gh attestation verify oci://ghcr.io/briandilley/oc-swarm/server:0.1.0 --repo briandilley/oc-swarm
```

[Why it works like this](../adr/0066-a-versions-tag-says-what-its-downloads-are.md) says who could change what, and
[what the program changes about that](../adr/0069-one-program-carries-the-scripts-of-its-version.md).

## Without the internet

The server, sign-in, hosts, the web pages and OpenCode only need your own network. With [shared models](shared-models.md) on your own
hardware, agents work without the internet too. These need it: AI services, repositories and packages from elsewhere, notifications on
phones, and new versions of OpenCode and the swarm.

## Why it was built this way

- [Agents run in a container of their own](../adr/0015-agent-daemons-run-like-sandboxes.md)
- [Agents ask before they run commands](../adr/0016-agents-ask-before-they-run-commands.md)
- [The server answers for agents that work without asking](../adr/0074-the-server-answers-for-agents-that-work-without-asking.md)
- [Remote sessions are normal sessions in OpenCode](../adr/0042-remote-sessions-are-normal-sessions-in-opencode.md)
- [Requests to shared models go through the server](../adr/0039-model-requests-go-through-the-server.md)
- [Interrupted work waits for its owner](../adr/0021-interrupted-work-waits-for-its-owner.md)
- [All decisions](../adr/)
