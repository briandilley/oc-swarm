# Agent daemons run like sandboxes

The host worker runs each person's agent daemon in a container of its own, made
through the same [backend interface](0007-generic-sandbox-backends.md) as sandboxes.
It has the same helper, the same limits and
[no network interface](0014-sandboxes-have-no-network.md). This gives each daemon the
separate identity, private files and network limits that
[ADR 0003](0003-one-agent-daemon-per-user.md) asks for, without a second way to
isolate programs.

Two things differ from a sandbox. Its proxy only reaches the AI services its sessions
use, and it can ask the worker to run commands in sandboxes of the same person.

## Consequences

- OpenCode's own web tools can't reach the host or home network, even if turning them
  off fails, because the daemon has no other way out.
- The daemon runs OpenCode's tools by sending each command to the sandbox's helper. It
  never controls Docker. The worker checks the sandbox's owner every time.
- The key for an AI service is added to each request as it leaves the daemon. OpenCode
  works with a placeholder, so its database, logs and errors never contain the key.
- Project code never runs beside the daemon's memory, which holds the keys.
- A daemon's container has a user number that nobody on the host has, 61000. Sandboxes have 1000,
  which images expect, but so does the first person on many Linux computers. A program of theirs
  could read a container with that number without root. Docker can't change it, so a daemon from
  before moves when it starts: it gets a new container with a copy of its home folder. The old one
  only goes once the copy is saved on the disk and the new one has started. Until then the old one
  counts, also for older workers. If a move fails, the daemon goes on in the old one.
- Each active person needs memory for a daemon, about 500 MB in a first test. The
  worker stops it when idle and counts it toward the host's limits.
- The daemon ships as one JavaScript file that the worker copies into a standard Node
  image, so there is no image of our own to publish.
