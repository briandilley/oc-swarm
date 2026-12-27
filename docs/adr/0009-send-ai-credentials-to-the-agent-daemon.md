# Send approved AI credentials to the agent daemon

When a provider lets the platform store a credential, the central server sends
only the approved one to that user's agent daemon. The daemon keeps it in memory
and calls the provider directly. Routing every model call through the server
would keep keys off hosts, but the server would then have to support every
provider's API and carry all model traffic.

## Consequences

- Anyone with root on a host can read the keys in use there. Only register
  hosts trusted with them.
- The daemon must not write these keys to its database, logs or crash reports,
  or pass them to a sandbox.
- Disconnecting a credential must stop the work using it and clear it from the
  daemon. During an outage this can take until the host's outage limit. The person is told
  which machines didn't confirm it, and how to revoke the key at the provider.
- The daemon forgets a key by dropping it. JavaScript can't overwrite it in memory, so
  parts may stay there until the daemon stops.
- If an agent still has something to say when its key is disconnected, the server keeps an
  encrypted copy until that has arrived, only to take the key out of it. No daemon gets it.
  While a host is offline or disconnected by an administrator, that lasts until it is back,
  or until it, the session or the person is removed.
- Logins that the platform may not store never come to the server. People sign in to their
  [Claude plan](0023-claude-plans-stay-in-the-agent-daemon.md) in the daemon itself, which
  keeps that login on disk. It has to survive restarts, and only Claude Code can renew it.
- Shared local models still need a path that hides their endpoints and secrets.
