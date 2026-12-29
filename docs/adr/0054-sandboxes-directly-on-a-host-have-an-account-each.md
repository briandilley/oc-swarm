# Sandboxes directly on a host have an account each

Some work needs the computer itself, such as its own tools or, later, Xcode on a Mac. So a machine can
now also run its sandboxes directly on the host, without a container or virtual machine. Linux comes
first. The [prototype](../research/directly-on-the-host.md) shows what we tried before.

**Each sandbox gets an account of the computer that is made only for it.** Not one for each person,
because two sandboxes of one person can belong to different projects and hold different logins. And
never the account of whoever owns the computer, whose files, keys and logins agents could then read.

It is another backend ([ADR 0007](0007-one-sandbox-backend-interface.md)). Sessions, terminals, files, ports
and logins for Git work as with the others, and the same tests run on it.

## Why a program with root rights

Only root can make accounts and start programs in them. The worker talks to the server and to code
that nobody trusts, so it shouldn't be root for that. A small program does it instead,
[`crates/accounts`](../../crates/accounts/README.md), which an administrator installs.

- systemd starts it for each request, and only the worker's user may ask. Nothing with root rights
  listens to anyone else.
- It takes a sandbox's ID, its size and the files for it. Never a path, a command or a setting. So
  whoever takes over the worker controls the sandboxes, but doesn't become root this way. If the
  worker's user may use Docker or `sudo`, that is the same as root, and this protects nothing.
- It only touches accounts that it has a record of. The numbers from 70000 to 99998 are each used once.
- The worker remembers owner, machine and size itself, and only knows sandboxes that it made for this
  host. It treats the program's answers with care too: only expected numbers and folders get through,
  and a list that was cut off never means that sandboxes are gone.

The alternatives were `sudo` rules for `useradd` and `systemd-run`, which would let the worker start
anything as root, and accounts made by hand, which nobody would do for each sandbox.

## What is kept apart

An account can't open files of other sandboxes, of the computer's owner, of the worker or of the
swarm's server, and can't use Docker. It sees no programs of others and can't end them. `/tmp` and shared
memory are its own. It can't change the system, and nothing in there can get root rights.

systemd limits memory, processors and processes, for each sandbox and for all of them together. The
second limit is the administrator's, in a file that only root can change.

## What isn't

**This is the weakest kind of machine we have.** It fits people who trust each other and what their
agents run. The page says so and asks for a confirmation.

- **Everybody shares one Linux.** A serious flaw in it opens everything, also the server's database if
  that is on the same computer. In a container that is similar. In a virtual machine, it isn't.
- **Everybody shares the network.** It's always the host's normal one, because nothing in between could
  hold an account to the proxy of [ADR 0014](0014-sandboxes-have-no-network.md). So agents reach the home
  network and all services on the computer, also those that listen on `127.0.0.1`. Of the containers'
  rules in [ADR 0026](0026-machines-can-have-a-normal-network.md), only one holds: the address where rented
  servers get their credentials is closed. They also reach every container that has a network by its
  address, on ports that it doesn't publish too, and so sandboxes in containers with the normal network.
  Those with the proxy, agent daemons and virtual machines have no address there.
- **Every program on the computer can reach what an agent opens on `localhost`,** such as a development
  server, in other sandboxes too. **It can also take that port first** and answer in its place.
  Previews and forwarded ports are safe from that, because the helper asks Linux whose program it is.
  Firewall rules could close this between sandboxes. That is a ticket of its own.
- **Files that everybody may read stay readable,** except in folders where people usually keep their own,
  such as `/home` and `/srv`.
- **There is no limit for storage.** A sandbox can fill the disk.
- **Shared models have no address there.** Everybody on the computer could open that port, and so use the
  models of the sandbox's owner. Agents use shared models as before, only other programs can't.

## One connection for each sandbox

`start` runs our helper in the account, and the worker's connection is its input and output. **When that
ends, everything in the sandbox ends,** also what the sandbox tries to keep, and also if the worker
crashes. So nothing runs that nobody watches.

- **An update or restart of the worker ends what runs, as with virtual machines.** Containers go on.
  The sandboxes start again by themselves, with their files, but without the commands and terminals.
- If the helper ends, the sandbox does too. In a container, only a new helper would start.
- There can't be a second helper. The backend keeps the one connection and passes on others through
  it.
- A sandbox counts as running only once its helper has answered. Before that, the program has already
  said that it started. If the helper ends in between, only the host's logs know why, and the message
  says where to look.

## Agent daemons stay in containers

They hold people's logins and need more protection than project code. So a host needs Docker for agents,
also if all of its sandboxes run directly on it. Without it, the server refuses the session and says
why, before anything is made. Terminals, files and everything else without an agent work.

Accounts for daemons come with [#51](https://github.com/briandilley/oc-swarm/issues/51), because Macs need them.

## Consequences

- It needs systemd and the second version of cgroups. The host's page says what is missing and what to
  do. A new problem shows there within about a minute, and a fix within seconds.
- There are no images. The administrator installs the tools for everybody, and agents install the rest
  in their home folder.
- Each sandbox has its folders at a place of its own, so nothing may assume `/workspace`. Prompts and pages
  get the folder from the worker.
- The program comes with a version. The worker says which side is older if they don't fit together,
  and never updates the program itself.
- The tests need a real systemd. That doesn't start in a container without more rights, so they run in a
  small virtual machine, which adds a few minutes to `./check`.
- On a Mac, accounts can't be deleted, so they work differently there. See
  [ADR 0067](0067-accounts-on-a-mac-stay-with-one-person.md).
