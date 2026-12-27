# Virtual machines are small and have one connection

With the QEMU backend, each sandbox is a virtual machine with its own Linux. Containers
share the host's Linux, so one mistake in it can open the host to project code. A virtual
machine puts the processor's own separation in between.

Each one has only a disk, a connection to the host worker and a way to give memory back.
It has no network card, screen or shared folder. Our helper is its first process, and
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
share of the processor, and ends it when the host's disk is almost full. QEMU runs
without root, with no way to start programs or to open files it wasn't given. If the
worker runs as root, each machine gets a user ID of its own.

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
- A virtual machine needs at least 128 MB, and Linux takes a part of it. QEMU's own
  20 MB or so isn't shown or counted.
- Project code would have to take over QEMU itself to get out. Linux then still keeps it
  away from the host's files from version 5.13 on. It keeps it off the network if the
  worker runs as root, or from version 6.7 on. On older versions without root, nothing
  but QEMU's own code does.
- Updating Alpine means changing its version and checksums in the worker. Existing images
  and sandboxes keep the version they were made with.
