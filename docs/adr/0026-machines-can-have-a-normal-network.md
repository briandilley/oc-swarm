# Machines can have a normal network

Without a network, sandboxes are safest, but many tools don't work or need extra settings
([ADR 0014](0014-sandboxes-have-no-network.md)). So an administrator now chooses for each
machine how its sandboxes connect:

- **Normal network:** like any program on the host. Project code can then also reach other
  devices at home and services on the host.
- **Through the proxy:** as before. Never to the home network or the host. Since
  [ADR 0052](0052-programs-connect-without-knowing-the-proxy.md), most tools work there without extra
  settings too.

There is no default. Nothing can run on a new machine until someone has chosen, because
either choice surprises whoever expected the other one. Machines from before keep the
proxy. This changes ADR 0014, which knew only the proxy, and
[ADR 0019](0019-small-virtual-machines-with-one-connection.md), which gave virtual machines no network.

## What stays closed with a normal network

- **Other sandboxes and agent daemons.** Each sandbox is kept apart from all others.
  Sandboxes directly on the host aren't, see
  [ADR 0054](0054-sandboxes-directly-on-a-host-have-an-account-each.md): they can connect to every
  container that has a network, also to ports that it doesn't publish.
- **Services that only the host itself should reach**, because they listen on `127.0.0.1`.
  Docker decides this by itself, and Docker Desktop lets sandboxes reach them. The page
  says so where it's the case.
- **Agent daemons' own connections.** They hold the logins, so they never get a network, and
  still only reach AI services through the proxy, whatever their owner's machine uses.

Nothing listens on the addresses of the host or the home network because of this.

## Docker

All sandboxes of a host share one Docker network with connections between containers turned
off. A network for each sandbox wouldn't keep them apart any better, and Docker has room
for only about thirty by default, for everything on the host together.

Docker enforces this with firewall rules, and its settings can turn those off without
saying so. So the worker doesn't trust the version or the settings, and tries it with two
containers that only live for a few seconds. It does that before it first offers the normal
network, and again when Docker restarts, its settings change or the network is new. If the
two can reach each other, this host can't have the normal network, and the page says why
and what to change. If they can reach the host's `127.0.0.1`, the page warns, also before
someone chooses.

What a check leaves behind, also one of an earlier worker, goes away in the background, and
no sandbox waits for that. Docker sometimes refuses to remove a container, so the worker tries
again until nothing is left. It never removes a network that a sandbox is connected to.

Firewall rules can also go away without Docker noticing, for example when Debian's `nftables`
service restarts. So while a sandbox has the normal network, the worker tries again every hour.
The last result counts until there is a new one. Only a check that found them connected stops
sandboxes, not one that didn't work.

Sandboxes on one network could pretend to be its gateway, which takes a right that they
don't have, not even as root.

A new container always starts without a network, and every start sets the one that is
chosen now before anything runs. Between leaving one network and joining the other, a
container has none, so nothing opens if the worker ends at that moment.

## Virtual machines

They still have no network card, and QEMU gets no new rights. Our helper, which is the
first process inside, offers Linux a network device and takes what programs send there. It
handles TCP itself, with a small library (`smoltcp`). The worker only gets "connect to this
address and port" on the connection that exists anyway, and makes the real connections.

The usual alternative is a program such as `passt` next to QEMU. It would have to be
installed on every host, and it reads packets from untrusted code while it has all the
network rights of the worker's user. Here, that happens inside the virtual machine, and a
mistake there opens nothing.

The worker treats every request as hostile. It refuses the host's own addresses
(`127.0.0.0/8` and `0.0.0.0/8`), those of rented servers for their credentials
(`169.254.0.0/16` and a few others), multicast and broadcast, and every container
that Docker runs on the host. A virtual machine can have 256 connections at the same time, and
more wait for their turn. That also limits what the worker keeps in memory for it.

The worker connects from the host, which reaches every container by its address, also on ports
that nobody published, such as the database of a media server. Docker keeps containers away
from those, so virtual machines shouldn't get there either. The worker knows Docker's bridges
by their names (`docker0`, `br-` and an ID, or our own), and asks Docker about bridges with
other names. One that isn't Docker's, such as `br0`, is often the home network itself and stays
within reach. So do the host's own addresses with the ports that containers publish there. If
Docker doesn't say, the worker refuses.

Names are looked up by the host's own name servers. Nothing listens for a sandbox, so
nothing can connect to one.

## Switching

Files stay either way.

- **To the proxy:** at once. The worker stops every sandbox that has the normal network and
  starts it again with the proxy. What runs in it ends.
- **To the normal network:** at each sandbox's next start, because opening isn't urgent and
  a restart would end someone's work. Its page says so until then.

A host says which network each sandbox really has. The page calls a switch to the proxy done
only once none has the normal network any more. While a host is offline nobody can know that,
so the page doesn't claim it.

Docker can get stuck on a single container and then not stop it for a long time, or not until
the computer restarts. We can't solve that, but nobody may think that such a sandbox is closed:

- The machine's page says how many sandboxes still have the normal network, and to restart the
  host's computer if it takes too long.
- The worker lets no new command, prompt or terminal into a sandbox from the moment it hears
  that the sandbox has to close. It doesn't wait for Docker's answer.
- It tries again until it works. Each sandbox is stopped on its own, so the others don't wait.
- If Docker can't even say what runs, what the host said last still counts.
  Locking the host and other kinds of sandboxes don't wait for its answer for long.

## Older workers and restored servers

The server also lets in workers from before this, which is version 27 of the protocol. Such a
worker doesn't know networks. It never says which one a sandbox has. It gives new sandboxes the
proxy, but if somebody went back to it from a newer one, it leaves a running container on the
normal network, and starts a stopped one with that again. So:

- The server refuses the normal network for a host with such a worker, and says that it needs an
  update first.
- It has every sandbox stop that had the normal network last, or whose machine has it. They
  don't start again until the worker is new enough, and then do so by themselves.
- What such a worker reports never counts as closed. The page says that the worker is too old to
  tell.

A backup can bring back a machine's normal network, and what its sandboxes had then. The server
is closed after a restore, so nothing runs. Until a host has said what its sandboxes have now, the
page says that nobody knows. What the machine should have comes from the backup, so the page for a
restored server tells administrators to look at that.

## When the worker is gone

A host that loses contact with the server stops its sandboxes after the outage limit. The
worker does that, so it only works while there is a worker. Virtual machines end with
theirs. Docker's containers go on without one, which was harmless while they couldn't reach
anything.

So the worker has to be started again after it ends, for whatever reason, and then applies
the limit itself. The README says how. For a worker that runs without a service manager, a
small process of ours waits until the limit has passed, and then stops the containers that
have a normal network. It does nothing if a worker is back.

## Consequences

- There is only IPv4, and virtual machines can't ping. Programs find the other addresses of
  a name without a delay, because the sandbox has none of its own for IPv6.
- Docker can't keep sandboxes away from `169.254.169.254`, where a rented server gets its own
  credentials. Blocking that would need root on the host. The worker tries whether something
  answers there and warns. Such a host should use virtual machines or the proxy.
- Containers can look up the names of others on their network. Those only consist of random
  IDs.
- Existing images for virtual machines lack a driver. `swarm-worker prepare-image` has to run
  once more, and until then a machine with that image can only use the proxy.
- Up to an hour can pass until the worker notices that something cleared the firewall rules.
- The worker only recognizes Docker's bridges. A virtual machine can reach what other programs,
  such as Podman or libvirt, run on bridges of their own.
- A virtual machine's connection keeps its place while the other side takes nothing of what
  was sent, even after its program has ended. The worker can't tell that from a slow one. At
  worst, a sandbox runs out of its own places until it stops.
- The worker sees where a virtual machine connects, but keeps no record. The list of blocked
  connections only exists with the proxy.
- Whoever takes over a virtual machine completely can reach the same as project code in it.
- A machine that runs directly on the host will always have the normal network.
