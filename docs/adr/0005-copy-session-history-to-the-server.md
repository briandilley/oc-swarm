# Copy session history from machines to the central server

Each agent daemon writes sessions to its own OpenCode database and continuously
copies the history to the central server. OpenCode keeps the local storage it
expects, while users can read past sessions when a machine is offline or lost.

## Consequences

- The daemon's database is authoritative while a session can still run there.
  The server's copy is for reading, search, audit and recovery.
- Copying must resume after a disconnect without losing or duplicating history.
  Show when the server's copy is behind.
- History written just before a disk failure may be lost if it was not copied.
- The server's copy contains source snippets. Apply the transcript access,
  redaction and audit rules, and include it in backups.
- Uncommitted files stay on the machine. This copies conversation history only.
