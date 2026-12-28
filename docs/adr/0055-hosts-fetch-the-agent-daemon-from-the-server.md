# Hosts fetch the agent daemon from the server

OpenCode has a new version often. It is part of the agent daemon, which came with the worker, so
Alex had to build and restart the worker on every host for each of them. Now the server's image has
the agent daemon too, and hosts fetch that one from their server.

**This gives the server more power than before.** Whoever takes over the server, or can write to its
database, can now run their own code in every agent daemon. They could read AI keys, sessions and
answers before that. What they couldn't get are the logins of Claude and ChatGPT plans, which never
leave their host ([ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md)). With a program of their
own in the daemon, they can. Alex accepted that, because they run both the server and the hosts, and
a swarm with an old OpenCode is a risk too.

They still don't get the host. The worker runs such a program only in the daemon's container, which
has no network, no Docker and no root on the host. The worker itself and the sandbox helper never
come from the server, for the reason in [ADR 0030](0030-back-up-restore-and-upgrade.md).

**A host can refuse.** With `SWARM_ONLY_OWN_AGENT=1`, its worker takes no program from the server, and
runs the one that it was built with. That is decided on the host, so the server can't change it. The
page says that such a host is updated by hand. No worker has ever fetched programs without having this
setting.

## What the server has

- One program, which came with the server's image. **No route takes a file or an address**, not even
  from administrators. So nobody can bring in another one with only a browser.
- It keeps the one from before, so that people can go back, and each one that a daemon still runs.
- Hosts, people, agents and sandboxes can't add any. A host only says how far it is with one that the
  server has. What it says about its own is shown and compared, and never run anywhere else.

Only a host's own connection can fetch a program, and only the one that this host should have. Each
fetches one at a time. Up to four hosts do so at once, and others wait. While a restored server is closed, hosts get none and keep
what they have.

The worker compares the file with the checksum that the server named. That finds damage on the way,
and doesn't help against the server itself. Only signed releases would. Today everyone builds the
swarm from source, so there is nobody who could sign one. The program's first line has room for a
signature later.

## Which one fits

The daemon now can be newer or older than its worker, so one number for both isn't enough any more.

- The program says in its first line which protocol it speaks, and which worker it needs at least. A
  host with an older worker keeps what it has, and the page says to update its worker once.
- The server asks "what does this daemon know?" apart from "what does this worker know?". Sessions,
  agents that use models and teams are about the daemon. Networks, ports and signing in are about the
  worker. Claude plans need both. The database has one function for the daemon's number,
  `daemon_protocol`, so nothing can mix them up.
- Hosts with another processor get the same file. It has no part that is only for one, and the build
  fails if that ever changes. On ARM, this was only tried under emulation, never on a real computer.
  There, a program built on x64 passed the check that each host does. A longer test failed, in the
  same way with a program that was built on ARM.
- A host whose worker came with the same daemon has nothing to fetch. Two builds of the same source
  can differ by some bytes, so this compares what they were built from (`source`), and not the file.

## Trying it on a copy first

Each host tries a program once in an empty container. That doesn't show whether it can go on with
sessions that another version of OpenCode wrote. A daemon that starts and then fails with the next
prompt would be worse than an old one. So before a daemon changes, the worker stops it and lets the
new program answer a prompt in a copy of its sessions. The daemon's own files change only after that.

- **The copy stays in the daemon's container,** so nobody else can read it. It has no logins and no
  long outputs of commands. It is removed whatever comes out, and once more at each start of a
  daemon, in case the worker was ended in the middle.
- **Copying and checking take 2.5 minutes at most,** because prompts wait meanwhile. After that, it
  counts as failed. With one CPU and 1 GB of memory, a database of 3.3 GB took 19 seconds to copy and
  12 to check.
- **It needs disk space** for the copy, for changing its whole database once, and 256 MB more. With
  less, nothing is copied, and the page says why the daemon didn't change.
- **Nobody reads about someone's work there.** The page and the worker's log only have the step that
  failed, and the log the exit code. What OpenCode says about a problem can quote a conversation, so
  it is dropped. That makes failures harder to understand.
- The check could run while the old daemon goes on working. Then what people do meanwhile wouldn't be
  in the copy, so it could miss what breaks the new one.

## Changing, and going back by itself

The server says when a daemon changes, because only it knows whether someone's work would be lost. The
worker does it at once, or at the daemon's next start if it doesn't run or the program isn't ready.

- **The worker writes down which program each daemon runs** before it starts another one. So after a
  crash at any point, the daemon goes on with one that understands its files, and nobody has to guess.
- **What failed is only tried again if an administrator asks,** also after the worker has restarted. Each
  try would interrupt that person.
- **A new program counts once the daemon answers for the first time.** If it ends before that, or
  doesn't answer for 2.5 minutes, the one from before comes back, after the same try on a copy, because
  the files may have changed by then. The server only hears that the change failed. Time in which the
  host can't reach the daemon's container doesn't count.
- **If neither the new nor the old one can run, somebody has to look at it.** The person reads that in
  their sessions. Administrators read why on the page, whatever the host should run by then, because
  otherwise it would be gone from there once they went back. The page never says whose agent it is. The
  worker only tries again after an hour, because each try copies all of the person's conversations. "Try
  again" or another choice works at once. On a host that refuses the server's programs, neither reaches
  the worker, so there only the hour or a new start of the worker helps.
- **If a list from the server says nothing about programs, nothing changes.** Otherwise, a new
  connection or a restore would send every daemon back to the worker's own program.
- **A host that begins to refuse goes back to its own program** at the next start of its worker, also
  without a list from the server. If its own can't go on with someone's files, that person's daemon
  doesn't start. They read in their sessions that an administrator has to look at it, and
  administrators read on the page "OpenCode on your hosts" why, and what helps. Neither the server's
  program nor one that could damage their conversations runs there. The other one stays on the disk,
  so taking the setting back helps.

## Consequences

- The server's image and its database are some megabytes larger. So are backups.
- Building the server's image also builds the agent daemon. A server that was started without one
  works, and its hosts keep what came with their workers.
- A worker that is from before this can't fetch anything. Each host needs its worker updated by hand
  once more.
