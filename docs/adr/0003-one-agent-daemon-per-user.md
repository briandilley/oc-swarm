# Run one agent daemon per user on each machine

Each user gets a separate agent daemon process, session database and set of
credentials on every machine they use, started on demand. OpenCode's SDK does
not treat instance selection as an authorization or storage boundary, so
sharing one process would leave users' credentials and sessions separated only
by our own code. We accept more memory use for each active user.

## Consequences

- If Alex and Riley both work on one machine, two agent daemons run there. The
  machine worker starts, stops and limits them.
- Separate processes only isolate users if the operating system does too. Each
  daemon needs its own identity, private files and network limits.
- One user's tasks on a machine share a daemon, so a crash can interrupt all of
  them. Their project code still runs in separate sandboxes.
- This depends on the working assumption in [ADR 0002](0002-opencode-agent-runtime.md)
  that our daemon embeds the OpenCode SDK. Revisit it if that changes.
