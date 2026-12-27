# Send approved AI credentials to the agent daemon

When a provider lets the platform store a credential, the central server sends
only the approved one to that user's agent daemon. The daemon keeps it in memory
and calls the provider directly. Routing every model call through the server
would keep keys off machines, but the server would then have to support every
provider's API and carry all model traffic.

## Consequences

- Anyone with root on a machine can read the keys in use there. Only register
  machines trusted with them.
- The daemon must not write these keys to its database, logs or crash reports,
  or pass them to a sandbox.
- Disconnecting a credential must stop the work using it and clear it from the
  daemon. During an outage this can take until the machine's outage limit.
- Shared local models still need a path that hides their endpoints and secrets.
