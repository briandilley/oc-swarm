# Server architecture

This page summarizes the agreed design. The linked decisions explain why. So far you
can run the server, join hosts, choose who may use each machine, create sandboxes with
Docker, QEMU or directly on a host, run commands in them, talk to agents and connect OpenCode. The rest is tracked in
[GitHub Issues](https://github.com/briandilley/oc-swarm/issues).

```mermaid
flowchart TB
  subgraph device["Alex's laptop"]
    plugin["OpenCode + our plugin<br/>TypeScript"]
  end
  subgraph central["Central server"]
    server["Server<br/>Rust"] --- db[("PostgreSQL")]
  end
  subgraph host["Host"]
    worker["Host worker<br/>Rust, privileged"]
    alex["Alex's agent daemon<br/>TypeScript + OpenCode SDK"]
    riley["Riley's agent daemon"]
    subgraph s1["Alex's personal sandbox"]
      h1["Sandbox helper<br/>Rust"] --- code["One folder for each session"]
    end
    s2["Riley's personal sandbox"]
  end
  provider["AI provider"]
  plugin -->|outbound| server
  worker -->|outbound| server
  worker --- alex
  worker --- riley
  worker --- h1
  worker --- s2
  alex -->|model calls| provider
```

| Part | Runs | Responsible for | Never does |
| --- | --- | --- | --- |
| Plugin | In the user's OpenCode | Starting remote sessions, showing them, and answering what their agents ask | Decide access |
| Central server | Once per installation | Sign-in, web settings, access rules, credentials, task queue, relay, copied history | Run project code |
| Host worker | Once per host | Sandboxes, agent daemons, local limits | Call AI models |
| Agent daemon | Once per user per host | OpenCode sessions, model calls, tools | Control sandboxes directly |
| Sandbox helper | Once per sandbox | Commands, files, process cleanup | Enforce security rules |

A host is a computer running our worker. It can offer several machines for people
to pick from, such as "Linux containers" and "Windows VMs". Each sandbox belongs
to one of them.

## How virtual machines run

```mermaid
flowchart LR
  subgraph host["Linux host"]
    worker["Host worker"] --> keeper["Process that keeps the limits"]
    keeper --> qemu
    subgraph qemu["QEMU, without root"]
      helper["Sandbox helper"] --- code["Project code"]
    end
    worker ---|one private connection| helper
  end
```

The helper is the first process in there, and the connection is the only way in or out.
When the worker leaves for any reason, the connection closes, the helper ends everything
and the machine turns itself off. If it doesn't, the process that keeps the limits ends
it five seconds later.

## How sandboxes run directly on a host

```mermaid
flowchart LR
  subgraph host["Linux host"]
    worker["Host worker"] -->|"make, start, stop, delete"| root["Small program<br/>with root rights"]
    root --> systemd["systemd"]
    systemd --> one
    systemd --> two
    subgraph one["Account of Alex's sandbox"]
      helper["Sandbox helper"] --- code["Project code"]
    end
    subgraph two["Account of Riley's sandbox"]
      other["Sandbox helper"] --- more["Project code"]
    end
    worker ---|one private connection| helper
    worker ---|one private connection| other
  end
```

On Linux, each sandbox has an account of the computer that is made only for it. An administrator installs the
small program once, and it takes requests only from the worker. As with virtual machines, everything in
a sandbox ends when its connection closes. The files stay.

An account can't open other people's files, and systemd limits its memory, processors and processes. But it
shares Linux and the network with the whole computer. It reaches everything there that listens on
`127.0.0.1`, and everything there reaches it. So the page of the host asks an administrator to confirm that
first. [ADR 0054](adr/0054-sandboxes-directly-on-a-host-have-an-account-each.md) says what is kept apart
and what isn't.

On a Mac, launchd starts the program for each connection. An account there is only ever used again for the same
person, because macOS lets no program delete it, and nothing limits its memory or processors.
[ADR 0067](adr/0067-accounts-on-a-mac-stay-with-one-person.md) says more.

Agents work the same way with all three kinds of sandboxes, and so do the pages and OpenCode. The agent
daemon itself always runs in a container next to them, so a host needs Docker for agents. All sandboxes
and the daemons count toward the same limits of their host.

The server sends each host the whole list of what should be there. A worker stops anything else that
it made, keeps it and reports it. It deletes that only if the server says that it was removed. So a
server that was restored from a backup doesn't lose what is newer. Such a server is also closed
until an administrator opens it. Until then, only administrators can sign in, and hosts stop
everything and delete nothing. See [ADR 0030](adr/0030-back-up-restore-and-upgrade.md). Once it is
open, each agent daemon says which sessions it has, and those that the server doesn't know come back
to their owner, stopped.

A new sandbox has to fit into its owner's share of the machine, into the machine's limits and
into the host's, and the lowest wins. The server decides that in one place, while it holds the
host's row in the database, so two requests can't both take the last slot. If a prompt needs a
sandbox or an agent daemon that can't run yet, it waits. While a host is connected, the server
looks after each change there, and every ten seconds, whether the next one can go on.
A prompt also waits while as many agents are at work in its sandbox as the machine allows.

An administrator sets for each host how much CPU and memory every agent daemon there gets. If one
runs out of memory, the worker tells the next daemon, which tells the server, and the sessions
that lost their work say why.
See [ADR 0036](adr/0036-give-each-person-a-share-of-a-machine.md).

## How a host sets up images

```mermaid
sequenceDiagram
  participant S as Server
  participant W as Host worker
  participant C as Container of its own
  S->>W: Image, script, network and asked, under one checksum
  W->>C: Starts the image, and runs the script as root through the helper
  W->>S: Waiting, downloading, running, saving
  W->>W: Saves the container as an image with that checksum in its tag
  W->>S: Ready, with time, size and what is missing
  Note over S,W: Sandboxes name the checksum and wait until it is there
```

- **The server sends `WantedSetups` with each list of sandboxes,** and the worker answers with `HostSetups`. The server keeps the last answer in `host_setups`, and the
  machine's page shows it. The output of a script that failed only goes to that page.
- **The checksum is over the backend, the image and the script.** Each new sandbox names it in `Sandbox.setup`. One without a script has none, and its container is made
  from the image as it is. The worker still looks whether that image has Git and `ca-certificates`.
- **`asked` is a time that rises when somebody presses Run again.** A result has the `asked` that it answers in its label. If that is older, the worker makes another one, and
  uses the one it has until then.
- **`Machine.earlier_setup` names the last one that worked.** The server keeps it until the new one is ready. If that fails, the worker makes new
  sandboxes from the earlier one and says so in `SandboxReport.earlier_setup`.
- **Results are named `swarm-setup-<host>:<checksum>-<asked>-<made at>`,** because several hosts can share one Docker. While Docker saves one, its tag begins with `unfinished-`. So
  one that Docker never finished doesn't count, and the worker deletes it. The worker deletes those that neither the server's list nor a container
  needs, and only those with its own label.
- **Workers before protocol 47 don't know scripts.** They would make a sandbox from the image alone, so the server gives them no new one on a machine with a script, and says that
  the host needs an update.

`crates/worker/src/setups.rs` decides what comes next, and `crates/worker/src/docker/setup.rs` does it.

**Commands find programs in the home folder only if somebody asked for the command.** `Run.finds_own_programs` says so. It is set for commands of agents and people, and
terminals have the same. Everything that the server and the worker run themselves, such as cloning, leaves it out.

## How the program looks after a computer

`oc-swarm` installs, updates, backs up and removes the server and the host of one computer. It carries the scripts of `deploy/` in
its version, and runs them. A copy of the source runs the same scripts without it. See
[ADR 0069](adr/0069-one-program-carries-the-scripts-of-its-version.md).

1. The scripts of each version get a folder of their own, all at once. The keys, settings and backups are beside these folders, so that every
   version finds them. Compose runs with that folder, and the scripts with `common.sh`, which knows both ways.
2. The program has a line with a checksum for each download of its version. For a newer version, it asks GitHub for the version's tag, which has
   the line for the new program. It replaces itself, and the new program goes on with the server and then the host.
3. For the server, the script makes a backup, changes a copy of the database, and goes back if anything fails. The older image then says its
   version, and the program uses the scripts that belong to that.
4. A host gets the version of its server. The server says it in its `Welcome`, and the worker writes it down. Before a computer joins, the worker
   asks with the code, which stays unused. If the program has another version, it gets the program of that version, checks it, and has it do the work.
5. `oc-swarm adopt` takes over a server from a copy of the source. It copies the keys, then has the scripts of the copy stop with a message, and only then
   starts the server itself. So one of both is in charge at each moment.

## How others reach the server

After `oc-swarm server`, or `deploy/start` in a copy of the source, the server is open to the local network with HTTPS, on one port. It is the
only part that others can connect to. The database has no network. It listens on a Unix socket, in a
volume that only the server's container shares, because every program on this computer could connect
to an address of a container. Hosts open no ports.

1. `deploy/start` makes the certificate's key once, and tells the server the computer's names and
   addresses. The server makes a certificate for them, and a new one every two years.
2. Browsers warn once. The first administrator still needs the setup link from the terminal.
3. A host gets the server's fingerprint in its join command, and a person compares it once in
   OpenCode. It belongs to the key, so it stays the same when the certificate or the address
   changes. Before a host or OpenCode sends anything, the server has to prove that it has the key.
4. Plain HTTP only leads to HTTPS. None of it reaches the rest of the server.
5. Wrong passwords have to wait longer each time, up to a minute, whoever tries. Links, codes for
   hosts and tokens are too long to guess. Codes for devices only work for someone signed in.
6. Passkeys only work at `SWARM_URL`, if that has a name and a certificate from someone else, or is
   `http://localhost`. The server compares what the browser signed with that address. Changing
   how someone signs in needs a proof from the last ten minutes. See
   [ADR 0040](adr/0040-passkeys-belong-to-one-address.md).

`SWARM_OPEN_TO=computer` limits all this to the server's own computer, which is also how it
starts on a computer with a public address. Eight more ports only show [previews](#how-a-preview-travels).
Unless `SWARM_PHONES=off`, one more port is only for phones. It has a certificate of its own, from an authority that people
install and whose key the server deleted. See
[ADR 0061](adr/0061-phones-trust-an-authority-that-can-sign-nothing-more.md). An administrator can also allow phones
without encryption there. Their sign-ins work nowhere else. The certificate is for all addresses of the server. A phone only gets some
of them, in `SWARM_PHONES_ADDRESSES`, because the app tries all at once and keeps any.
With `SWARM_URL`, a proxy or your own certificate
takes the place of ours, and nobody needs a fingerprint. Previews then need
[a second domain](adr/0047-previews-with-a-domain-need-a-second-one.md).

## Where sessions work

```mermaid
flowchart TB
  subgraph machine["Machine"]
    subgraph personal["Alex's personal sandbox"]
      home["Home folder: sign-ins, tools, caches"]
      one["/workspace/ID of session 1"]
      two["/workspace/ID of session 2"]
    end
    own["New sandbox of session 3,<br/>for code that Alex doesn't trust"]
  end
  daemon["Alex's agent daemon:<br/>AI keys, conversations"] --> one
  daemon --> two
  daemon --> own
```

- Alex sets up a machine once, which creates the personal sandbox. Two requests at once get the
  same one, because both wait for the lock on the host. The page `/set-up` sends one request for
  each machine that Alex picked, so none waits for another. What it shows is what the server knows
  about sandboxes and logins, and nothing about the page itself is saved.
- OpenCode opens that page if the server says that it has one. With an older server, it opens the
  machine's own page.
- The server saves the sandbox and the folder of each session, and tells the daemon both with
  everything it asks. The daemon finds a session's commands by the session's ID, so it never
  ends those of another.
- Folders don't protect anything. Everything in a sandbox runs as the same user.
- In containers, that user is root, unless an administrator turned that off for the machine, the host's Docker is too old or
  the sandbox is. It has eight rights, which are enough to install packages. The worker says what its Docker allows, the
  server decides with that what a new sandbox gets, and the container has it as a label, which the worker reports back. See [ADR 0071](adr/0071-agents-are-root-in-their-containers.md).
- The workspace is `/workspace` in containers and virtual machines. The host's worker says where it
  is, and the sandbox helper tells the daemon that and where the home folder is. Work that runs
  directly on a host can't have its folders at such places, because everybody there shares them.
- To OpenCode, a sandbox is a workspace and each folder in it a project. Its file tools ask
  before they leave the folder. The daemon first asks the sandbox helper where a path really
  leads, because OpenCode doesn't look at links.
- Starting a session or a prompt starts a stopped sandbox. If two do that at once, the second
  finds it starting.
- A personal sandbox that nobody uses for a while goes to sleep. The server stops it like its owner
  would, and remembers that it only sleeps. If a prompt waits only for its owner's own share, any unused
  sandbox of theirs there sleeps much sooner. See [ADR 0045](adr/0045-unused-sandboxes-sleep.md).
- To reset, the server ends the work of all sessions in the sandbox, has the worker delete it
  and creates a new one, all in one change. A session that started since the page showed the
  list makes the server refuse, so that nobody loses work they weren't shown.

## How sandboxes connect

An administrator chooses the network of each machine, and nothing runs there before that.
[ADR 0026](adr/0026-machines-can-have-a-normal-network.md) says why it works like this.

```mermaid
flowchart LR
  subgraph proxied["Through the proxy"]
    p1["Alex's sandbox"] -->|"asks its helper, by proxy<br/>or like any program"| w1["worker: checks the site"]
  end
  subgraph containers["Normal network, containers"]
    c1["Alex's sandbox"] --> d["Docker's network,<br/>which keeps them apart"]
  end
  subgraph machines["Normal network, virtual machines"]
    v1["Riley's sandbox"] -->|asks its helper| w2["worker: refuses containers and<br/>what belongs to the host alone"]
  end
  w1 --> sites["Approved sites or<br/>the public internet"]
  d --> all["The internet, the home network<br/>and services on the host"]
  w2 --> all
```

- Programs don't have to know the proxy. Each sandbox has a network device whose other end is our
  helper, which asks the worker by name. The worker decides the same way for both. In a virtual
  machine, the first process makes the device. For a container, another one of ours does, which
  lives for about half a second. Root in a container can take the device from our helper, which opens no
  other site to it. See [ADR 0052](adr/0052-programs-connect-without-knowing-the-proxy.md).
- Agent daemons always use the proxy, whatever their owner's machine has, and get no device. For one directly on a Mac, which no
  Mac offers yet, the helper opens a port instead of the socket, and has macOS close everything else.
- Every start sets the network anew. The worker compares what each sandbox has with what its
  machine should have. If it has to lose the normal network, the worker stops it at once and
  starts it again. If it could get it, that waits for its next start.
- The worker reports what each sandbox really has, and the pages only show that.
- Before a host offers the normal network for containers, its worker tries with two of its own
  whether Docker keeps them apart. It tries again when Docker restarts or changes its settings,
  and every hour while a sandbox has this network.
- In a virtual machine, our helper takes what programs send, and opens a stream to the worker
  for each connection. The worker makes the real one and trusts nothing that arrives.
  It refuses addresses of containers on the host, which Docker keeps from other containers too.
- Everything between the server and a host goes through the worker's one connection. If the host takes
  its answers more slowly than it asks, the server pauses reading from it. A worker never pauses, or
  both could wait for each other.
- If a worker is gone, a small process stops its containers with the normal network after the
  outage limit. Virtual machines and sandboxes directly on a host end with their worker.
- A sandbox directly on a host always has the host's own network, without a device or a filter of ours.
  Only the addresses where rented servers get their credentials are closed.

## How files travel

```mermaid
sequenceDiagram
  participant page as Alex's browser
  participant server as Central server
  participant helper as Sandbox helper
  page->>server: Prepare the folder "photos"
  server->>helper: Count what is in it
  helper-->>server: 12 files, 1 link, 2 hidden files
  server-->>page: Ready, and what will be missing
  page->>server: Download it
  loop One part at a time
    helper-->>server: Contents
    server-->>page: The next part of the zip file
  end
  page->>server: Was that all?
  server-->>page: Yes, or that it was cut off
```

- The worker only passes on what the server and the helper say. A file or an upload goes the same
  way, without the first step.
- The server never saves or logs contents or names. It reads the next part only once the browser
  took the last one.
- Only a folder's listing, a file that is shown and the changes of a session are in memory as a
  whole. Each has a limit, and `places.rs` limits how many of them each person gets at the same
  time. The next one waits for its turn.
- Whatever watches a person's access, in `lasting.rs`, also ends their downloads and uploads.
- The page shows text as text and only certain pictures. Nothing from a sandbox opens as a page on
  the server's address. See [ADR 0029](adr/0029-files-pass-through-the-server.md).

## How a prompt travels

1. The server saves the prompt, and tells the worker which sandbox and agent daemon it
   needs. The worker creates or starts them.
2. Once both run, the server gives the daemon the AI key and the prompt. Each prompt has
   an ID, so sending it again after a lost connection does no harm.
   If it has files, the server first has the sandbox helper write them to the session's
   folder. The daemon then reads the pictures from there and shows them to the model.
3. The daemon calls the model and runs its tools in the sandbox through the worker.
4. The server follows the daemon's log. It saves every numbered entry, then passes it on
   to open pages. A page that reconnects asks for what comes after its last entry.
5. A text that is still being written isn't an entry yet. The daemon and the server keep it
   in memory, so a page that opens in the middle shows what is there so far.
6. The daemon stops when none of the user's sessions there were active for 15 minutes. It
   keeps the sessions, and the next prompt starts it again. It stays while an agent or one
   of its subagents works or waits for an answer. Before the worker stops a daemon, or ends
   itself, the daemon finishes renewing its logins, and waits up to 10 seconds while Claude Code
   renews one. The worker waits up to 40 seconds for that.

If the owner chose another model or AI connection meanwhile, the next prompt waits until the agent
and its subagents are done. Then the server changes the model, says so in the history, and hands
on the prompt. [ADR 0041](adr/0041-a-new-model-waits-for-the-next-prompt.md) says why, and what a
client such as our plugin has to do for that.

Files are sent before their prompt, which then names their IDs. Until they are in the sandbox,
the server keeps them encrypted. See
[ADR 0032](adr/0032-files-of-a-prompt-wait-on-the-server.md).

## How the server's copy stays complete

- OpenCode numbers what happens in each session. When the server connects, it tells the
  daemon the last number it saved for each, and the daemon continues from there. The
  database refuses a number that it already has.
- The daemon says when the server has caught up with a session. Until then, or while the
  host is offline, the page says that there may be more if the agent wasn't finished.
- If the host was away for so long that it locked itself, it stopped its agents. What they did
  until then is still copied when it is back.
- When a host is back, every agent daemon that ran before has to run until the server has
  caught up with all its sessions. Something may have happened even in those that seemed idle,
  because a command in the background can wake an agent.
- If the daemon no longer has a session, that ends. The server's copy stays readable, and
  says that its end may be missing if the agent was working.
- `live.rs` tells open pages what is new. A large entry waits there only as its number, and
  `follower.rs` gets it from the database when its turn comes. So a page that reads late takes little
  memory, and still gets everything once and in order.
- The daemon takes out the AI keys it holds. The server does it again with all keys that the
  owner saved or just disconnected, because it doesn't trust daemons. It holds back the end
  of an unfinished text while that could be the start of a key.
- A key can be an ordinary word, so both only change free text. Each has a table of the fields that
  are ours: `cleaning.ts` in the daemon and `redact.rs` in the server. A field that isn't in there
  is cleaned with its name and all that it has, so a forgotten one can't show a key.
- The input of a shared tool, or a message to another agent, is never changed. If it has a key in
  it, the daemon or the server refuses the call and tells the agent why.

## How usage is counted

1. OpenCode writes down what each answer, title and summary used, in the log of its session.
   Every subagent has its own. The daemon tells the server when a session has something new.
2. The server asks for it, one session at a time and at most four times a second for each daemon.
   It says how far it counted each log, and the daemon answers with the next portion. Nothing else
   waits for that.
3. The server checks the portion and adds it to that day's numbers of the session, together with
   how far it got. If another change came first, it adds nothing and asks again later.
4. When the daemon connects, the server asks about all of its sessions, because they may have
   worked without it.
5. The server itself measures how long an agent waits for its owner, from the question to the
   answer.

## How work ends early

- The server saves which sessions have to stop and why, in the same change that takes their
  access, machine or AI connection away. It tells the daemon until that confirms. The daemon
  runs for this even if nothing else needs it, but gets no keys.
- When a user disconnects an AI connection, its daemons lose the key first and then stop its
  sessions. The server answers once they confirm, or after ten seconds with the machines that
  didn't. It doesn't wait for hosts that are offline. A daemon that connects again first gets the exact list of keys it may have.
- Nothing puts the worker and the daemon in order, so a sandbox may stop before its agent hears
  that it has to. The daemon therefore checks before each request to an AI service that the sandbox
  is still there, and waits otherwise. See
  [ADR 0021](adr/0021-interrupted-work-waits-for-its-owner.md).
- When someone stops their own sandbox, or it can't start again after a crash, the server stops
  its agents too.
- If one of several machines on a host is lost, only the agents there stop. The daemon goes
  on for the user's other sessions.
- When the outage limit passes, the worker stops the daemons along with the sandboxes.
- A daemon that starts again stops whatever was at work before, and tells the server.
- Stopping ends all commands of the session, with everything they left running. It is over
  once the server has everything that the agent did.
- Every change takes its locks in the same order: the person, plans for agents, hosts, AI connections,
  sandboxes and then sessions, several of a kind by their ID.
- The session says why it stopped and waits for a prompt. Without an AI connection, its
  owner chooses another one first. Someone who lost a machine only learns that they can't
  use it.
- Only its owner continues an agent that they stopped or that was interrupted. `stopped_by` and
  `stopped_because` keep that, and `only_owner_continues` in `stops.rs` checks it for every prompt
  that a person didn't write.
- While a daemon still ends what was interrupted in a session, or copies the files that a new
  one starts with, it refuses prompts for it at once. The server sends them again later, in
  their order, and goes on with the person's other sessions in the meantime.
- Answers and prompts wait while an agent has to stop, so that nothing new starts before the
  stop arrives.

## How a session is deleted

1. The server deletes its copy at once and remembers that the daemon still has its part. What
   the session used stays in the person's totals, without anything that points to it. If the
   session had a sandbox of its own, the worker deletes that. In a personal sandbox, the server
   remembers the folder instead.
2. When the host is connected, the server starts the daemon if needed. Before the daemon
   gets any keys, it stops the session's work, says what that used since, and deletes it from OpenCode's database, with
   its subagents, long outputs, starting point, guidance and Claude Code's copies.
3. The server forgets the session once the daemon confirms. If anything fails, it tries
   again, also after a restart. Only the numbers get no second chance: if the daemon can't say
   them or the server can't save them, or if that takes 3 minutes, the session goes without. A
   daemon that has nothing else to do and still didn't answer after 5 minutes goes as a whole.
4. Then the server deletes the folder through the sandbox helper, as soon as the sandbox runs.
   Nothing of the session can write there any more.
5. If the daemon has no other sessions and certainly no Claude login, the worker deletes the
   whole daemon. In a personal sandbox that runs, the daemon first ends the session's commands.

OpenCode's database can keep deleted text in unused parts of its file until it writes over
them. Only the host's administrator could read that.

## How a session starts from a repository

People choose one from a list of all that their accounts at GitHub reach (`git/listing.rs`), or enter any address. The server asks GitHub for that list, up to
2,000 repositories for each account, and keeps it in memory for a minute. The names of private repositories are secrets of their owner. So the
list is never saved or logged, administrators can't see that there is one, and a device gets it only if its owner approved it for that. When an account is
disconnected or its login ends, its list is gone at once, also one that GitHub still answers. Together, all lists have room for 40,000 repositories. The
oldest go first. Requests have names of repositories in the body, because a proxy in front of the server may write addresses into its log.

Before the start, the server also says what it knows to be in the way: the network rules of the machine, no account that reaches the
repository, or one that isn't on for this sandbox. It asks only GitHub. It never contacts another Git host itself, or people could look around in its
network that way. None of this refuses the start.

1. The server checks the address and branch and saves them with the session. Only `https://`
   addresses without a password work, and not those of private networks. For a private repository
   at GitHub, the sandbox [asks for a login](#how-git-gets-a-login). One without the connection
   never gets it. Git there asks the server, at `http://127.0.0.1:3129/git/` and a name that counts for one attempt, and
   the server gets the files (`git/cloning.rs`). It refuses that for sandboxes directly on a host, where every program could listen at this
   address. Older connections, which have an app, give it a login that can only
   read this repository, and that ends once Git has.
2. Once the sandbox runs, the server runs Git in there, with the same network as everything
   else in it. Prompts wait meanwhile.
3. Only the server decides whether it is done. If the connection to the host or the server
   itself is lost, the next try empties the session's folder and starts over, up to five times.
   It only ends what the last try for the same session left.
4. If Git fails or takes more than ten minutes, the session says why and no prompt reaches
   the agent. Its owner can try again.
5. The daemon copies the files before the first prompt. From that copy it gives OpenCode
   the `AGENTS.md` and the skills, only as text.

## What agents are told about where they work

Administrators have one text for the swarm, and may have another one for a machine. The server fills it in for each session, right before
the first prompt:

1. It runs a small script in the sandbox, for at most 5 seconds, to find out the system, whether programs are root, and which tools
   there are. The answer counts as untrusted, so only a short name and yes or no get into the text. What is missing isn't mentioned.
2. It saves the text with the session, for its owner to read, and sends it with the first prompt.
3. The daemon keeps it beside the copy of `AGENTS.md`, and has OpenCode put both before every request, the text first.
   Only the request for a summary of a long conversation goes without them.

After that, nothing changes the text for this session, see
[ADR 0073](adr/0073-a-session-keeps-what-its-agent-was-told.md). If the network of the sandbox changes, the next prompt brings one line about it.
Daemons before protocol 47 don't know the text, so they get none, and the session's page says so.

## How an agent uses a Claude plan

```mermaid
flowchart LR
  subgraph daemon["Riley's agent daemon"]
    opencode["OpenCode + our plugin"] <-->|asks and answers| claude["Claude Code, unmodified"]
    claude --- login[("Riley's logins, one per plan")]
  end
  opencode -->|tools| sandbox["Riley's sandbox"]
  claude -->|through the proxy| anthropic["Anthropic"]
```

1. Riley chooses a name for the plan, and a computer if their machines are on several. `POST /api/claude-plans` adds it,
   from the web page or for `/swarm-claude`, which then opens the page of that plan and waits. The address names a
   machine on each computer, so the page leads through all of them, and OpenCode only looks how far it is. Riley's
   daemon starts. If the host doesn't have them yet, its worker downloads fixed versions of Claude Code
   and Anthropic's package for it, and checks both. It copies them into the daemons of people
   who use a plan there. `GET /api/claude-plans` says how much has arrived, what went wrong, and
   when Riley can sign in.
2. Riley signs in with `claude auth login` of Claude Code itself, in a terminal on the page. The
   helper in the daemon's container keeps it, as in a sandbox, but the worker decides what runs
   there, and that is only this. It starts through the daemon's program with the ID of the login,
   and that has a folder for each. See [ADR 0037](adr/0037-only-claudes-sign-in-runs-next-to-a-daemon.md).
3. The daemon notices the login and asks Claude Code whether it is a plan and which models it
   has. It tells the server only that, and the plan then appears next to the AI connections.
4. A prompt goes to the daemon as with any AI connection. OpenCode starts a Claude Code for
   the session with the folder of the login there of the plan that Riley chose, and without any tools of its own. What it wants to do comes back to OpenCode, which
   asks the owner and works in the sandbox.
5. The daemon says when a login ended or a limit is reached. The server shows it and holds
   prompts back while there is no login. Prompts with other AI connections don't wait. While
   Claude Code doesn't start, nobody can tell whether there is a login. The server then keeps
   what it knew, and never deletes the daemon for lack of one.

A daemon can reach `api.anthropic.com`, `platform.claude.com` and `claude.ai` for a plan only while
its owner has a login there, or signs in or out. It's the same for other AI connections: a daemon
only reaches those that its sessions use. After its owner disconnects one, the worker also ends
what the daemon still has open there. The internet access of a machine doesn't matter for this,
because it is only for sandboxes.

When a daemon ends for any reason, the worker ends every Claude Code it left. To sign out, the
server first stops the work that uses the plan, and ends a sign-in that still goes on. Then the
daemon runs `claude auth logout` and deletes the folder, and only after that the server forgets
the login. Riley's other plans there go on.

Each plan is an AI provider of its own in OpenCode, with its own models, limit and problems. A login
from before people could have several stays in the folder where it was. See
[ADR 0049](adr/0049-each-claude-plan-has-a-folder-of-its-own.md).

## How an agent uses a ChatGPT plan

```mermaid
flowchart LR
  subgraph daemon["Riley's agent daemon"]
    opencode["OpenCode"] -->|asks| ours["our plugin"]
    ours --- logins[("Riley's logins, one per account")]
  end
  opencode -->|tools| sandbox["Riley's sandbox"]
  ours -->|through the proxy| openai["OpenAI"]
```

1. Riley runs `/swarm-chatgpt` in OpenCode, reads OpenAI's rules and names the account. They choose a
   computer if their machines are on several. The web page does the same. Riley's daemon starts there if it doesn't run yet.
2. OpenCode waits for the browser on a free port of Riley's computer, only at `127.0.0.1`. The
   daemon makes a link that leads back there, and keeps the secret for it. OpenCode checks the
   link and opens it.
3. Riley signs in at OpenAI. The browser comes back with an answer that works once. OpenCode
   passes it to the daemon, which gets the login for it. If the browser is on another device,
   Riley copies the address from there and pastes it into OpenCode. On the web page, that is the only
   way, because no program waits there. `plugin/src/pasted.ts` finds the address in what Riley pasted, or says what is wrong
   with it. OpenCode, the page and the daemon all use it. Only an address with all its parts uses up the attempt, and only if
   it names OpenAI as its sender or nobody. If OpenAI gives no login, the daemon says why, with at most OpenAI's short code, or the
   status of its answer. Nothing else of that answer is shown or written down.
4. The daemon saves the login in a file for that account, and tells the server only its models
   and how it is. The account then appears next to the AI connections.
5. A prompt goes to the daemon as with any AI connection. Our plugin takes each request from
   OpenCode before it leaves, changes what plans don't support, and sends it with the login of the
   session's own account. OpenCode never has the login. Before that, another plugin of ours
   refuses each request that isn't for the connection of its session. This order matters,
   and a test fails if it changes.
6. The daemon says when a login ended or a limit is reached. The server holds prompts back
   while there is no login, but not at a limit, because only the next answer shows that it is over.

A daemon can reach `api.openai.com` and `auth.openai.com` for a plan only while its owner has a
login there, or signs in or out. Its requests never use WebSockets, because those would pass by our
plugin.

To sign out, the server first stops the work that uses the login. Then the daemon ends it
at OpenAI and deletes its file, and only after that the server forgets it. If
OpenAI didn't confirm the end, the server keeps the account's name and tells Riley where to end
the login in ChatGPT, until Riley says that it's done.

What plans of all services have in common is in `crates/server/src/plans.rs`. See
[ADR 0033](adr/0033-chatgpt-plans-are-each-persons-own-decision.md).

## A plan and its logins

A plan is an entry in `ai_connections`, like any AI connection. `plan_logins` has a row for each agent daemon with a login of it, at most one
on each host. A session has a plan, and uses the login of its own daemon, never another one. So every query that joins sessions with plans
needs both. The view `usable_plans` has a row for each login, with `login_id` and `plan_id`.

Whatever goes to a daemon or comes from it has the login's ID, and whatever people see has the plan's. Only logins from before this was
possible have the same ID as their plan.

Beginning to sign in on a computer where the plan has no login adds one. For ChatGPT, the server asks a daemon that has the plan already what
recognizes its account, and passes that on when the person finishes. It wakes one for that (`awake_until`). The other daemon then saves no
other account. If no daemon can tell, such as while the first computer is offline, the login is `unsure` until the person says `same`. For
Claude, only the person can tell. If it is another account, `own` moves the login to a new plan, with everything in that daemon that uses it. The daemon notices nothing of that. `together`
does the same with all logins of a plan, after two daemons compared their ChatGPT accounts (`whose` and `is-for`).

`/chatgpt-plans` and `/claude-plans` have an entry for each login only with `?byComputer=true`. Otherwise they have one for each plan, because
older plugins would take a second one for another plan.

Signing out ends one login, with the work in that daemon. The trigger `leave_plan` then takes the plan along if it was the last one, also when a
host is removed. `former_logins` keeps which plan a login had, for usage that the daemon tells later. See
[ADR 0075](adr/0075-a-plan-has-a-login-on-each-computer.md).

## How `git` gets a login

```mermaid
flowchart LR
  subgraph sandbox["Riley's sandbox"]
    git["git, gh"] -->|asks each time| helper["Sandbox helper"]
  end
  helper --> worker["Host worker"] --> server["Central server"]
  server -->|"renews, through gh"| github["GitHub"]
  git -->|"through the proxy, or directly<br/>with the normal network"| github
```

1. Riley connects one or more accounts at GitHub [with a code](#how-githubs-gh-runs-beside-the-server), in OpenCode or on the web page, and
   chooses which sandboxes get each.
2. When `git` or `gh` needs a login for `github.com`, the helper asks the worker, which adds the
   sandbox's ID. The server checks that this host has the sandbox and that Riley chose it.
   `gh` talks to `api.github.com`, which a machine that uses the proxy has to allow besides
   `github.com`.
3. If several accounts are on there, the server picks one (`git/choosing.rs`). For that, the helper also says which repository and
   which session's folder it is about, as far as it can tell. Workers from before protocol 48 only say which clone it is for. In a sandbox
   that sessions share, those can only work with the usual account, and the server refuses to start one with another.
4. The answer is a login that ends by itself. No program of ours writes it to a file. It
   doesn't matter which network the machine has: with the normal one, the worker answers these
   questions too, and refuses everything else that a helper would ask the proxy.
5. If Riley takes it away, the server gets a new login for the others. That ends the old one,
   also where someone copied it.

## How models are shared

An administrator, or someone they allow to, adds a self-hosted model server under "Shared models" and
publishes some of its models for everyone, people or groups. The server keeps its address and key,
and checks each address before it connects.

If only a host reaches the model server, an administrator adds its address on the host's page. The
server then opens a stream to the worker, as for a sandbox, with `OpenModelServer` in its first message, and
speaks HTTP over it. `models.rs` in the worker checks the address and the request again, and only
lets requests to models through.

A signed-in device can use those models with the protocol that each one has: Chat Completions,
Anthropic Messages, OpenAI Responses or Ollama's own. `model_request.rs` reads each request and
refuses what could do more than use the model, `turns.rs` decides who comes next, and `model_use.rs` passes the request and the answer on. The answer begins at once, with a line of JSON
whenever the place in line changes. It ends as soon as the person loses access.

Programs in a sandbox use the models of its owner at `http://127.0.0.1:3129`, which
`SWARM_MODELS_URL` has. They need no key, and this works with every network. The helper listens there
and passes each request to the worker, which adds the sandbox's ID and has places of its own for this,
so that `git` never waits for a model. It gives a place back once the server is done with the answer,
and keeps the ends of up to 16 answers in each sandbox for programs that are slower. If a worker says
often enough what moves, from version 49 of the protocol on, the server ends an answer once nothing of
it has moved for 5 minutes. That is also what ends a long answer that the helper stops taking.
`web/sandbox_models.rs` finds the owner, and answers with the plain protocol, without lines about
waiting. It also answers the lists, `GET /v1/models` and `GET /api/tags`. Any other path is refused
there.

Remote agents use the models of their session's owner. Everyone has one AI connection of the kind
`shared` for that, without an address or a key, so a session has such a model like any other. The server
tells an agent daemon only the names and limits of the models that its person may use, and `shared-models.ts` in
`agent/src` offers them to OpenCode. It sends each request through the worker's proxy to `models.swarm`,
with the session's ID, also for its subagents. The worker adds which daemon asks, in places of their own.
`web/agent_requests.rs` answers only while that session works there with exactly that model. What agents ask counts as their owner's when people take turns. If a model is gone or doesn't answer, the
turn ends with the reason. The next prompt goes on from there, and only the person changes the model.
A daemon that just started takes such a prompt once it knows that connection. On a host that is too old,
nobody can choose it. The server then names the machine, because people don't hear which host it is on. They only hear which of their machines share one, as
`computer` in `/machines`, because they sign in to AI plans once for all of those.

While a session waits for a model, `live.rs` keeps its place in line and tells everyone who follows the
session, also whether only the person's own limit is why. It isn't in the database, because the line isn't either. In OpenCode, the plugin's server part
hears the place of each session on that computer, and its other part asks for it to show it above the prompt.

In OpenCode, `plugin/src/shared-models.ts` adds the provider `swarm-models` with the models that the
person may use, for every folder that isn't a machine's. OpenCode only knows an address that doesn't exist, and
no key. The plugin's hook sends each request to the server with the device's token, and `frame.ts` makes
an ordinary answer of what comes back. OpenCode doesn't speak Ollama's own API, so `ollama.ts` does. When
someone stops a session, the plugin ends its request, which frees the place. OpenCode never repeats a
request to these models. The plugin does, but only if the connection broke while others were still first.

[ADR 0039](adr/0039-model-requests-go-through-the-server.md) says why requests go through the server,
and [the research](research/shared-models.md) has the design.

## How an approval travels

1. OpenCode asks before it runs a command. The daemon tells the server exactly what would
   run, and the server saves that as an entry of the session.
2. The owner's answer is saved too, and sent to the daemon until it says that the question
   is settled. It uses only the first answer.
3. Each time the server connects, the daemon says which questions are still open. The
   server closes all others, because a daemon that restarted has forgotten them. The agent
   hears that its command didn't run, and may ask again.

If the agent works without asking, step 2 is the server's: `unasked.rs` saves the answer "once" together with the question, and the
conversation gets an entry that says what ran. For the agent's own tools that is only a mark, and for its subagents it has the command. The daemon
doesn't know the difference. `without_asking.rs` decides who may choose that, and has the texts that people read first. A machine that
an administrator changes is checked there again, for all sessions on it. [ADR 0074](adr/0074-the-server-answers-for-agents-that-work-without-asking.md) says why the server answers.

When its owner stops an agent, that works the same way: the server saves it and repeats it
until the daemon confirms. Prompts that the agent hasn't read are taken back.

## How a terminal travels

```mermaid
flowchart LR
  page["Riley's page"] -->|"short requests: what is typed"| server["Server"]
  server -->|"one long answer: what is shown"| page
  server <-->|through the worker| helper["Sandbox helper:<br/>last 512 KB"]
  helper <--> shell["Shell and programs"]
```

1. Riley opens a terminal on the page of a sandbox. The server checks that it is theirs and
   runs, and the helper there starts a shell.
2. The page asks to see the terminal. The answer goes on until the terminal ends or another page
   shows it. It starts with what the page doesn't have yet.
3. Each request with typed text says how many bytes that page typed before. The server passes on
   only what is new and tells the page how far it got, so nothing arrives twice or in the wrong
   order. If the answer from step 2 breaks, the next one starts with how much the helper got.
4. The page also says how much it has shown. The helper stops reading from a program that is too
   far ahead, which then waits, as in any slow terminal. If the page is gone, programs go on.
5. As soon as Riley signs out or loses the sandbox, the answer ends in the middle of whatever it
   shows. On signing out, the server also has the helper end the programs.

Signing in to npm or `gh` uses such a terminal too, with the tool's own command instead of a shell. The
server has a fixed list of these commands. To show whether a login still works, it runs a script
in the sandbox (`logins.sh`) that asks the tool and prints a single word. Nothing that the tool says
leaves the sandbox, and the script changes nothing there. "Can't be checked" is one of the answers,
because someone would otherwise sign in again for nothing.

## How agents use tools on a device

People can share MCP servers of their own computer, such as a browser, with their agents. The
sandbox can't reach them. Only the agent daemon has a tool that leads there, through the server.

```mermaid
sequenceDiagram
  participant A as Agent daemon
  participant S as Server
  participant D as Alex's laptop
  D->>S: Shares these tools
  S->>A: Offers them to Alex's agents
  A->>S: Uses one
  S->>S: Asks Alex, unless this session may
  D->>S: Is there something to do?
  S->>D: The call, only once
  D->>S: What it returned
  S->>A: Passes that on
```

- The server asks, and not OpenCode in the daemon. The question is an entry of the session like
  others, but the daemon can neither answer nor close it.
- The server looks again every second whether the session may work and the device is still signed
  in, and at once if Alex stops the session. If not, it takes the call back.
- The tools, inputs and results are only in the server's memory while they are on their way.
- The plugin runs the calls with its own copy of the MCP server for each session. Only Alex's
  computer knows the command and its settings.
- For an MCP server at a web address, the plugin has its own connection and its own sign-in there. The server only knows
  the scheme, host and port, so that its question can name them.
- After a lost connection, each side says which calls it knows. A call that one of them doesn't
  know has failed, and is never sent again.
- An agent that has to stop hears nothing of its calls before the stop. An answer looks like any
  other to it, and it would take one more step.

## How several agents start from one approval

```mermaid
sequenceDiagram
  participant O as Alex's OpenCode
  participant S as Server
  participant P as Alex's page
  participant W as Hosts
  O->>S: Proposes a plan with two tasks
  P->>S: Reads version 1
  O->>S: Changes it, which makes version 2
  P->>S: Approves version 1
  S->>P: Refuses, since it was changed
  P->>S: Reads and approves version 2
  S->>W: Starts a session for each task
```

- The server starts the tasks from its own copy, so OpenCode can be closed by then.
- A loop in the server starts what waits and ends what is over. It looks when a plan is approved, when
  something changes on a host, and every ten seconds, but at most once a second. A task that has to wait says why.
- A task's session is like any other, and links to its plan. While that runs, the session keeps its
  model and only uses the shared tools in the plan.
- Its agents can write to each other. `team.rs` has the two tools, which travel like shared ones: the
  daemon only offers them to sessions of the plan, and passes each call to the server. That finds the
  plan by the session that asks, counts the message and adds it as a prompt, all in one change.
- When the plan ends, all of its agents stop. Changes to a plan lock the person, then the plan, then
  hosts and everything after that. See
  [ADR 0051](adr/0051-the-server-starts-the-agents-of-a-plan.md).

## How bots work

```mermaid
sequenceDiagram
  participant S as Slack or Discord
  participant V as Server
  participant A as The bot's agent daemon
  V->>S: opens a WebSocket for each bot
  S->>V: a message in a channel
  V->>V: saves it, if it is for the bot
  V->>S: confirms it
  V->>S: asks who wrote it
  V->>V: may they talk to this bot, right now?
  V->>S: posts "Getting ready…"
  V->>A: a new session, or a prompt for the thread's session
  A->>V: entries of the history, and questions
  V->>A: allows each command once, or first asks the thread
  V->>S: changes the message, every 5 seconds at most
  V->>S: posts the answer, then "Done."
```

Each bot is a row in `users` that nobody can sign in as, and a row in `bots` that says whose it is and what they chose. `bot_guests` has who may talk to it besides its owner. `bot_threads` says which session a thread has,
which message shows its state, and up to which entry of the history the thread has heard everything. `bot_messages` holds what waits for a session. Three views decide what goes on: `working_bots` has the bots that
may work at all, `runners` the machines that they can use, and `closed_bot_threads` the threads whose work has to end.
When an owner changes one of these, `say_closed` ends running work, and also what goes to a sandbox in parts. A thread gets no further part of an answer either.

```mermaid
flowchart LR
  slack["bots/slack/ and bots/discord/,<br/>one module for each service"] -->|"what happened"| ears["ears.rs<br/>saves it"]
  ears --> messages["messages.rs<br/>gives it to agents"]
  messages --> sessions["Sessions, like<br/>those of people"]
  sessions --> threads["threads.rs<br/>posts answers"]
  threads -->|"what to post"| slack
  guests["guests.rs<br/>who may talk"] --> messages
```

- `service.rs` is the interface to a service. Nothing outside of `slack.rs` and `slack/` knows how Slack works, and the same goes for `discord.rs` and `discord/`.
- `ears.rs` keeps one connection for each bot, and saves what arrives. A code from the bot's page goes to `owner.rs`.
- `guests.rs` decides who may talk to a bot, for each message and each click.
- `roles.rs` looks each minute whether those who are only let in by a role or a channel still are. Only for services with roles, which is Discord.
- `conversations.rs` starts another conversation in a direct message, for services without threads there.
- `messages.rs` takes what waits. Messages in a thread go one after the other, and threads don't wait for each other.
- `threads.rs` follows the history and posts answers.
- `questions.rs` asks the thread about commands, and answers with the first click. `bot_questions` has the messages of what waits. If nobody has to be asked, sessions of a bot [work without
  asking](adr/0074-the-server-answers-for-agents-that-work-without-asking.md) like those of people.
- `app.rs` makes a bot's app at GitHub, also with a link for the owner of an organization, and finds out who the bot's owner is there.
- `rights.rs` asks GitHub what the bot's owner may do, and only then gives out a login. Nothing else can.
- `code.rs` has the tools `open_repository`, `pull_request` and `merge_pull_request`, and what `git` in its sandboxes may do.
- `merging.rs` asks a thread before each merge, and merges after the click. `bot_merges` has what waits, each for one commit, and the last answer until the thread has heard it.
- `limits.rs` has the daily limits. The view `bot_today` says what each bot and channel used. `bot_spent` keeps the tokens of deleted sessions and which warnings a thread heard.
- `plans.rs` keeps an owner's own Claude or ChatGPT plan away from everyone else.
- `owned.rs` lets owners use the sessions of their bots, from OpenCode or a browser. `bot_written` keeps what they wrote until the thread shows it, and `bot_told_of_owner` who heard that they can read along.
- `files.rs` fetches what people attach, and gives it to the next prompt like any [file of a prompt](adr/0032-files-of-a-prompt-wait-on-the-server.md).
- `watch.rs` ends work that may not go on any more. That asks nothing of any service, so it goes on while one is slow. Another loop there deletes sandboxes that nobody used for 7 days.
- `settings.rs` is what the owner sees and changes, and `administrators.rs` the little that administrators do.

On the web, everything about a bot is below `/bots/{bot}`. Those routes ask for a `Mine`, which only `Bots::mine` makes, and only for the owner.
A few routes below `/sessions/{session}` are also for sessions of bots: reading, writing, answering and stopping. They ask for `Uses`, which says whether it is the person's own session or one of their bot's. `Bots::session_of` decides that.
All others only find the person's own sessions.

All loops read the tables again every few seconds. So a restart loses nothing, and what the loops tell each other in memory only makes them faster. On a server without bots, they wait in `presence.rs` until there is one.
Whoever handles or shows a thread holds its lock in memory, because there is one server. Stopping an agent doesn't wait for it. None works while the server is closed after a restore.

```mermaid
sequenceDiagram
  participant A as Agent
  participant G as git in the sandbox
  participant W as Worker
  participant V as Server
  participant H as GitHub
  A->>V: open_repository, a tool that the server answers
  V->>V: is it one of the bot's? Notes the thread's branch in bot_work
  V->>G: runs open.sh, which clones
  G->>W: http://127.0.0.1:3129/git/owner/name
  W->>V: the same, with the ID of the sandbox
  V->>H: may the bot's owner read this repository?
  V->>H: with a login for this one repository, for an hour
  H-->>G: files, passed on while they arrive
  A->>G: git push
  G->>V: reads which branches change, before any files
  V->>H: may the bot's owner change it?
  V->>H: only if all are the thread's own, and the last part after one more look
  A->>V: pull_request
  V->>H: asks the same again, then opens it or changes the one that is there
  A->>V: merge_pull_request
  V->>V: asks the thread, and notes the commit in bot_merges
  V->>H: asks the same again, and merges that commit, once someone pressed Merge
```

The way of `git` is the one of [shared models](#how-models-are-shared), so every worker that knows those also passes this on. With an older one, `open_repository` says that it is too old. The worker says which sandbox asks, and a host can only do that for its own.

### The connection to Discord

```mermaid
stateDiagram-v2
  [*] --> Look: asks about the app
  Look --> Refused: token refused
  Look --> Waits: something is missing
  Look --> Resumes: a session is saved
  Look --> Begins: none is saved
  Resumes --> Connected: Discord sends what was missed
  Resumes --> Begins: too long ago
  Begins --> CatchesUp
  CatchesUp --> Connected: read what was written since
  Connected --> Resumes: connection lost
  Connected --> Look: something is missing now
  Connected --> Refused: token refused
  Waits --> Look: each minute
  Refused --> Look: the owner enters a token
```

- `gateway.rs` holds the connection. One part reads and answers signs of life and clicks, and the other saves everything else in its order. `bots.got_to` has up to where that is.
- `client.rs` asks Discord for things, within its limits, and remembers refused tokens. `rights.rs` works out who may do what in a channel. `server.rs` has channels, roles and people.
- `talk.rs` posts and reads messages and files, `form.rs` gives them their form, and `text.rs` reads what people wrote.
- IDs of messages and threads are saved with zeros in front, so that they sort by time as text. The channel of a direct message begins with `@`.

See [ADR 0079](adr/0079-a-bot-belongs-to-a-person.md), for Discord [ADR 0086](adr/0086-bots-in-discord.md), for the questions [ADR 0080](adr/0080-threads-answer-what-the-agents-of-a-bot-ask.md), for repositories
[ADR 0081](adr/0081-the-server-passes-on-git-for-bots.md), for limits [ADR 0082](adr/0082-usage-limits-bots.md), and for merging [ADR 0083](adr/0083-the-server-merges-for-bots.md).

## How a preview travels

```mermaid
flowchart LR
  page["Riley's swarm page<br/>https://192.168.1.20:8080"] -->|"opens a port, gets a link"| server["Server"]
  preview["Riley's preview<br/>https://[::ffff:c0a8:114]:28080"] <-->|"requests, WebSockets"| server
  server <-->|"through the worker,<br/>one stream for each"| helper["Sandbox helper"]
  helper <--> program["Development server<br/>localhost:5173"]
```

1. The helper lists the ports that programs listen on. Nothing opens by itself.
2. Riley opens one. The server remembers which browser may see it, and gives a link that works once.
3. The preview has another host than the swarm, so browsers keep the two apart. The server changes
   what each side says about its address, and keeps its own cookie to itself.
4. The page of a session can show it next to the conversation, in a frame. No other website can. That preview has a cookie of
   its own, which only works there. See [ADR 0076](adr/0076-only-the-swarms-page-shows-a-preview-inside-it.md).
5. As soon as Riley closes it, signs out or loses the sandbox, every connection breaks.
6. Riley can share one port with others who have an account. They get a preview of their own through a link that Riley sends
   them, and nothing else of the sandbox. See [ADR 0077](adr/0077-people-share-a-preview-with-a-link.md).

If the swarm has a domain, previews are at a name under another one, `SWARM_PREVIEW_NAME`. The server refuses names
that browsers count as the same site, and each browser confirms that before a preview opens. Behind a proxy, all
previews arrive at the server's one port, and it finds the right one by the name and port in the `Host` header. See
[ADR 0047](adr/0047-previews-with-a-domain-need-a-second-one.md).

Why it is safe, and what isn't, is in
[ADR 0038](adr/0038-previews-have-an-address-of-their-own.md).

## How a forwarded port travels

```mermaid
flowchart LR
  client["Database client<br/>127.0.0.1:5432"] <--> plugin["OpenCode on<br/>Riley's computer"]
  plugin <-->|"one connection for each,<br/>raw bytes"| server["Server"]
  server <-->|"through the worker,<br/>one stream for each"| helper["Sandbox helper"]
  helper <--> program["Database<br/>localhost:5432"]
```

1. Riley runs `/swarm-ports` and picks a port of their sandbox. OpenCode then listens at `127.0.0.1`. **Open in browser** first
   asks that port for its first page, and tries TLS if no website answers, but reads only how the answer begins.
2. For each connection, OpenCode checks the server's certificate, sends its token and asks for the
   port. After that, both sides only pass on bytes.
3. The server ends a connection in which a browser sends its sign-in to the swarm.
4. OpenCode always has one request open that ends when the port does, so it hears why at once.

Why it is safe, and what isn't, is in
[ADR 0046](adr/0046-devices-forward-ports-as-raw-bytes.md).

## How OpenCode connects

The plugin runs in OpenCode's terminal interface, next to the user's local work. It
starts no service, and opens no port except as said below. Until the user signs in with `/swarm`, it contacts
nothing. After that, it asks every few seconds whether an agent waits for an answer, and
less often while the server doesn't reply. It never waits for that, so a server that is
offline can't slow OpenCode down.

1. The plugin asks the server for a code, and shows it with the server's address.
2. The user enters the code in their browser, reads what the device could do, and allows
   or refuses it. Meanwhile the plugin asks every few seconds, using a long secret.
3. Once allowed, the server gives the device a token, which the plugin keeps in a file
   that only the user's account can read.

Devices use `/api/device/` and send their token with each request. The server only
answers what is listed there. Web pages use the rest of `/api/` with a cookie.

People can also add phones with OpenCode Mobile, unless an administrator turned that off with `SWARM_PHONES=off`. The app takes the swarm for a
computer with OpenCode. The server passes a list of its requests on to an OpenCode that runs for that
person in a container, and refuses all others. `crates/server/src/phones/rules.rs` has the list. Files that the app
sends never get there, because the server keeps them for their prompt itself. See
[ADR 0056](adr/0056-phones-only-reach-a-list-of-an-opencodes-routes.md).

Once a minute, the server adds a minute to each session whose agent is at work (`long_work.rs`). When that reaches the hours that its owner
chose, devices, the web page and phones say so. See [ADR 0085](adr/0085-the-server-counts-how-long-agents-work.md).

The server also sends notifications to those phones, through a service of the app's maker that can't read them. See
[ADR 0060](adr/0060-phones-get-notifications-that-only-they-can-read.md).

Remote sessions are normal sessions in OpenCode, where the plugin answers in place of a model. See
[ADR 0042](adr/0042-remote-sessions-are-normal-sessions-in-opencode.md). The plugin has pages of its own only for what
OpenCode can't show: a long question, the changes of an agent, and a plan for several agents. The list of remote sessions
opens as a panel next to a session. While a page or the panel is open, the plugin asks the server for what is new. Closing
it ends that, and the agents go on.

When an agent waits for an answer, a line at the bottom of OpenCode says so, whatever the
user does there. It never takes what they type. The question opens only when the user asks
for it, and only there can they answer, once all of it was on the screen. The server uses the
first answer, wherever it came from, and the line goes away everywhere.

For a new session, the plugin reads the address and branch of the repository that the user works
in, and what isn't pushed. It runs the user's own Git for that, only when they start one. A
repository's settings can name programs for Git to run, so the plugin turns those off, allows no
connections and gives up after five seconds. It takes passwords out of addresses, and sends the
address only once the user starts the session.

The plugin can copy an API key that the user saved in OpenCode to the server, where it becomes
an AI connection. It asks OpenCode for no secret until the user has typed `yes` below the name of
the key and the server. It sends the key once, only for services that the server knows, and only
if it looks like an API key of that service. See
[ADR 0034](adr/0034-devices-can-add-ai-keys.md).

The plugin opens a port only in two cases, and only on `127.0.0.1`. One is a port that the user
[forwards from a sandbox](#how-a-forwarded-port-travels). The other is for the time while they sign in
to a ChatGPT account. That one takes one answer with the right secret, and closes after that, when the
user gives up, or after 15 minutes. It opens a link from the server only if that leads to OpenAI's
own page and asks for exactly what agents need.

The plugin only shows what it receives. It takes control sequences out of every answer, and
never runs or opens anything because of one, except that link to OpenAI after its check. Commands and changed files stay exact, with hidden
characters made visible. How entries become a conversation is the same code in the plugin and
the web pages, in `plugin/src/conversation.ts`. So are the words for questions and changes.

## How OpenCode returns after a disconnect

- Everything in the plugin that talks to the server shares one view of the connection, in
  `plugin/src/link.ts`. Web pages use the same code for the session they show. Attempts get
  rarer, up to every 15 to 30 seconds, or 90 in the background. Each waits a bit longer by
  chance, so that not all clients return at once. They start over when the person presses a
  key, also during an attempt, when the computer wakes up, and when any request gets through.
- An interruption shows once it has lasted six seconds, so a restart of the server doesn't.
- A connection can also go silent without ending. A request without an answer in ten seconds
  counts as lost, and so does a session's stream that says nothing for 40. The server says
  something every 15. When something gets through again, whatever heard nothing since the
  trouble began is asked for again, because another network leaves old connections silent.
- After sleeping, timers are late and old connections are often gone. The plugin notices that
  by the clock, asks for everything again at once, and starts counting the six seconds anew.
- A session continues after the last entry that the plugin has. It takes each number once,
  and drops unfinished text, which the server sends again.
- The plugin gives each prompt an ID, also the first one of a new session. The server keeps
  those IDs and takes each only once. If the connection breaks while something is sent, the
  plugin asks the server whether it arrived, and tells the person if it didn't. It never sends
  a prompt or an answer again by itself, because the person may have changed their mind.
  Choosing another AI connection works in the same way. If the session stopped, ended or lost
  its AI connection meanwhile, a prompt that didn't arrive stays on the page.
- The files of a prompt go first, and only when the person sends it. A file that arrives twice
  replaces itself, so if the connection breaks, the plugin sends it again once the server
  answers, and then the prompt. If that breaks off three times or the person stops it, the
  prompt isn't sent, and both stay in the prompt box. The next attempt sends the missing ones.
  The same happens once two minutes have passed by the clock since the person sent it, so that
  no prompt goes by itself when they open their laptop the next morning.
- Whatever isn't only read gets a new connection. Older ones may have gone silent.

## How another version of OpenCode is built

An administrator can try a release of OpenCode that the swarm wasn't tested with. A container beside
the server, `builder`, builds the agent daemon with it and tries it. The container has no network, and one
socket leads to the server.

```mermaid
sequenceDiagram
  participant B as builder
  participant S as Server
  participant N as npm's registry
  B->>S: I'm here, and from this version of the swarm
  S->>B: Build OpenCode 2.7.0
  B->>S: Which versions of these packages are there?
  S->>N: The same
  B->>S: The lock file with npm's choice
  S->>N: Are these signed, and where were they built?
  B->>S: The proofs fit, OpenCode's release built them
  B->>S: The packages of the lock file
  S->>N: The same, compared with their checksums
  B->>S: The finished program
  Note over B,S: From here on, the builder gets nothing any more
  B->>B: Runs the new version and tries each part
  B->>S: Which parts passed
  B->>B: Ends, and starts again with empty memory
```

The server refuses a version if any part fails, except for the ones about Claude and ChatGPT plans. An
administrator can use a version that only fails there, after a warning. Why it is built like this, and what
a bad version could still do, is in
[ADR 0062](adr/0062-other-opencode-versions-are-built-beside-the-server.md).

## How GitHub's `gh` runs beside the server

GitHub's own program, `gh`, can sign people in to GitHub without an app of the swarm. A container beside the server, `github`,
has it, unchanged, and a small program of ours that runs it, the keeper. Why it is there is in
[ADR 0084](adr/0084-githubs-own-gh-connects-accounts.md).

```mermaid
sequenceDiagram
  participant S as Server
  participant K as Keeper
  participant G as gh
  participant H as GitHub
  S->>K: Get a new login for this one
  K->>G: Starts it, with a folder in memory
  G->>K: Connect me to github.com
  K->>S: Connect me to github.com
  S->>H: Opens the connection
  G->>H: What renews the login, encrypted
  H->>G: A new login. The old one has ended
  K->>S: The new login
  S->>K: Saved, you can forget it
```

- The container has no network, no secret of the server and no database. The server lets it to `github.com` and
  `api.github.com`, and to nothing else. `crates/github/src/lib.rs` has everything that the two can say to each other.
- The keeper knows three jobs: sign in, get a new login, and end one. Each has a folder of its own in memory, with one login
  at most, and nothing is left of it afterwards.
- **GitHub ends the old login before the new one arrives, so a new one must never get lost.** The keeper holds it until the server has
  saved it, also if the server ends in between. Nothing ever kills `gh` while it renews a login. If the container has to
  end, it finishes first. Only a server that ends in the very moment when GitHub answers can lose one, because it crashed or because
  GitHub took longer than the 8 seconds that a normal stop waits. Its owner then signs in again.
- **Someone can give up while they sign in.** Once `gh` has a login, the keeper lets it finish and then ends that login at GitHub.
  If GitHub gives a login but can't say whose it is, `gh` forgets it. Then nobody has it, but GitHub still shows it.
- The version of `gh` and its checksums are in `deploy/Dockerfile`. `crates/github/tests` runs exactly that one, with a made-up
  GitHub.

## Which versions work together

The plugin and the server send a number with everything they say to each other, in the header
`swarm-device-version`. It is `VERSION` in `crates/server/src/web/devices.rs`, which says when
to raise it, and in `plugin/src/server.ts`. A test compares the two. It has nothing to do with
`PROTOCOL_VERSION`, which the server and its hosts use.

- Each side knows the oldest version of the other that it works with. The server refuses older
  plugins, and the plugin stops using older servers. Both say which one to update. A plugin
  that sends no number has version 1. Signing out works with every version.
- New addresses, fields and types of entries don't need a new number, because the other side
  ignores what it doesn't know.
- A question that isn't only about allowing or refusing what it shows needs a `kind`. A plugin
  that doesn't know the kind shows the question, but nobody can answer it there.

Which version of the swarm the plugin is from matters only to people, in `/swarm-details`. In a copy of the repository, `./version`
says it. The package at npm has its number in it. For the server's version, `plugin/src/about.ts` asks npm whether it exists. From Git,
OpenCode installs the plugin with npm's code, which leaves nothing of Git but writes the commit into a `package-lock.json`. So
`about.ts` fetches the commits of the repository without their files, and names that commit as `./version` would. It only
offers the server's version if its commit is on `main` or `develop`. Otherwise a server could name a commit that a stranger brought
to the same address with a pull request.

OpenCode reads its settings again when its file watcher reports a change, and can miss one. It then goes on with the old plugin until
`opencode reload`, or until its service starts again. So for a plugin from npm or Git, `plugin/src/missed.ts` compares the plugins that
OpenCode knows with the ones in its settings files, and `/swarm-details` only suggests the reload if they differ.

After a reload, OpenCode keeps the old plugin for each answer that is at work, next to the new one. The old one can't ask anything any
more, because OpenCode closes its forms. So it lets go of remote sessions once the new one is there (`untilNext` in `plugin/src/native.ts`),
and that goes on with them and asks again. If no new one comes, such as because it was removed or doesn't load, the question is gone from
OpenCode and the agent waits. It can still be answered on the web page.

The server also lets in older workers, from `OLDEST_WORKER` in `crates/protocol/src/lib.rs`, so
that hosts can be updated after it. The host's page says which ones still wait for that. A worker
that is newer than the server is refused, so the server always goes first. While a worker is
connected, the server knows its version. On a host that is too old for it, nobody can sign in to
Claude, npm or `gh` from the page, which says so before anything opens there.

The built agent daemon says in its first line what it is, such as its OpenCode, its protocol and
which OpenCode people can go back to (`agent/label.mjs`). `source` is a checksum of what it was
built from, and the same on every system. `oldestWorker` is the protocol of the oldest worker that
it runs on. That only rises when the daemon needs something new from its worker, so that a new
OpenCode doesn't need every worker to be updated first. `agent/oldest/` has what that worker offers,
and the tests run the daemon with only that.

The server's image has the agent daemon too, in the file that `SWARM_AGENT_PROGRAM` names. The server
saves it when it starts, and hosts whose worker came with another one fetch it, unless
`SWARM_ONLY_OWN_AGENT=1` is set there. So a daemon can know more or less than its worker. In the
server, `daemon_protocol` in the database says what a person's daemon on a host knows, and
`hosts.protocol` what the worker does.

## Decisions

- [One personal sandbox per person on each machine](adr/0024-one-personal-sandbox-per-machine.md)
- [OpenCode runs every managed agent](adr/0002-opencode-agent-runtime.md).
  Embedding it through the SDK is a working assumption.
- [One agent daemon per user on each host](adr/0003-one-agent-daemon-per-user.md)
- [One host can offer several machines](adr/0011-hosts-offer-machines.md)
- [Traffic goes through the central server](adr/0004-central-server-relays-traffic.md)
- [Session history is copied to the server](adr/0005-copy-session-history-to-the-server.md)
- [The server and worker are written in Rust](adr/0006-rust-server-and-worker.md)
- [Every sandbox type uses one backend interface](adr/0007-generic-sandbox-backends.md)
- [Each sandbox request has its own stream](adr/0013-separate-streams-for-sandbox-requests.md)
- [Sandboxes have no network and use a proxy](adr/0014-sandboxes-have-no-network.md)
- [Machines can have a normal network](adr/0026-machines-can-have-a-normal-network.md)
- [Programs connect without knowing the proxy](adr/0052-programs-connect-without-knowing-the-proxy.md)
- [The server stores data in PostgreSQL](adr/0008-postgresql-for-the-server.md)
- [Administrators manage the swarm in web settings](adr/0010-manage-the-swarm-in-web-settings.md)
- [The web pages use Mantine](adr/0012-mantine-for-the-web-pages.md)
- [AI credentials go to the agent daemon](adr/0009-send-ai-credentials-to-the-agent-daemon.md)
- [Agent daemons run like sandboxes](adr/0015-agent-daemons-run-like-sandboxes.md)
- [Agents ask before they run commands](adr/0016-agents-ask-before-they-run-commands.md)
- [The server answers for agents that work without asking](adr/0074-the-server-answers-for-agents-that-work-without-asking.md)
- [The server counts how long agents work](adr/0085-the-server-counts-how-long-agents-work.md)
- [Devices sign in with a code and use only what is listed](adr/0017-devices-sign-in-with-a-code.md)
- [Changes are compared with a copy in the daemon](adr/0018-compare-changes-with-a-copy-in-the-daemon.md)
- [Virtual machines are small and have one connection](adr/0019-small-virtual-machines-with-one-connection.md)
- [Sandboxes directly on a host have an account each](adr/0054-sandboxes-directly-on-a-host-have-an-account-each.md)
- [Accounts on a Mac stay with one person](adr/0067-accounts-on-a-mac-stay-with-one-person.md)
- [An agent on a Mac runs under a profile of macOS](adr/0068-an-agent-on-a-mac-runs-under-a-profile-of-macos.md), which no Mac offers yet
- [The worker of a Mac stays in one place](adr/0078-the-worker-of-a-mac-stays-in-one-place.md), so that macOS asks only once about the local network
- [The plugin comes from npm too](adr/0070-the-plugin-comes-from-npm-too.md), published by the same workflow as everything else
- [Repositories only give agents text](adr/0020-repositories-only-give-agents-text.md)
- [A session keeps what its agent was told](adr/0073-a-session-keeps-what-its-agent-was-told.md), so that AI services don't read everything anew
- [Interrupted work waits for its owner](adr/0021-interrupted-work-waits-for-its-owner.md)
- [The server makes its own certificate](adr/0022-the-server-makes-its-own-certificate.md)
- [Claude plans stay in the agent daemon](adr/0023-claude-plans-stay-in-the-agent-daemon.md)
- [Terminals stay in the sandbox helper](adr/0027-terminals-stay-in-the-sandbox-helper.md)
- [Previews have an address of their own](adr/0038-previews-have-an-address-of-their-own.md)
- [Previews with a domain need a second one](adr/0047-previews-with-a-domain-need-a-second-one.md)
- [Only the swarm's page shows a preview inside it](adr/0076-only-the-swarms-page-shows-a-preview-inside-it.md)
- [People share a preview with a link](adr/0077-people-share-a-preview-with-a-link.md)
- [Each Claude plan has a folder of its own](adr/0049-each-claude-plan-has-a-folder-of-its-own.md)
- [Devices forward ports as raw bytes](adr/0046-devices-forward-ports-as-raw-bytes.md)
- [Phones only reach a list of an OpenCode's routes](adr/0056-phones-only-reach-a-list-of-an-opencodes-routes.md)
- [Phones get notifications that only they can read](adr/0060-phones-get-notifications-that-only-they-can-read.md)
- [Phones trust an authority that can sign nothing more](adr/0061-phones-trust-an-authority-that-can-sign-nothing-more.md)
- [A sign-in provider only says who someone is](adr/0053-a-sign-in-provider-only-says-who-someone-is.md)
- [Usage is counted from OpenCode's log](adr/0028-count-usage-from-opencodes-log.md)
- [Files pass through the server and are never run there](adr/0029-files-pass-through-the-server.md)
- [ChatGPT plans on a host are each person's own decision](adr/0033-chatgpt-plans-are-each-persons-own-decision.md)
- [A plan has a login on each computer](adr/0075-a-plan-has-a-login-on-each-computer.md)
- [Devices can add AI keys, but only when their owner confirms it](adr/0034-devices-can-add-ai-keys.md)
- [Requests to shared models go through the server](adr/0039-model-requests-go-through-the-server.md)
- [GitHub's own `gh` connects accounts, with a short code](adr/0084-githubs-own-gh-connects-accounts.md)
- [Each person has their own GitHub App](adr/0031-each-person-has-their-own-github-app.md), for connections from before
- [Files of a prompt wait on the server, and agents get them as files](adr/0032-files-of-a-prompt-wait-on-the-server.md)
- [Devices share tools with agents, and the server asks about them](adr/0035-devices-share-tools-with-agents.md)
- [Shared MCP servers at a web address have their own sign-in](adr/0048-shared-mcp-servers-at-a-web-address-have-their-own-sign-in.md)
- [Passkeys belong to the server's one address](adr/0040-passkeys-belong-to-one-address.md)
- [A new model waits on the server for the next prompt](adr/0041-a-new-model-waits-for-the-next-prompt.md)
- [Backups have the database, and one key stays apart](adr/0030-back-up-restore-and-upgrade.md)
- [Versions are tags, and channels are branches](adr/0064-versions-are-tags-and-channels-are-branches.md)
- [develop publishes betas, and main stable versions](adr/0065-develop-publishes-betas-and-main-stable-versions.md)
- [A version's tag says what its downloads are](adr/0066-a-versions-tag-says-what-its-downloads-are.md)
- [Each host sets up the image for its sandboxes](adr/0072-each-host-sets-up-the-image-for-its-sandboxes.md)
- [One program carries the scripts of its version](adr/0069-one-program-carries-the-scripts-of-its-version.md)
- [Each person has a share of a machine](adr/0036-give-each-person-a-share-of-a-machine.md)
- [Only Claude's sign-in runs next to a daemon](adr/0037-only-claudes-sign-in-runs-next-to-a-daemon.md)
- [The server starts the agents of a plan, after one approval](adr/0051-the-server-starts-the-agents-of-a-plan.md)
- [Hosts bring back sessions that are newer than a backup](adr/0044-hosts-bring-back-newer-sessions.md)
- [Unused sandboxes sleep](adr/0045-unused-sandboxes-sleep.md)
- [A bot belongs to a person](adr/0079-a-bot-belongs-to-a-person.md)
- [Threads answer what the agents of a bot ask](adr/0080-threads-answer-what-the-agents-of-a-bot-ask.md)
- [The server passes on Git for bots](adr/0081-the-server-passes-on-git-for-bots.md)
- [Usage limits bots](adr/0082-usage-limits-bots.md)
- [The server merges for bots](adr/0083-the-server-merges-for-bots.md)
- [Hosts fetch the agent daemon from the server](adr/0055-hosts-fetch-the-agent-daemon-from-the-server.md)
- [An agent daemon changes when nobody's work is lost](adr/0059-an-agent-daemon-changes-when-nobodys-work-is-lost.md)
- [Other OpenCode versions are built beside the server, without a network](adr/0062-other-opencode-versions-are-built-beside-the-server.md)

## First version

The first version covers sign-in and access, machines and sandboxes, and a full
remote session. Proposed order, where each stage works and is tested before the
next starts:

1. **Sign in and join a host.** Alex creates an account, joins a host and defines
   the machines it offers, and the server shows them online. Access
   checks and audit events exist from the start.
2. **Run a command in a Docker sandbox.** The server asks the worker to create a
   sandbox, run a command through the helper and delete it.
3. **Hold a remote session.** Alex's agent daemon runs a prompt, edits a file in
   the sandbox and copies the history to the server.
4. **Use it from plain `opencode`.** The plugin signs in, picks a machine, sends
   a prompt and shows the reply, diff and approvals.
5. **Add QEMU.** The same tests pass on a VM without changing the server, daemon
   or plugin.
6. **Add Riley.** Two users work on one machine at once, and tests confirm
   neither can reach the other's sessions, credentials or sandboxes.

## Still open

- Importing a repository's commands, agents and MCP servers safely
