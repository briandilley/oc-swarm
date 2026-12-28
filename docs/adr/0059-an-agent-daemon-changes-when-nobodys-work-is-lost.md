# An agent daemon changes when nobody's work is lost

Hosts have the server's agent daemon ([ADR 0055](0055-hosts-fetch-the-agent-daemon-from-the-server.md)),
but changing to it restarts OpenCode. All sessions of a person on a host share one daemon, so one
restart is felt in all of them.

**An administrator chooses.** Nothing changes just because the server was updated. **Hosts >
OpenCode** has a button for all hosts, and the server keeps one choice for each host. If somebody
else chose in the meantime, it refuses, and the page shows what is true now. The audit log names
the administrator, the host and both versions.

**The server decides when, and the worker does it at once.** Only the server knows of prompts that
wait. It decides in one change that holds the daemon and its sessions, as for sandboxes that fall
asleep ([ADR 0045](0045-unused-sandboxes-sleep.md)). Sending a prompt holds the same
daemon, so a prompt is either seen by the change or waits for it.

| What keeps a daemon from changing | New prompts wait |
|---|---|
| An agent or subagent at work, or one that has to stop | yes |
| A prompt that was sent and isn't read yet | yes |
| Conversations that the server doesn't have yet, or that are being deleted | yes |
| A question to its owner, for up to a day. A new daemon wouldn't know it | no |
| A command that an agent waits for, or that it left running on purpose | no |
| Signing in to or out of a plan | no |

An agent that is silent for a day counts as done. A daemon that doesn't run changes at its next
start, and new daemons start with what was chosen.

**A prompt waits for 10 minutes at most.** Otherwise the daemon of a busy person would never change.
So while others of their agents finish, new prompts to idle sessions wait for up to 7 minutes. The
change itself has 3 more. Its session says why it waits. After that, whatever runs gets the prompt,
and the server tries again an hour later. Prompts to an agent at work never wait for others, and
neither does what agents of a plan write to each other. Where a question or a command is in the way,
waiting wouldn't help, so nothing waits.

**A daemon that couldn't change goes on with what it had.** The page says that and why. The server
doesn't try the same program there again by itself, because each try would interrupt that person.

## Consequences

- Someone who always has a question open or a command running can keep an old version for long. The
  page only says that some agents are still at work.
- While a restored server is closed, nothing changes.
