# Agents are root in their containers

Agents couldn't install anything with `apt-get`, `apk` or `dnf`. Everything in a sandbox ran as the ordinary user 1000, so whatever a
project needed had to be in the image, and only someone with root on the host could change that.

**In a new container, everything now runs as root, with eight rights and no more,** if the host's Docker has no known hole that fits this. An administrator can
turn it off for each machine, or on although Docker is older. Virtual machines and sandboxes directly on a host stay as they are.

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

## Older sandboxes, and the setting

- **The label `swarm.root` on a container says what it is.** Containers from before have none, and keep user 1000 until their owner resets
  them. Changing them in place would leave files of two owners in one sandbox.
- **Each machine has Automatic, On or Off,** and starts with Automatic, also if it exists already. That gives root where the host has
  nothing against it. So after an update, a person's next reset can give root. That is weaker than what an administrator chose earlier, so the update's
  guide and the version's note say it.
- **The worker says what is against it, and the server decides with that.** A *warning* means that Docker has known holes which we only work
  around. Automatic then gives no root, and On does, after the page has shown the warning. A *problem* means that we can't work around it, so
  nothing gives root.
- **Turning it off counts for each container that isn't made yet.** Those with root keep it until a reset, because someone's work is in
  them. The machine's page says how many there are, also after the machine changed to virtual machines.
- **A restored backup brings back the setting as it was,** or Automatic if the backup is older than this. So the page of a restored server and the
  guide tell administrators to look at it, as they do for the network.
- **The page counts what hosts report,** never what the server asked for. A worker that is too old for this makes a container with user 1000, and
  the page says that the host needs an update.

## What root can't do

`root.rs` tries from inside to make devices, mount, change Linux's settings, leave its limits, see a neighbor and reach what the proxy doesn't allow. It also
proves these:

- **Files, devices and Docker of the host:** nothing of them is in the container. Root can't mount anything or make a device.
- **Other sandboxes and agent daemons:** they share no files, processes or network with it.
- **Connect to more:** the worker decides each connection, outside of the container, and trusts nothing in there. See below.
- **Use more disk without counting:** what it installs counts like all other files. Three files, `/etc/hosts`, `/etc/hostname` and
  `/etc/resolv.conf`, lie outside of what Docker counts, so the worker measures them itself, in Docker's own folder. Where it can't see that, such as on a
  Mac, they only count once the sandbox has stopped.
- **Turn on debug messages of the host's Linux, or watch how much power its processor uses,** which can tell what others compute. Docker doesn't hide the
  first, and older versions not the second, so we do, next to everything on Docker's own list.

In one way it is better than before. Programs in containers used to have the number of the host's first ordinary user, who could then read
what they do.

## Root can take the network device

[ADR 0052](0052-programs-connect-without-knowing-the-proxy.md) said that nothing in a sandbox can take the place of the helper that holds the device. That isn't true
any more: root can end it, or put another program in its place, and use the device itself.

**That gives it no other site.** The other end of the device leads only to whoever holds it, and from there each connection still has to be asked of
the worker, by name. A test takes the device as root and tries. What it does give is a way to send packets of any kind into the network
code of the host's Linux. Before, that took a mistake in our helper first. If the helper is gone, the sandbox goes on with only the proxy, and the
worker makes a new device after a pause that grows to a minute. The pause also counts if root ends the worker's whole connection, and only a start of the sandbox ends it. Only one connection at a time makes a device for a sandbox.

A second container that holds the device would prevent this. It would double the containers on each host, and it protects only from
mistakes in Linux, for which there are virtual machines.

## Docker works with files that root can change

Docker runs as root on the host, and some of what it does for us touches the container's files. A review looked for ways to use that, and found some that were
known mistakes of Docker. **So the worker doesn't let Docker look at anything that root could change at the same time:**

| What Docker does | What root could do | What we do |
| --- | --- | --- |
| Looks up a program's user in `/etc/passwd` and `/etc/group` | Give it a huge file, which fills the host's memory (CVE-2026-61801), or a pipe, on which it waits for good | Name no user. Docker then starts programs as root without looking |
| The same at each start of a container | The same | Nothing runs in it then. The worker looks first, and replaces what isn't a small ordinary file |
| Puts our files into a container that runs, after an update of the worker | Swap folders for links, and have Docker write on the host (CVE-2026-41568, CVE-2026-42306) | All programs in it stand still for that, usually for a tenth of a second |
| `runc` before 1.3 also reads `/etc/passwd` for each program, but inside the container | The same, but only for itself: what it takes counts for the container's own memory, and stopping the container ends the wait | Nothing. No new program starts in that sandbox then, and its next start repairs the file. We tried it with a folder and with pipes in place of the files, with Docker 28.1.1 and 29.10.2 |
| Goes to a program's folder | Make it a link to a folder of the host (CVE-2024-21626) | Start everything in `/`. The helper then goes to the right folder by itself |
| Opens the program | Make that a link to a program of the host, and then replace it (the same CVE) | **Root needs runc 1.1.12 or newer,** which came with Docker in February 2024 |

**Docker keeps programs still until it has copied.** It does one thing at a time with a container, so an early request to let them go on waits. We tried that
with 28.1.1 and 29.10.2, also with a client that goes away in the middle: Docker then stops writing. The source of 20.10.9 has the same lock. What is left is a
request that Docker hasn't begun when the worker gives up on it. So without an answer, the programs stay still. The worker tries again every few seconds, and
the sandbox's page says so until it worked. It also says so if Docker takes longer than 30 seconds to copy.

A request that got no answer usually waits for the container's lock already. A newer one can win that at first. But once the first has waited for longer than a
thousandth of a second and loses, Go gives the lock to whoever has waited longest. A later try needs it at least three times, to pause, copy and let the programs go
on, so the first request is over before the last of these. What remains is one that hasn't even come that far by then. It would also do harm without its client,
because Docker mounts the container's files before it reads what we send. That only concerns Docker before 29.5.1, so only sandboxes that
were made while an administrator had chosen On. We read this in the source of 20.10.9, 28.1.1 and 29.10.1, and didn't try it.

An image that names a user (`USER`) makes Docker look it up for each program, whatever we do. Older versions have no limit for that. So before the
version below, a sandbox with such an image has no root, and its page says why. Failing instead would be worse, because the reset before it has deleted the old one already.

## Which versions are safe enough

- **By itself from Docker 29.10.1,** which Docker Desktop has since 4.101.0. The last hole that fits us was closed in 29.8.2. Later
  versions closed more in the same places, copying files and reading users. Those don't fit us as far as we see, but asking for them costs people nothing more.
- **With an older one only if an administrator chooses On.** The table above says what we do about its holes. But that is our own work around
  someone else's mistakes, so it shouldn't start without anyone knowing. We don't forbid it, because many distributions have older versions, and some,
  such as Debian, fix them without a new number, which the worker can't see.
- **Never with runc before 1.1.12 or Docker before 20.10.9.** We can't avoid what root could do there.

The worker asks Docker again right before it makes a container with root, starts one or runs something new in it, because someone may have put
an older one there since. A sandbox that has root already then doesn't start on a version of the last kind, and says why.

**The same goes for one that got root by itself, as soon as Docker is older than 29.10.1.** Nobody chose root for such a Docker. So each container has a
label that says whether an administrator had chosen On when it was made (`swarm.root.anyway`). Choosing it later only counts after a reset. The worker always sets
this label and the one for root, because an image can bring labels along. With an image that names a user, On doesn't count.

**Connections from before stay open, and that is safe.** Our helper then only starts programs from inside the container, without Docker. If Docker itself was
replaced, they are gone anyway, because they belong to its process, also with `live-restore`. If only `runc` was, they go on, but its holes are in starting something
new, and Docker asks it for its version each time we ask Docker. We read this in the source of 28.1.1 and 29.10.1.

[Scripts that set up an image](0072-each-host-sets-up-the-image-for-its-sandboxes.md) may still run there, because Docker does nothing in their container while they run.

The worker has the numbers in one place, at the top of `crates/worker/src/docker/root.rs`. On 2026-12-29, we read:

- all advisories of [runc](https://github.com/opencontainers/runc/security/advisories), [Docker](https://github.com/moby/moby/security/advisories),
  [its reader of user files](https://github.com/moby/sys/security/advisories), [its archives](https://github.com/moby/go-archive/security/advisories) and
  [containerd](https://github.com/containerd/containerd/security/advisories)
- each part about security in [Docker's release notes](https://docs.docker.com/engine/release-notes/29/) from 29.6.1 to 29.10.2, because they name holes of other parts too,
  and what [containerd's](https://github.com/containerd/containerd/releases) from 1.7.28 and 2.0 to 2.4.4 name
- in Docker's source, how it copies files and looks up users in 28.1.1, 29.6.1 and 29.10.1, and in runc's how it starts a program in 1.1.12, 1.2.5 and 1.5.3

With root, a person controls all files of their container when it starts again after sleep. So what they say about a malicious image counts for us too.

| Advisory | Fixed in | Does it fit? |
| --- | --- | --- |
| CVE-2024-21626, leaked folder of the host | runc 1.1.12 | **Yes,** and only partly avoidable |
| CVE-2021-41089, changes rights of the host's files while copying into a container | Docker 20.10.9 | **Yes,** and not avoidable. A link that is there already is enough |
| GHSA-jq35-85cj-fj4p, power use of the processor | Docker 24.0.7 | **Yes,** only root can read it. We hide it |
| CVE-2026-41568, CVE-2026-42306, race while copying files into a container | Docker 29.5.1 | **Yes.** We avoid it, but someone's own `docker cp` doesn't |
| CVE-2026-61801, CVE-2026-47262, endless files of users | Docker 29.6.1 | **Yes.** We avoid it. Docker 29 can use containerd's own reader for this, which got its limit in the same version |
| A pipe in the place of `/etc/hosts`, without an advisory | Docker 29.8.2 | **Yes,** from 29.5.1 on, and not avoidable. While Docker copies files, it opens the pipe and waits for good, so that this sandbox can't start or be reset until Docker restarts. Root can only put one there where it can rename `/etc`, such as on btrfs. We read this in the source and didn't try it |
| CVE-2026-41567, runs a program of the container to unpack an archive | Docker 29.5.1 | Not through us, because our archives aren't compressed. Someone's own `docker cp -` could |
| CVE-2025-31133, CVE-2025-52881, hidden paths and writes to `/proc` | runc 1.2.8, 1.3.3 | No. They need another container that changes a shared folder during the start. Ours share none, and nothing runs in one before it has started |
| CVE-2025-52565, the console | runc 1.2.8, 1.3.3 | No. Our containers have none |
| CVE-2024-45310, empty files on the host | runc 1.1.14 | No. It needs a volume that two containers share, and we refuse images with volumes |
| CVE-2026-41579, `/dev` as a link | runc 1.3.6, 1.4.3 | No. Docker puts a real folder there, and root can't replace it, because it is in use whenever something runs. The same goes for `/proc` and `/sys` |
| CVE-2026-119101, restoring a checkpoint | runc 1.3.7, 1.4.4, 1.5.3 | No. We never make one |
| CVE-2026-151720, `tmpcopyup` follows links | runc 1.4.5, 1.5.4, 1.6.1 | No. Docker doesn't use it, as the advisory says and Docker's source shows, and we don't use `--tmpfs` |
| CVE-2026-17106, archives that write outside of their folder | Docker 29.7.0 | Not through us. The worker makes the archives for these containers itself. When Docker saves [what a script made](0072-each-host-sets-up-the-image-for-its-sandboxes.md), it also packs the files itself. Then it unpacks them where it sees nothing else of the host, or lets containerd do it, which has code of its own and keeps each path and link inside of the folder. We read this in the source of both. Someone's own `docker cp` out of a sandbox could, also without root |
| CVE-2026-135124, writing through a read-only folder | Docker 29.10.1 | No, for two reasons. Our containers have no folder of the host, and Docker's own three files in them aren't read-only. And all programs stand still while we copy |
| CVE-2026-135844, more endless files of users | Docker 29.10.1 | No. Looking up a program's user had its limit since 29.6.1. This adds one for `--group-add`, building images and user namespaces, and we use none of them with files of a container |
| 32-bit programs reach virtual machines of the host through `AF_VSOCK` | Docker 29.8.0 | It doesn't depend on root |
| CVE-2026-99999, wrong checksums through a network device | Linux itself | No. It needs a device that takes notes about checksums with each packet, or raw packets. Ours takes none, that can't be changed later, and root has no right for the other |
| All others of runc | Before 1.1.12 | Those versions are never used with root |
| All others of Docker | | No. They are about plugins, registries, certificates, HTTP/2 to Docker itself, Windows, building images, networks, published ports and people with an account on the host, or don't reach out of the container |
| All of containerd | | No. They are about Kubernetes, checkpoints, pulling images, and people with an account on the host |

`docs/releasing.md` says when to look again.

**What stays possible:** we didn't try these attacks for real, except for the pipes in place of the two files. For the others, we tried that the worker does what the table says. Someone with root on the host who runs `docker cp` with a
sandbox that runs still has the third problem with a Docker before 29.5.1. The guide says to use the page instead.

## What else gets weaker

- **A mistake in Linux or Docker leads further.** Whoever breaks out of the container is root on the host, with only those eight rights at first, and
  not user 1000. Docker with user namespaces makes that an ordinary user again, but it's a setting for the whole host, so we only recommend it.
- **Some limits of Linux count for each user, not for each container.** That isn't new: all sandboxes shared the 128 watchers for
  files (`fs.inotify.max_user_instances`) of user 1000, and one could use them up for the others. Now root in all containers shares them with root on the host. One sandbox can also become any other user, and
  use up the watchers of that one, such as those of all agent daemons on the host (user 61000) or of a service there. Then these get none until it stops. The guide says how to raise the
  limit, which only makes this harder.
- **Our helper in the sandbox can be replaced.** Nothing ever trusted it, and each start puts the right one back. What it says about the network
  device doesn't reach the host's page.

**So containers are for people who trust each other, and virtual machines for all others.** The machine's page and the guides say that.

## What we didn't choose

- **`sudo` for user 1000.** It needs `no-new-privileges` off, and then every program in the image that changes its user is a way to root too. The
  result has the same rights, with one more program that has to be right.
- **A list of packages that administrators approve.** Scripts of packages run as root, so whoever may install one can do everything anyway.
- **Making a new image from what someone installed.** It would keep packages over a reset. It is more to build, store and clean up, and an
  image of one's own already does it.
- **User namespaces for each sandbox.** Docker has them only for the whole host.
- **Only a new Docker.** It would make some of our work around older ones unnecessary, but people with a fixed Docker of their distribution couldn't install anything.
- **Also warning about each runc.** All that we found after 1.1.12 doesn't fit, and a warning that means nothing teaches people to ignore the others.

## Consequences

- Packages stay while a sandbox sleeps, and after a restart of the host or an update of the worker. A reset deletes them.
- The proxy's list decides where packages can come from. Debian's, Ubuntu's and Alpine's servers are on it for new machines. Fedora's aren't, because
  it sends people on to hundreds of others.
- Files that agents make belong to root. In a container that has no effect outside.
- Some programs don't want to run as root, such as the server of PostgreSQL, or Chromium with its own sandbox. The guide has both.
