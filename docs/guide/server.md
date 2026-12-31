# The server

The server is what everyone connects to: OpenCode, browsers, phones and hosts. One computer runs it, and it can be a host too.

## Start it

You need Docker with Compose, and [the program `oc-swarm`](setup.md#1-install-the-server). This downloads the server, starts it with PostgreSQL
and waits until both are ready:

```sh
oc-swarm server
```

It says what it downloads, about 350 MB in all, and [checks it](how-it-works.md#where-the-programs-come-from) before anything runs.

The first time, it also prints a link for creating the administrator. The link
works once, for one hour. Open it on any device in the same network, such as your phone.

Browsers warn that they don't know the server's certificate, because the server made it
itself. Go on if this is your own network. Some browsers ask again from time to time.
Connections are encrypted, and `http://` addresses only lead to the `https://` one.

**Give the computer a fixed address** in your router's settings, so that hosts and people still find it. The computer's name with
`.local`, such as `https://home-server.local:8080`, also works on many networks. If its address or name changes, run
`oc-swarm server` again.

**The server belongs to whoever starts it.** Its keys, settings and usual backups are in `~/.local/share/oc-swarm`, or on a Mac in
`~/Library/Application Support/oc-swarm`. Only that user can read them. If you start it with `sudo`, all of that is root's, so use `sudo` for every
other command too. You don't need `sudo` if you may use Docker.

**What runs here?** `oc-swarm status` says it, with the version, the address and the newest backup. `oc-swarm --help` shows all commands.

**If the computer has several addresses,** `oc-swarm server` takes the one that it uses for the internet, and shows the others for each
network card. Hosts and people get that address, so look whether it is the right one. To choose another one, run
`oc-swarm settings SWARM_ADDRESS=192.168.1.21`, and then `oc-swarm server` again. The server answers at all of them either way.

**A firewall on this computer** has to let port 8080 through, and also 28080 to 28087 for previews and 28088 for phones, if you have no domain.

**Next:** [add a host](hosts.md), [invite people](people.md), and set up [backups](backups.md).

## Settings

Change one like this, and then start the server again so that it uses it:

```sh
oc-swarm settings SWARM_PORT=9000
oc-swarm server
```

`oc-swarm settings` alone shows all of them, and what you have changed. `oc-swarm settings SWARM_PORT=` makes one as usual again.

| Setting | What it does |
| --- | --- |
| `SWARM_OPEN_TO=computer` | Only this computer can open the server, at `http://localhost:8080` |
| `SWARM_OPEN_TO=network` | Opens it to the network even if the computer has a public address |
| `SWARM_PORT=9000` | Uses another port |
| `SWARM_ADDRESS=192.168.1.21` | Which address hosts and people get, if this computer has several. Only without a domain |
| `SWARM_PREVIEW_PORT=30000` | The first of eight more ports, which show programs that run in sandboxes. Usually 28080 to 28087 |
| `SWARM_TIME_ZONE=Europe/Berlin` | When a day begins for usage. `oc-swarm server` adds this computer's time zone the first time |
| `SWARM_URL=https://swarm.example` | The address people use, if you have a domain of your own |
| `SWARM_TLS_CERT=/path/to/cert.pem` | Your own certificate for that domain, with all certificates it needs |
| `SWARM_TLS_KEY=/path/to/key.pem` | The key of your certificate |
| `SWARM_PREVIEW_NAME=swarm-previews.example` | A second name, only for programs that run in sandboxes. See [Previews with a domain](domain.md#previews-with-a-domain) |
| `SWARM_PHONES=off` | Nobody can use the swarm from [OpenCode Mobile](phone.md). Usually on, and then it doesn't stop the server if something is wrong with it. With `on`, that is an error |
| `SWARM_PHONES_PORT=29088` | Another port for phones, if you have no domain. Usually 28088 |
| `SWARM_PHONES_MEMORY=4g` | How much memory that may use. Usually 2 GB, enough for six people at the same moment |
| `SWARM_BUILDER_MEMORY=6g` | How much memory trying another version of OpenCode may use, for some minutes. Usually 4 GB. Without that, it waits with about 40 MB |
| `SWARM_BACKUP_FOLDER=/path/to/folder` | Where `oc-swarm backup` and `oc-swarm update` keep backups. Best on another disk |
| `SWARM_BACKUPS_TO_KEEP=14` | How many backups stay there. Usually 14, and 3 if you chose no folder |
| `SWARM_PROJECT=second` | Another name in Docker, for a second server on this computer. Each user has one with `oc-swarm`, so the second one belongs to another user. It also needs its own `SWARM_IMAGE`, `SWARM_PORT` and `SWARM_PREVIEW_PORT` |
| `SWARM_IMAGE=second:local` | Another name for the server's image |
| `SWARM_IMAGES_FROM=registry.example/oc-swarm` | Your own copy of the images, instead of GitHub's registry. They are checked in the same way |
| `SWARM_FILES_FROM=https://files.example/oc-swarm` | The same for the files of each release |
| `SWARM_RELEASES_FROM=https://files.example/about` | Your own copy of what GitHub's API says about versions, which `oc-swarm update` asks. It has the checksums of the program, so only use one that you trust like GitHub |

## Build it yourself, or without the internet

Both need a copy of the source instead of the program. [Run it from a copy of the source](from-source.md) says how.

## After the computer restarts

The server comes back by itself, as long as Docker starts with the computer. This says `enabled` if it does:

```sh
systemctl is-enabled docker
```

If it says `disabled`, turn it on with `sudo systemctl enable docker`. `oc-swarm server` tells you about this too. On a Mac, have Docker Desktop
start when you sign in, in its settings.

If you stopped the server yourself, for example with `docker stop`, it stays stopped. `oc-swarm server` starts it again.

[What happens to hosts](hosts.md#after-the-computer-restarts), their sandboxes and agents is another matter.

## On a computer with a public address

If the computer has a public address, `oc-swarm server` says so and only this computer can
open the server until you choose. Docker's open ports can bypass the computer's firewall. A
rented server often has a public address that it can't see itself. Set `SWARM_OPEN_TO=computer`
there, unless everyone on the internet may reach the sign-in page.

## Remove the server

```sh
oc-swarm remove
```

It says first what goes and what stays, and only goes on if you type `remove`. The data stays unless you also type `delete`, so that
`oc-swarm server` can bring everything back. It brings back the version that you had, also if the program is newer by then, and
`oc-swarm update` updates it from there. Backups always stay. To remove the program itself, delete the file that `which oc-swarm` shows, or
use `brew uninstall oc-swarm`.

## Without Compose

If you run `swarm-server` without Compose, `swarm-server --help` lists its settings.
