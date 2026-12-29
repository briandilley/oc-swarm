# Hosts and machines

![Hosts, and how busy they are](../pictures/hosts.png)

A **host** is a computer that runs agents. It can be the one running the server. What people choose from are its **machines**, such as
"Linux containers". One host can offer several.

## Add a host

It needs Linux and [Docker](https://docs.docker.com/engine/install/), and to build its program, Git, Rust with `rustup`, and Node 24 or
newer. For a Mac, see [Use a Mac as a host](mac.md). [One command for all of this](https://github.com/briandilley/oc-swarm/issues/84) is
on its way.

1. In the web page, open **Hosts** and press **Add host**. Give it a name, and press **Create a code** on its page. The code works once,
   for one hour. The page also shows the `join` command for your server.
2. On the new computer, get a copy of this repository, and [build and run the worker](#run-the-worker-by-hand). `join` asks for the code.
3. Make [the image with tools](#the-image-with-tools) there.

The fingerprint in the command says how to recognize the server, and the host never connects to another one. A host opens no ports.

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

Sandboxes start from an image. This makes `swarm-tools` on the host, with Git and GitHub's `gh`. Run it again to update the tools:

```sh
docker build --pull -t swarm-tools - <<'END'
FROM buildpack-deps:stable-scm
ADD --chmod=644 https://cli.github.com/packages/githubcli-archive-keyring.gpg /etc/apt/keyrings/github.gpg
RUN echo "deb [signed-by=/etc/apt/keyrings/github.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github.list && apt-get update && apt-get install -y gh
END
```

Any other image works too, such as `debian:stable`, but
sessions can only start from a repository if it has Git and `ca-certificates`. To add what your projects need, make one on the host
that starts from it:

```sh
docker build -t team-tools - <<'END'
FROM swarm-tools
RUN apt-get update && apt-get install -y python3 python3-venv nodejs npm
END
```

Then choose `team-tools` in the machine's settings. Sandboxes keep the image they started with until someone resets them.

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

## Run the worker by hand

The program on a host is called the **worker**. In a copy of this repository, build it, join and start it:

```sh
./crates/helper/build
(cd agent && npm ci && npm run build)
cargo build --release -p swarm-worker
sudo ./target/release/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
sudo ./target/release/swarm-worker run
```

If you use a certificate from your own authority, add `--ca-file` to `join` instead of the fingerprint. `run` keeps the host connected.

To keep the worker running, have a service manager start it with the computer, and again
whenever it ends, for whatever reason. For systemd, that is `Restart=always`. Also have it end
before Docker does, such as with `After=docker.service`, and give it time to end: at least a minute, or 11 minutes with virtual
machines, which save their files first. Containers go on
without a worker, so nobody can stop them from the server's pages until one is back. Those with
the normal network stop by themselves after the host's outage limit.
