# Programs connect without knowing the proxy

With the proxy, a sandbox had no network at all ([ADR 0014](0014-sandboxes-have-no-network.md)).
Programs that don't know the proxy, such as Git over SSH, `psql` or Java, couldn't connect to
anything, even where an administrator had approved it.

**Now each of these sandboxes has a network device whose other end is our helper.** Programs look up
names and connect as on any computer. The helper asks the worker for each connection, by name, and the
worker decides by the same rules as for the proxy. There is a second way to ask, but still only one
place that decides. This extends ADR 0014 and changes none of its rules about what can be reached.

## Names

The helper answers every question for a name itself, with an address from `198.18.0.0/15` that only
means that name, and only in this sandbox. When a program connects there, the worker gets the name. It
looks it up, checks the addresses and connects to exactly what it checked.

- Two names on one real address stay two names, so approving one doesn't open the other.
- Only for approved names does the worker say beforehand whether they exist. It never asks anyone about
  others, because the question alone could carry data out. Those get an address, and connecting to
  it is refused.
- Nothing trusts the helper. A sandbox that lies about a name only asks for something else, which it
  could do anyway.

## Virtual machines

Our first process is root there, so it makes the device, as it already did for the normal network
([ADR 0026](0026-machines-can-have-a-normal-network.md)). There is still only one connection to the worker
([ADR 0019](0019-small-virtual-machines-with-one-connection.md)).

## Containers

Making a device takes a right (`NET_ADMIN`) that no container of ours has, not even for its root. So the
worker starts another container with that right for about half a second. It has nothing in it but our
helper, and joins only the network of this one sandbox, which leads nowhere. It makes the device, hands
it to the helper inside, and is gone.

The helper that holds the device runs as a user of its own, `64998`. Linux then keeps ordinary programs in the
sandbox away from it.

**This doesn't hold for root.** An earlier version of this page said that root has no rights in there either. Since
[ADR 0071](0071-agents-are-root-in-their-containers.md), it has the right to become any user in its container, so also `64998`. Where agents
are root, they can end the helper and use the device themselves. That opens no other site, because the
worker decides each connection outside of the container. We attacked both sides:

| Attack | As user 1000 | As root |
| --- | --- | --- |
| End the helper, read its memory or take its files | Refused | Works, and only harms that sandbox |
| Change the device's routes, or make another | Refused | Refused |
| Wait in the helper's place to get the device | The short container only hands it to user `64998` | Works. The worker still decides each connection |
| Give the helper a device of one's own | It only takes one from root outside of the container | The same, but root can replace the helper |
| Take the place first, so that nobody gets a device | Works, and only harms that sandbox. It goes on with the proxy | The same |

Devices also work in a Docker with user
namespaces, and in Docker Desktop on a Mac with an Intel processor. We haven't tried Docker Desktop on
Apple silicon, Docker without root, SELinux, or hosts with an ARM processor.

**What gets weaker:** what programs send now passes through the network code of the host's Linux, and
the helper can put packets of any kind into it. So can agents themselves where they are root. A mistake there
would be easier to reach from a container than before. Virtual machines have their own Linux and don't have this problem. There is no switch to turn
the device off. The page says next to the choice that virtual machines protect the host better.

## If there is no device

The sandbox goes on with only the proxy, the host's page says so and what to do, and the worker
tries again after a pause of 1 to 60 seconds. Virtual machines try again at their next start.

## What we didn't choose

- **Sending everything to the proxy with firewall rules.** Linux then says "connected" before the
  worker has decided. So programs see a connection that breaks instead of one that is refused, and don't
  try another address. It also depends on what the host's firewall can do.
- **Programs such as `passt` or `gvisor-tap-vsock`.** The first makes the connections itself, by address,
  so the worker couldn't decide by name. The second would need the same right in containers, and read
  hostile packets on the host.

## Consequences

- The proxy and its variables stay. Programs that use it get a sentence about why something is blocked.
  Without it, they only see that the connection is refused. The page lists both.
- Only TCP works. UDP and direct IPv6 addresses are refused at once, so programs that would rather use
  them can fall back. `ping` gets no answer. Sites that only have IPv6 work by name.
- Only addresses can be looked up. `mongodb+srv://` and mail servers need other answers.
- An approved name without a port means 80 and 443, also here. New machines allow port 22 as well for the
  Git hosts on their list. Machines that exist keep their list, see ADR 0014.
- A sandbox can have 256 connections this way, besides those through the proxy. More wait for their
  turn.
- When the worker restarts, all connections end, as before. In a container, the new helper has Linux end
  those that the old one left. Otherwise a program that only waits for data would wait forever.
- Images for virtual machines without the driver, from before ADR 0026, still only have the proxy.
- Agent daemons get no device. They only need the proxy, and hold people's logins.
- The device needs one line of `unsafe` in the helper, which is forbidden everywhere else. It is in
  `device.rs`, with why it is sound.
