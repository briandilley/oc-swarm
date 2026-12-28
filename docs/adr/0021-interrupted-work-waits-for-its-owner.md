# Interrupted work waits for its owner

When an agent is interrupted, nothing continues it except a new prompt from its owner. That
is so after a restart of its daemon, the worker or the host, after losing access or the
connection to the server, after disconnecting its AI connection, and after its owner stopped its
sandbox.

OpenCode goes on by itself when it starts again. It can't know how far a command got, and
running it twice may do harm. It could also cost money while nobody looks. OpenCode has no
setting for this, so our daemon holds back every agent that was at work until it has
stopped it, before the agent asks an AI service anything.

An agent also asks nothing while its sandbox is gone. When someone loses access, the worker and
the daemon hear of it independently, and the sandbox has to stop at once, even if nobody reaches
the daemon. The end of a command would then look to the agent like any other result, and it
would take another step. So before each request, the daemon opens a connection to the sandbox. The
worker refuses that from the moment it stops one, before anything in there ends.

**"Stop" holds too.** An agent that its owner stopped only goes on once they write to it. Neither
their local agent nor another agent of the same plan ([ADR 0051](0051-the-server-starts-the-agents-of-a-plan.md))
can wake it, or it would start again seconds later. The same is so after every interruption above. If
the local agent stopped it with its own tool, the local agent may also continue it, unless the owner
pressed "Stop" as well. An agent that had nothing to do when someone pressed "Stop" is just done, and
anyone may go on with it.

## Consequences

- The session says that its owner stopped it, and that writing to it continues it. That is a note
  and no problem. An agent that tries to write to it hears that it can't, and nothing is kept.
- The server learns from the device whether a person or the local agent does something. This keeps
  a local agent from going on against its owner's will, but not a program that leaves that out.

- The session says why its agent stopped. What the agent did until then stays, and commands
  without a result are marked as interrupted.
- After a restart, the agent learns with the next prompt that it was interrupted, and to do
  only what it is asked then.
- OpenCode takes a few seconds to come to interrupted work, and a new prompt waits for that.
  If OpenCode doesn't come to it, our daemon ends it without OpenCode after 30 seconds. Only
  a turn that starts with a new prompt may go on, so nothing goes wrong if OpenCode is late.
- A prompt that waited when its daemon ended, and that the agent hadn't started on, may still
  run. Nothing of it had happened yet.
- Nothing chooses another AI connection. The owner picks one and a model, and the same
  conversation goes on in the same sandbox. The new service then gets the whole conversation.
- The check comes before every request to an AI service: those of agents and subagents, each
  step of Claude Code, titles, summaries, and another try after a failed one. It takes a few
  milliseconds. A request that has already begun goes on until the daemon hears that it has to stop.
- After a crash, the agent waits while the worker starts its sandbox again, and the session says
  so. If that fails, the server stops the agent. If the sandbox isn't back after two minutes,
  the daemon ends the turn. A worker that doesn't answer counts as a sandbox that is gone.
- The server only takes it as failed if the sandbox was just starting, or if the worker says that
  there is no place for it any more. Workers also report a failure while their host is too busy to
  say what runs, and those sandboxes may go on.
- When its owner stops an agent without its sandbox, no command ends early. A step can still begin
  in the moment before the daemon hears of it.
- A restart of the daemon ends long work that OpenCode could have continued.
- The sandbox helper keeps track of everything that a command starts, also if that hides
  its origin, and ends it with the agent's work. A program that ends the helper's part for
  its command can escape this until the sandbox stops. It still has no more access than the
  sandbox.
