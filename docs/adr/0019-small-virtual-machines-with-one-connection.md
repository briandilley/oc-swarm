# Virtual machines are small and have one connection

With the QEMU backend, each sandbox is a virtual machine with its own Linux. Containers
share the host's Linux, so one mistake in it can open the host to project code. A virtual
machine puts the processor's own separation in between.

Each one has only a disk, a connection to the host worker and a way to give memory back.
It has no network card, screen or shared folder. With the normal network
([ADR 0026](0026-machines-can-have-a-normal-network.md)), and since
[ADR 0052](0052-programs-connect-without-knowing-the-proxy.md) also with the proxy, programs inside connect
through that one connection too. Our helper is its first process, and
nothing else runs until the worker asks for it. It needs the processor's help through
KVM. Without that QEMU would be many times slower, so the worker says what is missing
instead.

## The connection

The worker starts QEMU with one end of a private socket, which becomes a serial port
inside. Every connection to the helper is a stream on it, as in
[ADR 0013](0013-separate-streams-for-sandbox-requests.md). The usual alternative, vsock,
needs more rights on the host, and other programs there could connect to it.

## Images

Docker images don't contain a Linux kernel, so virtual machines need images of their own.
`swarm-worker prepare-image` downloads Alpine Linux, in a version and with checksums that
are part of the worker. It fills the disk inside a virtual machine, because an archive
could attack whatever unpacks it. The helper isn't in the image. The worker supplies it
at every start, so their versions always match.

A sandbox only stores its changes to the image. It keeps its own link to the image's
files, so replacing an image doesn't affect it.

## Limits

A process of ours sits between the worker and QEMU. It pauses QEMU when it has used its
share of the processor, and turns it off if it fills up the host's disk.

## Saving files

Linux inside keeps new files in memory for a while. So a virtual machine first ends all
processes, then saves, and only then turns itself off. It gets as long as it needs,
because a slow or busy disk may need minutes. The process next to QEMU sees whether it
still saves something. After ten seconds without that, or ten minutes in total, it ends
the virtual machine. The page says that it's still saving.

Nothing inside has to turn itself off, so the limits for the processor and the disk
count until the end. Code that has taken over the whole virtual machine can therefore go
on for ten minutes after someone stopped it or lost access. It has no network then,
because the worker has let go of its only connection.

A mark in the sandbox's folder says that not everything is saved yet. It's there from
the start until the virtual machine has turned itself off, so it also stays after a
crash or a power cut. The page then says that the newest files may be missing. A worker
that is asked to end waits for its virtual machines too, because the whole computer may
be turned off next. Only a sandbox that is being deleted ends at once.

## A full disk

Sandboxes can together store more than the host's disk has room for. If it filled up,
every virtual machine would get errors while it writes, and could lose files. So there
are two marks:

- With less than 2 GB left, a virtual machine that still takes more space is turned off
  in order, and no other one can start. Its owner reads why, and it starts by itself
  once there is room. Virtual machines that only write a little go on, because the
  shortage isn't their fault.
- While it saves its files during a shortage, a virtual machine may take as much more
  space as it has memory, because it can't have more than that left to save. Then it's
  paused until there is room, and so is every virtual machine that saves files while
  less than 512 MB are left. This doesn't count as hanging, but the ten minutes still
  end it, and its owner hears that files may be missing.

Something else on the host can still fill the disk. We could only prevent that by reserving
the whole space for each sandbox, which would leave room for only a few.

## If project code takes over QEMU

Project code would have to take control of QEMU itself to get out. It could then do what
QEMU's process may do on the host. Without root that is a lot, because the worker's user
often may use Docker, which leads to everything. So there are three layers, and each works
without the others:

| Layer | Where it works | What it closes |
| --- | --- | --- |
| A filter for system calls | On every Linux, also without root | New connections of every kind, signals, other processes, their memory and their priority |
| Landlock's rules | From Linux 5.13 on, if it is turned on | Files. Newer versions add TCP (6.7), signals and abstract sockets (6.12), Unix sockets (7.1) and UDP (7.2) |
| Namespaces | If the worker is root, or the host allows user namespaces | Everything above, because the host's files, networks and processes don't exist there |

QEMU also gets nothing that the worker was started with by mistake, such as open files.
As root, each virtual machine has a user ID of its own and no other groups. Without
root, Linux doesn't let a process give up its groups, so QEMU keeps the one for Docker.
The layers close the way to its socket.

On a host with neither Landlock nor namespaces, files stay open: without root all those of
the worker's user, and with root those that every user may read. We don't refuse such a
host, because a virtual machine there still protects more than a container. The page for
setting up a machine says so, and what to do about it. The worker finds out by trying, not
from the version of Linux.

What always stays open is what QEMU needs: KVM and therefore Linux itself, the sandbox's
own disk, reading its image, and the one connection to the worker, which doesn't trust
what arrives there. It can also read the host's programs, and use up to 2 GB more memory
than the virtual machine has. Without namespaces it can find out whether a file exists.
A mistake in KVM or in the rest of Linux could still open the host.

## Consequences

- Virtual machines end with their worker, even if it crashes. A new worker starts them
  again. Files stay, but running commands are lost. In return, no process has to be
  found again or ended by its number, which could by then belong to something else.
- Backends now say whether they can be used, what to do if not, and which images they
  have. Administrators see this while they set up a machine.
- Agent daemons ship as a program for a container image. They keep using the host's
  container backend, whatever their machine uses. A host without one can run commands in
  virtual machines, but no agents yet. People hear that before they start a session.
- The prepared image has no Git, so agents can't start from a repository there. Alpine
  deletes old versions of its packages, so a pinned one would soon be impossible to
  download. The README shows how to make an image that has Git from a container instead.
- Hosts need Linux for now. A Mac could run virtual machines with its own Hypervisor
  framework (HVF), which QEMU supports too, but nothing here uses or confines that yet
  (#51). The page lists QEMU on such a host and says that it needs Linux.
- A virtual machine needs at least 128 MB, and Linux takes a part of it. QEMU's own
  20 MB or so isn't shown or counted.
- Updating Alpine means changing its version and checksums in the worker. Existing images
  and sandboxes keep the version they were made with.
