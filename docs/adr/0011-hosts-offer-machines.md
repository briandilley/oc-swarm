# Let one host offer several machines

A host is a computer that joins the swarm by running one host worker. A machine
is something on that host a user can pick to run agents. One home server might
offer "Linux containers" and "Windows VMs" as separate machines. This lets an
administrator set the system, sandbox backend, access rules and limits for each.
Treating the whole computer as one machine would apply access and limits to
every system on it.

## Consequences

- Hosts have an identity, a connection, an outage limit and total capacity.
  Machines have a system, a backend, Runner grants, a network policy and a budget.
- A host's machines share its capacity. The host worker checks both the machine's
  budget and the host's remaining capacity before starting anything.
- Users see machines, not hosts. Two machines on one host go offline together.
- Each user has one agent daemon per host, which serves all their machines there.
- Revoking a host affects all its machines. Draining works on either.
