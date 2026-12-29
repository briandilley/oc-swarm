# Hosts and machines

![Hosts, and how busy they are](../pictures/hosts.png)

A **host** is a computer that runs agents. It can be the one running the server. What people choose from are its **machines**, such as
"Linux containers". One host can offer several.

## Add a host

It needs Linux with systemd, on a 64-bit processor from Intel, AMD or ARM. A Mac with Apple silicon works too, and
[has a guide of its own](mac.md). On Linux, it also needs:

- [Docker](https://docs.docker.com/engine/install/). Docker Desktop, Docker without root and Podman don't work for this.
- Git, to get this repository, and 3 GB of free space where Docker keeps its files.

1. In the web page, open **Hosts** and press **Add host**. Give it a name, and press **Create a code** on its page. The code works once,
   for one hour.
2. On the new computer, run what the page shows:

   ```sh
   git clone https://github.com/briandilley/oc-swarm.git
   cd oc-swarm
   ./deploy/host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

3. It downloads the host's program first, about 15 MB, and then asks for the code. After that, it downloads the image for
   sandboxes, about 175 MB. Once you enter the code, the host's page says **Online**.

Run it as your own user, if that one may use Docker, or as root. It asks for your password when it needs `sudo`. If something is
missing, it says what, and what to type, before it changes anything. If anything ends it in the middle, run it again.

The fingerprint says how to recognize the server, and the host never connects to another one. A host opens no ports.

**What it does:** it puts the host's program, the **worker**, into `/usr/local/lib/swarm-worker`. systemd starts it with the computer, as the
service `swarm-worker`. It also gets the image `swarm-tools`, which sandboxes can start from. If something goes wrong later, look at
`sudo journalctl -u swarm-worker`.

**A name that ends in `.local`** often doesn't work here. Use the server's address in numbers.

| Option | What it does |
| --- | --- |
| `--ca-file /path/to/authority.pem` | Instead of `--fingerprint`, for a server with a certificate from your own authority |
| `--no-tools` | Doesn't get the image `swarm-tools` |
| `--build` | Builds everything from your copy of the repository instead of downloading it. See below |
| `--join-again` | Joins with a new code, although the computer is a host already. The page adds this after **Create a new code** |

**Building instead of downloading:** with `--build`, or if your copy of the repository has changes that are in no published version, Docker builds the
worker and `swarm-tools`. That needs 6 GB of free space, and Docker's part for building, which Docker's own packages have. With those of Debian
or Ubuntu, also install `docker-buildx`. It took 7 minutes on a computer with 4 processors and 4 GB of memory, and can take much longer on
a small one. A new copy that nobody changed [takes the newest version that is out](server.md#build-it-yourself) instead.

**Without the internet,** a host can [take everything from a folder](server.md#without-the-internet).

For a worker that you [run by hand](#run-the-worker-by-hand), the page has another command under **By hand**.

## Add a machine

On the host's page, press **Add machine** and give it a name that people understand. Nothing runs on it until you made these choices
on its page:

1. **Sandboxes:** what they are made with, their image, and how much CPU and memory each one gets. Start with Docker and the image
   `swarm-tools`. The other ways are [virtual machines](virtual-machines.md) and [directly on the host](directly-on-a-host.md).
2. **Network:** [how sandboxes connect](#choose-how-sandboxes-connect).
3. **Who can use it:** people and groups. Administrators aren't on the list by themselves.

People can then set up a sandbox of their own on it. Each one has none of the host's files.

**Limits** keep room for everything else on that computer. Set them for the whole host and for each machine.

**Before maintenance,** press **Start draining**. The host or machine then takes no new work, and running work can finish.

## The image with tools

Sandboxes start from an image. `swarm-tools` has Git and GitHub's `gh`. Any other image works too, such as `debian:stable`, but
sessions can only start from a repository if it has Git and `ca-certificates`. To add what your projects need, make one on the host
that starts from it:

```sh
docker build -t team-tools - <<'END'
FROM swarm-tools
RUN apt-get update && apt-get install -y python3 python3-venv nodejs npm
END
```

Then choose `team-tools` in the machine's settings. Sandboxes keep the image they started with until someone resets them.

`./deploy/host` never replaces a `swarm-tools` that is there already, because it could be your own. It says from which day it is. To get newer
tools into it, run this in the copy of the repository:

```sh
docker build --pull -t swarm-tools - < deploy/tools.Dockerfile
```

Everything in a sandbox runs as the user with the number 1000. If the image has no name for it, it
is called `agent`. Otherwise its name stays, but its home folder becomes `/home/agent`, which is
also what `HOME` says. Programs that ask for the user's home, such as `ssh`, then no longer find
what the image keeps in the old one, such as `.ssh`. Put that in `/home/agent` in your image.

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
for longer chooses "Keep running" on the page of the sandbox, for up to 8 hours. An open preview or
port keeps it awake for that long too. You can change both times on the page of the host.

## After the computer restarts

`./deploy/host` turns on the service `swarm-worker`, which starts with the computer and also starts Docker. The host is then online again by
itself, and keeps all sandboxes with their files. But nothing in them goes on without you:

- **Sandboxes** stay stopped. The next prompt starts one again, or **Start** on its page. Programs that ran in it, such as a development server, have ended.
- **Agents that were at work** stop, and their session says why. They wait for their owner's next prompt, because a command
  that ran twice could do harm.
- **Prompts that waited for a free place** still run.

To let work finish before you restart the computer, press **Start draining** on the host's page, and **Stop draining** afterwards.

## Remove a host

1. On the host's page, press **Remove** while its worker runs. The worker then deletes its sandboxes with their files.
2. On the host, in the copy of the repository, run `./deploy/host --remove`.

That stops the worker, and deletes its programs and its service. The key of this host, images, and what is left of sandboxes stay. The script
shows how to delete them too. If the host still belongs to the swarm, it says so first, and only goes on if you type `remove`.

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

The program on a host is called the **worker**. `./deploy/host` does all of this for you. By hand, for example without systemd, you need
Rust with `rustup` and Node 24 or newer:

```sh
./crates/helper/build
(cd agent && npm ci && npm run build)
cargo build --release -p swarm-worker
sudo ./target/release/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
sudo ./target/release/swarm-worker run
```

If you set up a worker like this, `./deploy/host` says that it found one, and changes nothing. To have it look after that worker, stop
the worker, turn off what starts it, and run `./deploy/host`. It stays the same host.

If you use a certificate from your own authority, add `--ca-file` to `join` instead of the fingerprint. `run` keeps the host connected.

To keep the worker running, have a service manager start it with the computer, and again
whenever it ends, for whatever reason. For systemd, that is `Restart=always`. Also have it end
before Docker does, such as with `After=docker.service`, and give it time to end: at least a minute, or 11 minutes with virtual
machines, which save their files first. Containers go on
without a worker, so nobody can stop them from the server's pages until one is back. Those with
the normal network stop by themselves after the host's outage limit.
