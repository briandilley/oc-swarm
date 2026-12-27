# Interrupted work waits for its owner

When an agent is interrupted, nothing continues it except a new prompt from its owner. That
is so after a restart of its daemon, the worker or the host, after losing access or the
connection to the server, and after disconnecting its AI connection.

OpenCode goes on by itself when it starts again. It can't know how far a command got, and
running it twice may do harm. It could also cost money while nobody looks. OpenCode has no
setting for this, so our daemon holds back every agent that was at work until it has
stopped it, before the agent asks an AI service anything.

## Consequences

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
- A restart of the daemon ends long work that OpenCode could have continued.
- The sandbox helper keeps track of everything that a command starts, also if that hides
  its origin, and ends it with the agent's work. A program that ends the helper's part for
  its command can escape this until the sandbox stops. It still has no more access than the
  sandbox.
