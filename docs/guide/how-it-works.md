# How it works

## The parts

```mermaid
flowchart TB
  subgraph people["People"]
    direction LR
    oc["OpenCode + plugin"]
    web["Browser"]
    phone["Phone"]
  end
  server["Server"] --- db[("Database")]
  subgraph host["Each host"]
    worker["Worker"]
    subgraph riley["Riley"]
      direction LR
      agents["Agents<br/>(OpenCode, AI keys)"] -- commands, files --> sandbox["Sandbox<br/>(code, tools)"]
    end
    subgraph alex["Alex"]
      direction LR
      agents2["Agents"] --> sandbox2["Sandbox"]
    end
  end
  ai["AI services"]
  local["Your own model servers"]
  people --> server
  worker -- connects to --> server
  worker --- riley
  worker --- alex
  agents --> ai
  server --> local
```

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

```mermaid
sequenceDiagram
  actor R as Riley in OpenCode
  participant S as Server
  participant A as Riley's agent on the host
  participant X as Riley's sandbox
  participant M as AI service
  R->>S: "Fix the flaky test"
  S->>A: The prompt, if Riley may use this machine
  Note over R: Riley can close the laptop from here on
  A->>M: The conversation
  M-->>A: Read the test
  A->>X: Read readings.test.ts
  A->>M: What it says
  M-->>A: Run npm test
  A-->>S: May I run this?
  S-->>R: Question, here, in the browser and on the phone
  R->>S: Allow once
  S->>A: Allowed
  A->>X: npm test
  X-->>A: All passed
  A-->>S: "Fixed. It depended on the time zone."
  S-->>R: The answer
```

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
- **AI keys from project code.** Agents run next to the sandbox, not in it. The sandbox never gets your AI keys or the logins of your plans.
- **Project code from the host.** How well depends on what the administrator chose for the machine:

| Sandboxes are | Kept apart by | Choose it for |
| --- | --- | --- |
| Containers (Docker) | Linux, which they share with the host | Everyday work |
| [Virtual machines](virtual-machines.md) (QEMU) | Their own Linux and the processor | Code you trust less |
| [Directly on the host](directly-on-a-host.md) | Only an account of the computer | People and projects you trust completely |

- **Sandboxes from your network.** With [the proxy](hosts.md#choose-how-sandboxes-connect), they only reach approved sites, or the public
  internet, and never your home or office network. With the normal network, they reach what the host reaches.
- **Hosts from strangers.** They open no ports. They connect to the server, and recognize it by its key.

**Agents also ask before they run a command.** That is for mistakes. The sandbox is what holds when code is hostile.

### Whom you have to trust

- **Whoever has root on a host** can read what runs there, including the logins of people's Claude and ChatGPT plans.
- **Whoever runs the server** could technically read what passes through it, such as conversations and terminals.
- **The AI service that you choose** gets the whole conversation, with every file the agent read for it.

So put your swarm on computers of people you trust, and use local models for what no company should see.

## Without the internet

The server, sign-in, hosts, the web pages and OpenCode only need your own network. With [shared models](shared-models.md) on your own
hardware, agents work without the internet too. These need it: AI services, repositories and packages from elsewhere, notifications on
phones, and new versions of OpenCode and the swarm.

## Why it was built this way

- [Agents run outside of their sandbox](../adr/0015-agent-daemons-run-like-sandboxes.md)
- [Agents ask before they run commands](../adr/0016-agents-ask-before-they-run-commands.md)
- [Remote sessions are normal sessions in OpenCode](../adr/0042-remote-sessions-are-normal-sessions-in-opencode.md)
- [Requests to shared models go through the server](../adr/0039-model-requests-go-through-the-server.md)
- [Interrupted work waits for its owner](../adr/0021-interrupted-work-waits-for-its-owner.md)
- [All decisions](../adr/)
