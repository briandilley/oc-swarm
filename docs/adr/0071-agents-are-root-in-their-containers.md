# Agents are root in their containers

Agents couldn't install anything with `apt-get`, `apk` or `dnf`. Everything in a sandbox ran as the ordinary user 1000, so whatever a
project needed had to be in the image, and only someone with root on the host could change that.

**In a new container, everything now runs as root, with eight rights and no more.** An administrator can turn that off for each machine. Virtual
machines and sandboxes directly on a host stay as they are.

## The rights

A root without any rights can't install packages, and Docker's usual root has fourteen. We left out each one in turn, with real packages of
Debian, Alpine and Fedora:

| Right | Without it |
| --- | --- |
| `CHOWN`, `DAC_OVERRIDE`, `SETUID`, `SETGID` | `apt-get` fails. `apk` already fails without the first |
| `FOWNER` | `apt-get` warns, and leaves files with the wrong rights |
| `FSETID` | Nothing fails, but `crontab` loses its group right without a word, and no longer works for users |
| `SETFCAP` | `dnf` fails at packages that give a program rights of its own |
| `KILL` | Stopping a command leaves what it started as another user, such as a database |

`SYS_CHROOT`, `AUDIT_WRITE`, `MKNOD`, `NET_RAW`, `NET_BIND_SERVICE` and `SETPCAP` weren't needed for any package, `su` or `sudo`, so they stay out. So does
`NET_ADMIN`, which would let root change its network. `no-new-privileges`, Docker's filter for calls to Linux, and the limits for memory, processors and
processes stay as they were.

`crates/worker/tests/root.rs` names each right once more, so nobody adds one by accident. The containers of agent daemons never get any.

## Older sandboxes, and the switch

- **The label `swarm.root` on a container says what it is.** Containers from before have none, and keep user 1000 until their owner resets
  them. Changing them in place would leave files of two owners in one sandbox.
- **It is on for all machines, also those that exist.** So after an update, a person's next reset gives root. That is weaker than what an
  administrator chose earlier, so the update's guide and the version's note say it.
- **Turning it off counts for each container that isn't made yet.** Those with root keep it until a reset, because someone's work is in
  them. The machine's page says how many there are, also after the machine changed to virtual machines.
- **A restored backup brings back the switch as it was,** or on if the backup is older than this. So the page of a restored server and the
  guide tell administrators to look at it, as they do for the network.
- **The page counts what hosts report,** never what the server asked for. A worker that is too old for this makes a container with user 1000, and
  the page says that the host needs an update.

## What root can't do

The tests in `root.rs` try each of these from inside:

- **Files, devices and Docker of the host:** nothing of them is in the container. Root can't mount anything or make a device. It can write to the same files
  in `/proc`, `/sys` and `/dev` as user 1000 could.
- **Other sandboxes and agent daemons:** they share no files, processes or network with it.
- **Connect to more:** the worker decides each connection, outside of the container, and trusts nothing in there. See below.
- **Use more disk without counting:** what it installs counts like all other files. Three files, `/etc/hosts`, `/etc/hostname` and
  `/etc/resolv.conf`, lie outside of what Docker counts, so the worker measures them itself.

In one way it is better than before. Programs in containers used to have the number of the host's first ordinary user, who could then read
what they do.

## Root can take the network device

[ADR 0052](0052-programs-connect-without-knowing-the-proxy.md) said that nothing in a sandbox can take the place of the helper that holds the device. That isn't true
any more: root can become the helper's user, end it, and use the device itself.

**That gives it no other site.** The other end of the device leads only to whoever holds it, and from there each connection still has to be asked of
the worker, by name. A test takes the device as root and tries. What it does give is a way to send packets of any kind into the network
code of the host's Linux. Before, that took a mistake in our helper first. If the helper is gone, the sandbox goes on with only the proxy, and the
worker makes a new device after a pause that grows to a minute.

A second container that holds the device would prevent this. It would double the containers on each host, and it protects only from
mistakes in Linux, for which there are virtual machines.

## Docker reads two files of the container

To start anything in a container, Docker looks up its user in `/etc/passwd` and `/etc/group`. It does so as root on the host, without a limit, and root in
the container can now change both. A huge file would fill Docker's memory, and with a pipe in its place, a part of Docker waits for good.

- **The worker looks first,** before each start and each program. Only an ordinary file of up to 1 MB passes, and no link.
- **Before a start, it replaces a bad one** with a small new one. While a sandbox runs, it refuses, and says that stopping and starting helps.
- **It never waits for more than 15 seconds,** and then leaves that sandbox alone for a while, from 1 minute up to 16. No other sandbox waits for it.

**What stays possible:** someone who swaps the file in the moment between our look and Docker's can block one thread of Docker each time. With the
pauses, that is at most about 90 a day for each sandbox, until Docker restarts. Docker has no way to give it the user without that file. We haven't tried
the swap with a real pipe yet, because that needs a Docker that nobody shares.

## What else gets weaker

- **A mistake in Linux or Docker leads further.** Whoever breaks out of the container is root on the host, with only those eight rights at first, and
  not user 1000. Docker with user namespaces makes that an ordinary user again, but it's a setting for the whole host, so we only recommend it.
- **Some limits of Linux count for each user, not for each container.** Root in all containers and root on the host share 128 watchers for
  files (`fs.inotify.max_user_instances`), and before, all sandboxes shared those of user 1000. One sandbox can use them up, and then other
  sandboxes and services of the host get none. The guide says how to raise that.
- **Our helper in the sandbox can be replaced.** Nothing ever trusted it, and each start puts the right one back.

**So containers are for people who trust each other, and virtual machines for all others.** The machine's page and the guides say that.

## What we didn't choose

- **`sudo` for user 1000.** It needs `no-new-privileges` off, and then every program in the image that changes its user is a way to root too. The
  result has the same rights, with one more program that has to be right.
- **A list of packages that administrators approve.** Scripts of packages run as root, so whoever may install one can do everything anyway.
- **Making a new image from what someone installed.** It would keep packages over a reset. It is more to build, store and clean up, and an
  image of one's own already does it.
- **User namespaces for each sandbox.** Docker has them only for the whole host.

## Consequences

- Packages stay while a sandbox sleeps, and after a restart of the host or an update of the worker. A reset deletes them.
- The proxy's list decides where packages can come from. Debian's, Ubuntu's and Alpine's servers are on it for new machines. Fedora's aren't, because
  it sends people on to hundreds of others.
- Files that agents make belong to root. In a container that has no effect outside.
- Some programs don't want to run as root, such as the server of PostgreSQL, or Chromium with its own sandbox. The guide has both.
