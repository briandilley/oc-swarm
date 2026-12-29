# The server

The server is what everyone connects to: OpenCode, browsers, phones and hosts. One computer runs it, and it can be a host too.

## Start it

You need Docker with Compose. This downloads the server, starts it with PostgreSQL
and waits until both are ready:

```sh
./deploy/start
```

It says what it downloads, about 215 MB in all, and [checks it](how-it-works.md#where-the-programs-come-from) before anything runs.

The first time, it also prints a link for creating the administrator. The link
works once, for one hour. Open it on any device in the same network, such as your phone.

Browsers warn that they don't know the server's certificate, because the server made it
itself. Go on if this is your own network. Some browsers ask again from time to time.
Connections are encrypted, and `http://` addresses only lead to the `https://` one.

**Give the computer a fixed address** in your router's settings, so that hosts and people still find it. The computer's name with
`.local`, such as `https://home-server.local:8080`, also works on many networks. If its address or name changes, run
`./deploy/start` again.

**If you start it with `sudo`,** its keys in `deploy/secrets` belong to root. Then use `sudo` for `./deploy/backup`, `./deploy/upgrade` and
`./deploy/restore` too, and to start it again.

**If the computer has several addresses,** `./deploy/start` takes the one that it uses for the internet, and shows the others for each
network card. Hosts and people get that address, so look whether it is the right one. To choose another one, put it in
`deploy/.env`, such as `SWARM_ADDRESS=192.168.1.21`, and run `./deploy/start` again. The server answers at all of them either way.

**Next:** [add a host](hosts.md), [invite people](people.md), and set up [backups](backups.md).

## Settings

Put settings in `deploy/.env`, one per line, and run `./deploy/start` again:

| Setting | What it does |
| --- | --- |
| `SWARM_OPEN_TO=computer` | Only this computer can open the server, at `http://localhost:8080` |
| `SWARM_OPEN_TO=network` | Opens it to the network even if the computer has a public address |
| `SWARM_PORT=9000` | Uses another port |
| `SWARM_ADDRESS=192.168.1.21` | Which address hosts and people get, if this computer has several. Only without a domain |
| `SWARM_PREVIEW_PORT=30000` | The first of eight more ports, which show programs that run in sandboxes. Usually 28080 to 28087 |
| `SWARM_TIME_ZONE=Europe/Berlin` | When a day begins for usage. `./deploy/start` adds this computer's time zone the first time |
| `SWARM_URL=https://swarm.example` | The address people use, if you have a domain of your own |
| `SWARM_TLS_CERT=/path/to/cert.pem` | Your own certificate for that domain, with all certificates it needs |
| `SWARM_TLS_KEY=/path/to/key.pem` | The key of your certificate |
| `SWARM_PREVIEW_NAME=swarm-previews.example` | A second name, only for programs that run in sandboxes. See [Previews with a domain](domain.md#previews-with-a-domain) |
| `SWARM_PHONES=on` | Lets people use the swarm from OpenCode Mobile. See [OpenCode Mobile](phone.md) |
| `SWARM_PHONES_PORT=29088` | Another port for phones, if you have no domain. Usually 28088 |
| `SWARM_PHONES_MEMORY=4g` | How much memory that may use. Usually 2 GB, enough for six people at the same moment |
| `SWARM_BUILDER_MEMORY=6g` | How much memory trying another version of OpenCode may use, for some minutes. Usually 4 GB. Without that, it waits with about 40 MB |
| `SWARM_BACKUP_FOLDER=/path/to/folder` | Where `./deploy/backup` and `./deploy/upgrade` keep backups |
| `SWARM_BACKUPS_TO_KEEP=14` | How many backups stay there |
| `SWARM_PROJECT=second` | Another name in Docker, for a second server on this computer. It also needs its own copy of the source, port, ports for previews and image |
| `SWARM_IMAGE=second:local` | Another name for the server's image |
| `SWARM_IMAGES_FROM=registry.example/oc-swarm` | Your own copy of the images, instead of GitHub's registry. They are checked in the same way |
| `SWARM_FILES_FROM=https://files.example/oc-swarm` | The same for the files of each release |

## Build it yourself

`./deploy/start --build` builds the server from the source in your copy, instead of downloading it. `./deploy/upgrade`, `./deploy/restore` and
`./deploy/host` know `--build` too. It takes some minutes, and needs about 8 GB where Docker keeps its files.

This also happens by itself if your copy has changes that are in no published version, for example your own. Newer guides alone don't count.
Each script says which of the two it does, and why.

**In a new copy,** the newest changes may not be a finished version yet. For a new server or host, `./deploy/start` and `./deploy/host` then take
the newest version that is out, and say so. With `--build`, they build what is there. They never do this if you changed something in the copy, if
it belongs to another user, such as with `sudo` in your own, or once there is a server.

## Without the internet

On a computer with the internet and Docker, get the repository, and download everything into it:

```sh
git clone https://github.com/briandilley/oc-swarm.git
cd oc-swarm
./deploy/download
```

In a new copy, this also takes [the newest version that is out](#build-it-yourself). It gets everything for the kind of processor that this
computer has. For another one, add `--for amd64` (Intel and AMD) or `--for arm64`.

Copy the whole folder `oc-swarm` to the other computer, for example with a USB drive of 4 GB or more. There, use `./deploy/start` and
`./deploy/host` as usual. They find the files in `deploy/downloads` and say so.

**To update,** do the same with a new folder. Then, on the server and on each host, in the copy that is there already:

```sh
git remote set-url origin /path/to/the/new/oc-swarm
cp -r /path/to/the/new/oc-swarm/deploy/downloads deploy/
```

After that, [update](updates.md) as usual. You can delete the older folders in `deploy/downloads`.

## After the computer restarts

The server comes back by itself, as long as Docker starts with the computer. This says `enabled` if it does:

```sh
systemctl is-enabled docker
```

If it says `disabled`, turn it on with `sudo systemctl enable docker`. `./deploy/start` tells you about this too. On a Mac, have Docker Desktop
start when you sign in, in its settings.

If you stopped the server yourself, for example with `docker stop`, it stays stopped. `./deploy/start` starts it again.

[What happens to hosts](hosts.md#after-the-computer-restarts), their sandboxes and agents is another matter.

## On a computer with a public address

If the computer has a public address, `./deploy/start` says so and only this computer can
open the server until you choose. Docker's open ports can bypass the computer's firewall. A
rented server often has a public address that it can't see itself. Set `SWARM_OPEN_TO=computer`
there, unless everyone on the internet may reach the sign-in page.

## Without Compose

If you run `swarm-server` without Compose, `swarm-server --help` lists its settings.
