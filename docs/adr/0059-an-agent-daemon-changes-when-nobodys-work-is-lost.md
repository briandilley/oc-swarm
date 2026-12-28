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

Whoever signs in has 15 minutes for that, and their daemon doesn't change until those are over, also if
they are done sooner. An agent that is silent for a day counts as done. A daemon that doesn't run changes at its next
start, and new daemons start with what was chosen.

**A prompt waits for 10 minutes at most.** Otherwise the daemon of a busy person would never change.
So while others of their agents finish, new prompts to idle sessions wait for up to 7 minutes. The
change itself has 3 more. Its session says why it waits. After that, whatever runs gets the prompt,
and the server tries again an hour later. If the change takes longer, the prompt waits until a daemon
answers, so it never gets lost. Prompts to an agent at work never wait for others, and
neither does what agents of a plan write to each other. Where a question or a command is in the way,
waiting wouldn't help, so nothing waits.

**On each host, one daemon changes after the other.** If one couldn't, it goes on with what it had, and
the server tries no others there until an administrator chooses "Try again". The page says why. So a
mistake that only shows with real conversations interrupts one person on each host, and not all of
them. Those that don't run at that time still try it at their next start.

## Going back

One click goes back to what each host was to run before, in the same way and with the same rules.
**The older OpenCode opens the same database,** so all conversations stay, also those from after the
update. Going back to a copy from before the update would lose them.

Not every older version can do that. So the page only offers it if the program that would be left names
that version in its label (`goesBackTo`). Each build of the agent daemon tests that with one version.
If a host has another one, the page says before the update that there is no way back.

**A new version of the swarm often has the same OpenCode.** Then only our own part of the program
changes, and going back always works. That part keeps some files next to OpenCode's: how workspaces
were when sessions started, what their projects tell agents, and logins of plans. All programs since
protocol 44, the first ones that can change, write and read them with the same code. **So a change to
these files has to stay readable for older programs with the same OpenCode.** If that isn't possible,
the label has to say so first. The page and the audit log speak of the "agent program" only where the
version of OpenCode doesn't tell the two apart.

A program that never worked on a host is nothing to go back to. Hosts keep the one from before, so
that going back needs no download.

## Consequences

- Someone who is never done keeps the old version. A question stops counting after a day, and so does a
  command that an agent waits for. One that was left running on purpose, such as a development server,
  counts until nobody has used its sandbox for some hours, which is a setting of the host. So who
  works there every day and never ends it keeps the old version too. The page only says that some
  agents are still at work.
- Administrators can't stop that work to update sooner. It would be other people's, and nothing
  needs the newer version that urgently.
- While a restored server is closed, nothing changes.
