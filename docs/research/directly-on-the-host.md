# Machines that run directly on the host

What we tried for [#53](https://github.com/briandilley/oc-swarm/issues/53) on 2026-12-27, before
building it. All of it ran in a virtual machine with Debian 13 (Linux 6.12, systemd 257, Docker
26.1). A stand-in took the place of the server's program, with the same protections as in
`deploy/compose.yaml`, next to a real PostgreSQL. **Nothing was tried on macOS.** What we say about
it comes from its manual pages.

**In short:**

- Ordinary accounts keep work away from files, secrets, backups and Docker, also on the server's own
  computer.
- They don't close the network. Every account reaches the port of the swarm's database, where
  only the password stops it, unless the database stops listening on the network.
- A small program with root rights and six requests is enough to make, start, stop and delete the
  accounts. The worker itself needs no rights.
- Our helper, terminals, logins for `git` and the agent daemon work in an account after small
  changes.
- On Linux, limits for CPU, memory and processes hold. The one for storage needs extra work.

## What an ordinary account reaches

We tried the same things twice from an account without any groups: started plainly, and started by
systemd with [settings](#settings-for-systemd) that close more.

| What | Plain account | With the settings |
| --- | --- | --- |
| Docker's and containerd's sockets | closed | closed |
| `deploy/secrets`, `deploy/.env` and a backup | closed | closed |
| Docker's volumes, with the database's files | closed | closed |
| The owner's home folder and SSH keys, other sandboxes, the worker's key | closed | closed |
| Environment of other people's programs | closed | closed |
| `sudo`, `su`, `pkexec`, starting services of the system | closed | closed |
| Files that everybody may read, such as an `.env` in `/srv` | **open** | closed, for folders that we name |
| Names and command lines of all programs, also of those in containers | **open** | closed |
| Readable files of others in `/tmp` and `/dev/shm` | **open** | closed |
| The system's D-Bus, and what systemd tells about services | **open** | closed |
| `cron` and `at` | **open** | closed |
| The address where rented servers get credentials, `169.254.169.254` | **open** | closed |
| The port of the server, also if only this computer may open it | **open** | **open** |
| The port of the swarm's database, at its container's address | **open**, asks for the password | **open**, asks for the password |
| Another container's database that has no password | **open** | **open** |
| Services on `127.0.0.1` | **open** | **open** |
| Abstract Unix sockets, which aren't files and have no permissions | **open** | **open** |
| Namespaces of its own, a part of Linux that has had serious flaws | **open** | **open**, see [tools](#which-tools-break) |

- **The database's port is open.** `internal: true` in Compose keeps containers from getting out.
  The computer itself has an address in that network, so all of its accounts can connect. If
  PostgreSQL only listens on a Unix socket in a volume that it shares with the server
  (`listen_addresses=`), the port is gone. We tried that: the server's side still connects, and an
  account can't reach the volume.
- **A number is an identity.** The server's container runs as user 65532. A program on the host
  with the same number read the server's encryption key through `/proc/<process>/root`. One with
  number 70 read the database's files. Docker's protections didn't prevent that. A program with
  number 70001 could do neither. So accounts need numbers that no container uses.
- The same is true today for agent daemons. Their containers run as user 1000, often the number of
  the first person on a Linux computer. A program with that number read the environment of such a
  container without root, so the API keys in there aren't safe from that person.

### What can't be closed

- A serious flaw in Linux opens everything, because everybody shares one system.
- Whoever gets the worker's own account controls all sandboxes of the host. If the worker runs with
  `sudo`, as the README says, or its user is in the group `docker`, that is the same as root. The
  small program with root rights then adds no protection against a flaw in the worker. It does on
  hosts where the worker has neither.
- Files that everybody may read stay readable outside the folders that we name.
- All accounts share the ports of the computer. One person's agent can open the development server
  that another person's agent has started, or take its port first.

## Is it the server's own computer?

Linux gives each start of the computer a random ID, `/proc/sys/kernel/random/boot_id`. It was the
same on the host, in the server's container and in the database's container. So if the server and
the worker see the same ID, they share a system for sure.

A different ID proves nothing. The server may run in a virtual machine on the host, and with Docker
Desktop on a Mac it always does. Comparing the server's address with those of the host finds some of
these cases, but not with a tunnel or another proxy in between. Then only the administrator knows.

## Rights to make accounts

| Way | Result |
| --- | --- |
| `sudoers` with patterns, such as `useradd * swarm-*` | The worker could make an account with number 0, which is root |
| polkit, allowed to manage units named `swarm-*` | A unit with an allowed name ran as root |
| systemd's `DynamicUser` | Making one needs root anyway. The account only exists while it runs, its numbers (61184 to 65519) are also used in containers, and macOS has nothing like it |
| A small root program with a closed list | Works. It takes IDs and numbers, never a path, a command or a setting |

The program listens on a Unix socket that only the worker's user may open. systemd starts one for
each connection and it ends with it, so no root program waits all the time. An account that tried to
connect was refused, and so were an ID with `../` and a name with a space. A request for a sandbox of
another host did nothing.

macOS can start a program for each connection in the same way (`inetdCompatibility` in
`launchd.plist`, which its manual advises against for new projects), limit who may open the socket,
and say who asked (`LOCAL_PEERCRED`).

Numbers from 70000 to 99999 are free on Debian: people get up to 60000, and containers with their
own numbers start at 100000. A number must never be used twice, because files may be left
somewhere.

## Limits, and ending everything

Measured for an account with half a CPU and 200 MB:

| Limit | Result |
| --- | --- |
| CPU | One second of work took 2.1 seconds |
| Memory | A program that took 400 MB was ended. The sandbox went on |
| Processes | systemd sets the limit. Our test program reached the memory limit first |
| Storage | **No limit.** The account wrote 900 MB |

Storage can be limited with a small disk of its own for each account, which we tried: writing
stopped when it was full. Quotas are the other way, and the usual disk of Debian has them turned
off. On macOS, a volume of APFS can have a quota.

**cgroups alone don't end everything.** `cron` and `at` start programs outside of the sandbox's
unit. So after the unit has ended, the root program takes on the number of the account and sends the
signal to everything that Linux lets it reach (`kill(-1)`). It repeats that until nothing is left.

- That ended programs in the background and in sessions of their own in 0.15 seconds, and about
  3,000 programs that kept starting more in 0.4 seconds.
- macOS describes the same signal, so this way needs no cgroups.
- An account that has expired (`useradd --expiredate 1`) can't use `cron` or `at`, and its
  `systemd --user` didn't start. Programs that the worker starts aren't affected.
- When the worker's connection ended, the sandbox ended too, with nothing left. So a worker that
  crashes leaves nothing running, as with virtual machines.
- After deleting, no files, `crontab` or account were left.

## Our own parts in an account

We ran the worker's own tests against accounts, with a throwaway backend. The tests expect the tools
of Alpine, so we put those first in the `PATH`.

| Tests | Passed | Why the others didn't |
| --- | --- | --- |
| Shared tests of backends | 1 of 1 | |
| Helper: commands, input, files, ending | 10 of 13 | They expect user 1000, a system folder that can be written, and an image without a shell |
| Terminals | 7 of 8 | Expects user 1000 |
| Logins and names for `git` | 2 of 3 | Installs its own `gh` in `/usr/local/bin`, which is read-only |
| Locking a host and stopping what runs there | 3 of 3 | |
| Browsing and packing files | 0 of 1 | Everything before packing a folder passed. See below |
| Agent daemons reach only their owner's sandboxes | 0 of 1 | That part passed. A later step expects our proxy |

What has to change:

- **Folders.** `/workspace`, `/home/agent` and `/.swarm` are fixed in our code. We put the account's
  folders there with systemd, but the helper then takes `/workspace` for another disk and refuses to
  pack folders. macOS can't show each account other folders at the same place at all. So the
  folders have to become something that a sandbox tells.
- **The login socket.** The helper offers logins for `git` on the abstract socket `\0swarm-logins`.
  In an account, that name is shared with everybody on the computer. So another person's agent could
  answer or ask there. Our tests passed anyway, so this needs a test of its own. It has to be a
  socket in a private folder, and the helper has to check who asks.
- **The proxy.** The helper opens port 3128 for each sandbox. Accounts use the normal network, so it
  must not do that there.
- **Ports.** When the helper connects to a port in the sandbox, it may reach another person's
  program or a service of the host. Linux says in `/proc/net/tcp` whose port it is. We didn't try
  that.

## The agent daemon

The real daemon started in all three ways below. We gave it no login and no prompt. In an account
it used about 250 MB of memory. A work account couldn't read its files or environment in any of
them. In the two ways with an account, we also tried its memory and to end it, and neither worked.

| Where | Its port |
| --- | --- |
| In a container, as today | closed |
| In an account of its own, without a network (`PrivateNetwork=yes`) | closed |
| In an account of its own, with the host's network | **on `127.0.0.1`, which every account reaches** |

So on a host with Docker, the daemon can stay in its container. Without Docker, an account works as
well on Linux, but we would have to bring Node. macOS can't take the network away from an account, so
the daemon there needs a Unix socket instead of a port. It also writes a file next to its own program
when it starts, so that folder can't be read-only.

## Which tools break

We ran 21 common things: `git`, `gcc`, Node, npm, Python, Cargo, Go, Chromium, bubblewrap, `strace`,
terminals and others. All of them worked in a plain account.

| Setting | What it breaks |
| --- | --- |
| Our [settings](#settings-for-systemd) | bubblewrap |
| `RestrictSUIDSGID` | Our own helper, because it blocks the system call `openat2` |
| `RestrictNamespaces` | Chromium, unless it runs with `--no-sandbox`, and bubblewrap |
| `SystemCallFilter=@system-service` | Chromium in the same way, bubblewrap, `strace` |
| `MemoryDenyWriteExecute` | Node, npm, Chromium, bubblewrap |
| `ProcSubset=pid` | Chromium, bubblewrap, and one of `ps`, `top`, `free` and `df` |
| Landlock, only the session's folder can be written | `git config --global`, npm, Go, Chromium, bubblewrap, `ssh-keygen` |
| Landlock, the session's folder and the home folder can be written | Chromium, unless it runs with `--no-sandbox`, and bubblewrap |

With Landlock, a session could neither read nor change the folder of another session. The version
that leaves the home folder open breaks little, so it's worth having. It helps against mistakes, not
against an attacker, because sessions still share the home folder with its settings and logins.

On macOS, `sandbox-exec` does something similar. Its manual page calls it deprecated.

## Settings for systemd

`NoNewPrivileges`, an empty `CapabilityBoundingSet`, `LockPersonality`, `RestrictRealtime`,
`KeyringMode=private`, `RemoveIPC`, `PrivateIPC`, `PrivateTmp`, `PrivateDevices`,
`ProtectProc=invisible`, `ProtectSystem=strict`, `ProtectHome`, `ProtectKernelTunables`,
`ProtectKernelModules`, `ProtectKernelLogs`, `ProtectControlGroups`, empty folders of its own for
`/run` and `/dev/shm`, `InaccessiblePaths` for `/srv`, `/mnt`, `/media`, `/var/lib/docker`,
`/var/spool` and `/var/log`, and `IPAddressDeny=169.254.0.0/16`.
