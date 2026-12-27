# Copy session history from hosts to the central server

Each agent daemon writes sessions to its own OpenCode database and continuously
copies the history to the central server. OpenCode keeps the local storage it
expects, while users can read past sessions when a host is offline or lost.

## Consequences

- The daemon's database is authoritative while a session can still run there.
  The server's copy is for reading, search, audit and recovery.
- Copying must resume after a disconnect without losing or duplicating history.
  Show when the server's copy is behind.
- History written just before a disk failure may be lost if it was not copied.
- The server's copy contains source snippets. Only the session's owner can list,
  read or delete it. Remove saved AI keys before keeping it, and include it in
  backups.
- Administrators can't read any of it, not even redacted or with an entry in the
  audit log. The project's owner confirmed this, instead of an earlier requirement.
- Administrators can't tell that a session exists either. The audit log never says
  so. It shows the sandbox of a session like any other, so its entries about sandboxes
  leave out their names.
- Deleting a session removes the server's copy at once and the host's copy when
  the host is connected. The server remembers what a host still has to delete.
- Uncommitted files stay on the host. This copies conversation history only.
