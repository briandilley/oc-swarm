# Route client and machine traffic through a central server

OpenCode clients and machine workers both open connections to one central
server. It authenticates users, checks access, records audit events and relays
traffic to the right agent daemon. This keeps access rules in one place and
lets machines work without accepting inbound connections. Direct connections
would reduce delay, but every machine would then have to enforce access itself.

## Consequences

- When Alex opens a remote session from a laptop, the traffic goes from the
  laptop to the central server and then to the machine.
- If the central server is unavailable, users can't reach remote sessions and
  new launches stop. Running tasks continue until the machine's outage limit,
  which is 60 seconds by default. An administrator can raise it per machine to
  ride out restarts and upgrades, accepting that access revoked during an outage
  can take that long to apply.
- The server sees session traffic, so it must be trusted with prompts, code
  excerpts and tool output.
- On a single-machine installation, the server and the machine worker run on
  the same computer and use the same connection path.
