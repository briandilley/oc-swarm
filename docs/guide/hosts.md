# Hosts and machines

![The map of all hosts, with their machines, and the people on one of them](../pictures/hosts.png)

A **host** is a computer that runs agents. It can be the one running the server. What people choose from are its **machines**, such as
"Linux containers". One host can offer several.

## See all hosts at once

**Hosts** opens with a **Map**: the server, its hosts, and the machines of each. It shows which hosts are online, how busy they are, and
how many sandboxes run on each machine. Press a name to open its page.

Press **People** on a machine to see who can use it, sorted by name. Someone with **No access** is there too if they still have a sandbox or
an exception on it. How many sandboxes each person has is only on the machine's page. The map never shows sessions.

**Table** shows the same hosts in a list. Your browser remembers which one you chose.

## Add a host

It needs Linux with systemd, on a 64-bit processor from Intel, AMD or ARM. A Mac with Apple silicon works too, and
[has a guide of its own](mac.md). On Linux, it also needs:

- [Docker](https://docs.docker.com/engine/install/). Docker Desktop, Docker without root and Podman don't work for this.
- `curl`, and 8 GB of free space where Docker keeps its files. Most of that is only needed while the host sets up
  [the image](#the-image-and-its-script) for its sandboxes. With an image of your own and no script, 3 GB are enough.

1. In the web page, open **Hosts** and press **Add host**. Give it a name, and press **Create a code** on its page. The code works once,
   for one hour.
2. On the new computer, run what the page shows:

   ```sh
   curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0
   oc-swarm host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

   The first line gets [the program `oc-swarm`](setup.md#1-install-the-server) in the version of your server.

3. It downloads the host's program first, about 15 MB, and then asks for the code. Once you enter that, the host's page says **Online**. If the program has another version than the server, it
   says so, and gets the host's program again in the version of the server.

Run it as your own user, without `sudo` before it. It asks for your password when it needs root's rights. If something is
missing, it says what, and what to type, before it changes anything. If anything ends it in the middle, run it again.

The fingerprint says how to recognize the server, and the host never connects to another one. A host opens no ports.

**What it does:** it puts the host's program, the **worker**, into `/usr/local/lib/swarm-worker`. systemd starts it with the computer, as the
service `swarm-worker`. If something goes wrong later, look at `sudo journalctl -u swarm-worker`.

**A name that ends in `.local`** often doesn't work here. Use the server's address in numbers.

| Option | What it does |
| --- | --- |
| `--ca-file /path/to/authority.pem` | Instead of `--fingerprint`, for a server with a certificate from your own authority |
| `--join-again` | Joins with a new code, although the computer is a host already. The page adds this after **Create a new code** |
| `--macos-sandboxes` | Only on a Mac: also gets what [sandboxes directly on it](mac.md#sandboxes-directly-on-the-mac) need, such as for Xcode |

**From a copy of the source,** such as to [build everything yourself](from-source.md#build-it-yourself) or for a host
[without the internet](from-source.md#without-the-internet), the page has other commands under **From a copy of the source**.

For a worker that you [run by hand](#run-the-worker-by-hand), the page has another command under **By hand**.

## Add a machine

On the host's page, press **Add machine** and give it a name that people understand. Nothing runs on it until you made these choices
on its page:

1. **Sandboxes:** what they are made with, [their image and its script](#the-image-and-its-script), and how many CPU cores and how much memory
   each one gets. Start with Docker and the standard setup, which are filled in. The other
   ways are [virtual machines](virtual-machines.md) and [directly on the host](directly-on-a-host.md).
2. **Network:** [how sandboxes connect](#choose-how-sandboxes-connect). After that, the host sets up the image, which takes some minutes.
3. **Who can use it:** people and groups. Administrators aren't on the list by themselves.

People can then set up a sandbox of their own on it. Each one has none of the host's files.

**Limits** keep room for everything else on that computer. Set them for the whole host and for each machine. They are for all sandboxes
there together, and those of the host count its agents too. An empty field means no limit. With 0, no sandbox can start there, or
nobody can make a new one, and the form says which.

**A container can fill the host's disk.** The storage limit only stops new sandboxes, and the worker measures once a minute. Those that exist can
grow past it, until nothing on that disk can write any more. So keep an eye on the disk on the host's page, or give Docker a disk of its own.
[Virtual machines](virtual-machines.md) have a real limit: each stores at most 20 GB, or what you set with `--disk-gb` when you make their image.

**Before maintenance,** press **Start draining**. The host or machine then takes no new work, and running work can finish.

## The image and its script

Containers start from an **image**, and a **script** adds what agents need. The host runs the script once, as root, and keeps the result. Each new
sandbox is made from that, so it has all tools at once. Both are in the machine's settings, next to **Sandboxes**.

New machines have the standard setup: the image `debian:13`, and a script with the tools of an average session:

- **Code and files:** `git`, `git-lfs`, GitHub's `gh`, `curl`, `wget`, `ssh`, `rsync`, `rg`, `fd`, `jq`, `zip`, `unzip`, `nano`, `vim`, `tmux`
- **Languages:** Node 26 with `npm` and `pnpm`, Python 3 with `pip` and `uv`, `gcc`, `g++`, `make` and `cmake`, and `mise` for other languages
  and versions
- **Databases:** the clients of PostgreSQL, MySQL, Redis and SQLite
- **Pictures and video:** ImageMagick and `ffmpeg`

This downloads about 500 MB and takes about 2 GB of the host's disk. On our computer, it was ready after 2 to 4 minutes, or 7 to 8 with `ubuntu:26.04`. The machine's page shows how far it is under **Image**, and
later how long it took and how large it is. New sandboxes wait for it, and say so.

**To change it,** edit the script, such as by adding packages to its lists. It works with Debian and Ubuntu, on Intel and ARM. You can also write your own, for any
image. An empty script means the image as it is, and the host then downloads nothing else.

Some things to know about the script:

- **Everyone who uses the machine can read what the script leaves behind.** So leave out passwords and keys. Only administrators see the script
  itself and what it says.
- **With the proxy,** the script can reach the whole internet, also sites that aren't on the machine's list, but never your home network.
- It has 30 minutes, 2 processors, 2 GB of memory and 10 GB of disk space, or less if the host's limits are lower. It has no more rights than root in a sandbox.
- Only containers have one. For virtual machines, [make an image from the result](virtual-machines.md#with-the-tools-of-a-machine).

**After a change,** new sandboxes wait until the host is done. Those that exist stay as they are until someone resets them. If the script fails, the
page shows why, with the end of what the script said. New sandboxes then get the last image that worked, and their page says that they have earlier tools.
The host tries the script again if you change it, press **Run again**, or update the worker.

**For newer packages,** press **Run again** next to **Image**. The host gets the newest image and runs the script again. Until that is done, new sandboxes get the
result from before. Nothing does this by itself. If a newer version of the swarm has another standard script, the page says so and shows the difference. Yours stays until
you choose the new one.

**An image of your own** works too. To make one, use the script in a Dockerfile, or do without it:

```sh
docker build -t team-tools - <<'END'
FROM debian:13
RUN apt-get update && apt-get install -y ca-certificates git nodejs npm
END
```

Then choose `team-tools` as the image, with an empty script. Sessions can only start from a repository if the image has Git and `ca-certificates`,
and the page says if one is missing. Images with a `VOLUME` don't work.

**Agents can add tools to their own sandbox,** also without root. What `npm install -g`, `pip install`, `uv tool install` and `mise use -g` install works in the next
command and in terminals. It stays while the sandbox sleeps, and a reset deletes it. Agents can also
[install system packages](#let-agents-install-system-packages) if they are root.

**The image `swarm-tools`** is from versions before `0.1.0-beta.13`. Machines that use it go on with it, but nothing updates it any more, and new hosts
don't have it. Press **Use the standard setup** on the machine's page to change to the new one.

Everything in a container runs as root, or as the user with the number 1000 if **System packages** is off. In virtual machines, it is
always 1000. If the image has no name for that one, it is called `agent`. The home folder is `/home/agent` for both, which is also what `HOME`
says. Programs that ask for the user's home, such as `ssh`, then don't find what the image keeps in another one, such as `/root/.ssh`. Put
that in `/home/agent` in your image. If you may turn the switch off later, also give those files to user 1000.

## Let agents install system packages

In containers, agents are root if [the host's Docker is new enough](#if-the-hosts-docker-is-older). So they can install what a project needs, such as with
`apt-get install`, `apk add` or `dnf install`. You can too, in a terminal of your sandbox. `sudo` isn't needed. Packages stay while the sandbox sleeps, and after a restart of the host or an update. **Reset**
deletes them. They count as disk space of the sandbox, like all its files.

**This makes containers weaker.** Root in a container has only the rights that installing needs, and can't reach files, devices or Docker of the host, or other
sandboxes. But all of them share the host's Linux. Whoever finds a mistake in that or in Docker can then do more on the host than an
ordinary user. So:

- **For people who don't trust each other, use [virtual machines](virtual-machines.md).** Agents can't install system packages there. Put
  those in [the image](virtual-machines.md).
- **Keep Linux and Docker on the host up to date.**
- **Use Files on a sandbox's page instead of `docker cp`.** Several versions of Docker have mistakes there that let a container change files of the
  host. If you need `docker cp`, stop the sandbox first, and use Docker 29.10.1 or newer.
- **If this Docker only runs the swarm,** its [user namespaces](https://docs.docker.com/engine/security/userns-remap/) help too. Root in a
  container is then an ordinary user on the host. Docker starts with no images and containers after that, so turn it on before you
  add the host.

**To turn it off,** set **System packages** on the machine's page to **Off**. Sandboxes that are made from then on have an ordinary user. Those
with root keep it until their owner resets them, and the page says how many there are. Sandboxes from before `0.1.0-beta.13` also stay as
they were until a reset.

### If the host's Docker is older

**System packages** starts with **Automatic**. Agents are then only root if this Docker has no known hole that root in a container could use:

| On the host | Automatic | On |
| --- | --- | --- |
| Docker 29.10.1 or newer, or Docker Desktop 4.101.0 or newer | Root | Root |
| An older one | No root. The machine's page says why | Root, after a warning |
| Docker before 20.10.9, or runc before 1.1.12, which was new in February 2024 | No root | No root |

If someone puts an older one there later, sandboxes with root don't work any more, unless they were made with **On** and it isn't as old as in the last line. Their page
says so. They work again after an update of Docker, or after a reset, which deletes everything in them. Choosing **On** then also needs a reset.

`docker version` on the host shows the numbers of Docker and runc, under **Server**. Docker Desktop has a number of its own, which its window shows. **The best way is to update Docker.** After that, agents are root in each new sandbox by themselves, and in others after a
reset.

With **On** and an older Docker, root in a container could change files of the host, use up its memory, or make its own sandbox unusable until
Docker restarts. The swarm avoids what it can, and you rely on that. Choose it if you trust everyone who uses the machine, or if your Linux distribution has fixed its Docker without a new number, as Debian does.

### Good to know

- **Through the proxy,** packages can only come from sites on its list. New machines have the servers of Debian, Ubuntu and Alpine there. Fedora's
  aren't, because it sends people on to many others. Add one of those and use only that, or allow the public internet.
- **An image of your own that has `USER` in its Dockerfile** needs Docker 29.10.1 or newer on the host for root, also with **On**. With an older one, agents
  have an ordinary user in it, and the sandbox's page says why.
- **Some programs refuse to run as root.** Start the server of PostgreSQL as its own user, such as with `runuser -u postgres`. Chromium needs `--no-sandbox`.
- `tar` as root keeps the owners from the archive. To have your own instead, add `--no-same-owner`.
- **If programs say that they can't watch files** or have "too many open files", many sandboxes share the host's limit for that. As root on the
  host, raise it: `echo fs.inotify.max_user_instances=1024 > /etc/sysctl.d/90-swarm.conf && sysctl --system`.
- `ping` and other programs that send packets of their own don't work, because root here has no right for that.

## What agents are told

Each new agent gets a short text before its first prompt, so that it knows where it works: which machine and sandbox it has, where its
folder is, how to install software, what it can reach, and when to ask. If the repository has an `AGENTS.md`, that comes after it and counts more.

![The text, what the swarm fills in, and an example of what an agent gets](../pictures/agent-text.png)

**To change it for everyone,** open **Hosts** and press **What agents are told**. The page shows an example of what an agent gets, and about
how many tokens that is. The text goes along with nearly every request to the AI service, so keep it short. It can have up to 8,000 characters.

- **Words in braces** such as `{folder}` or `{network}` become what is true for the sandbox. The page lists them all, and names one that it
  doesn't know before you can save. To write braces yourself, double them: `{{folder}}`.
- **Everybody whose agents work here can read it.** Leave out passwords and keys.
- **It only informs agents.** What they may do, and what they ask before, doesn't depend on it.
- **Sessions that have started keep the text they got.** If their sandbox can reach something else later, their agent hears that with the next prompt.

**One machine can have its own text,** for example one with special hardware. On the machine's page, under **Settings**, press **Show** beside
**What agents are told**, and then **Write its own**. It starts as a copy, and later changes to the text of the swarm don't reach it.
**Use the text of the swarm** goes back.

**A new version of the swarm may bring a better standard text.** You get it by itself if you changed nothing. Otherwise yours stays, and the
page says that the standard one has changed since. Look at it there, and press **Keep mine** or **Go back to the standard one**.

Agents get the text once their host has this version of OpenCode Swarm. See [Update the swarm](updates.md).

## Whether agents may work without asking

Agents ask their owner before each command. People can let their own agents
[work without asking](opencode.md#let-an-agent-work-without-asking), after they read what that means on this machine. They decide it for their own
sessions, and you can't see which ones.

**To have all agents on a machine ask,** turn off **Let agents work without asking** on its page, under **Settings**. Those at work ask from their next
command on. If you turn it on again, sessions that worked without asking go on asking until their owners change that.
Those of [bots](bots.md#have-it-ask-before-commands) don't, because their owner chose it for the whole bot.

The sandbox decides what an agent can reach either way. This matters most on machines with the normal network, and for sandboxes [directly on the
host](directly-on-a-host.md).

## Choose how sandboxes connect

Nothing can run on a new machine until you choose this on its settings page:

- **Normal network:** most things work without extra settings, such as Git over SSH, databases
  and package managers. Project code can then also reach other devices at home, such as your
  router and network drives, and services on the host. Choose this only for people and projects
  you trust.
- **Through the proxy:** only to sites you approve or the public internet, never to your home
  network or the host. The list starts with common Git hosts and package registries. Most
  tools connect without extra settings.

Containers and virtual machines are kept apart from each other either way, and so are the containers
that hold people's logins. Sandboxes [directly on the host](directly-on-a-host.md) aren't:
they can connect to every container there that has a network, also to ports that it doesn't publish.

You can switch at any time, and files stay. Switching to the proxy restarts
running sandboxes at once. Switching to the normal network waits until each is stopped and
started.

Some things to know about the proxy:

- A site on the list without a port means 80 and 443. Others need theirs, such as
  `db.example.com:5432`.
- Git over SSH needs port 22. New machines allow it for the Git hosts on their list.
- `ping` and everything that uses UDP don't work. Addresses in numbers only work if they are on the
  list themselves, or with the public internet.
- If programs can only connect with the proxy's settings, the page for the machine's sandboxes says
  why. Usually the host's Linux hasn't loaded its part for network devices yet. Run `modprobe tun` as
  root on the host itself, also if the worker runs in a container. On a Synology NAS, it is
  `insmod /lib/modules/tun.ko`. To load it after every restart, write `tun` into
  `/etc/modules-load.d/tun.conf`, or on the NAS, add a task that runs at boot. If Docker itself runs in
  a container, such as with LXC, that one has to be given `/dev/net/tun`.
- Containers share the host's Linux, and virtual machines have their own. Those protect the host
  better from project code.

Some things to know about the normal network:

- It only has IPv4. In virtual machines, `ping` doesn't work.
- For containers and virtual machines: other containers on the host are only within reach through the
  ports they publish.
- For containers and virtual machines: services that listen only on the host's `127.0.0.1` stay out of
  reach. With Docker Desktop they don't, and the page then says so.
- On a rented server, containers could get the server's own credentials from
  `169.254.169.254`. The page warns if something answers there. Use virtual machines or the
  proxy on such a host.
- If Docker on the host doesn't keep containers apart, they can't have this network, and the
  page says what to change.

## Unused sandboxes sleep

A personal sandbox that nobody used for 30 minutes stops by itself, so that its place is free. Its
files stay, and the next prompt wakes it up. So do looking at its files, running a command and
opening a terminal. Sleeping ends programs in it, such as a development server. Whoever needs one
for longer chooses "Keep running" on the page of the sandbox, for up to 8 hours. A preview or port
in use keeps it awake for that long too. You can change both times on the page of the host.

A sandbox for a single session doesn't stop by itself after that time, except one of a [bot](bots.md). But if its owner already runs as many
sandboxes as they may and sends a prompt that needs one more, an unused one of theirs goes to sleep after
2 minutes, whichever kind it is. That time is fixed. See [when a sandbox goes to sleep](sessions.md#when-a-sandbox-goes-to-sleep).

## After the computer restarts

`oc-swarm host` turns on the service `swarm-worker`, which starts with the computer and also starts Docker. The host is then online again by
itself, and keeps all sandboxes with their files. But nothing in them goes on without you:

- **Sandboxes** stay stopped. The next prompt starts one again, or **Start** on its page. Programs that ran in it, such as a development server, have ended.
- **Agents that were at work** stop, and their session says why. They wait for their owner's next prompt, because a command
  that ran twice could do harm.
- **Prompts that waited for a free place** still run.

To let work finish before you restart the computer, press **Start draining** on the host's page, and **Stop draining** afterwards.

## Remove a host

1. On the host's page, press **Remove** while its worker runs. The worker then deletes its sandboxes with their files.
2. On the host, run `oc-swarm host --remove`.

The worker also deletes the images that it set up. The second step stops it, and deletes its programs and its service. The key of this host, other
images, and what is left of sandboxes stay. It shows how to delete them too. If the host still belongs to the swarm, it says so first, and only goes on if you type `remove`.

## Settings for the worker

This opens a file for them, which updates keep:

```sh
sudo systemctl edit swarm-worker
```

For example, to [take no programs from the server](updates.md#hosts-that-take-no-programs-from-the-server):

```ini
[Service]
Environment=SWARM_ONLY_OWN_AGENT=1
```

Then run `sudo systemctl restart swarm-worker`.

## Run the worker by hand

The program on a host is called the **worker**. `oc-swarm host` does all of this for you. By hand, for example without systemd, you need
Git, a copy of the source, Rust with `rustup` and Node 24 or newer:

```sh
./crates/helper/build
(cd agent && npm ci && npm run build)
cargo build --release -p swarm-worker
sudo ./target/release/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
sudo ./target/release/swarm-worker run
```

If you set up a worker like this, `oc-swarm host` says that it found one, and changes nothing. To have it look after that worker, stop
the worker, turn off what starts it, and run `oc-swarm host`. It stays the same host.

If you use a certificate from your own authority, add `--ca-file` to `join` instead of the fingerprint. `run` keeps the host connected.

To keep the worker running, have a service manager start it with the computer, and again
whenever it ends, for whatever reason. For systemd, that is `Restart=always`. Also have it end
before Docker does, such as with `After=docker.service`, and give it time to end: at least a minute, or 11 minutes with virtual
machines, which save their files first. Containers go on
without a worker, so nobody can stop them from the server's pages until one is back. Those with
the normal network stop by themselves after the host's outage limit.
