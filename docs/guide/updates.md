# Update the swarm

Update in this order: the server, then each host. The plugin in everyone's OpenCode updates itself.

## The server

```sh
./deploy/upgrade /path/to/folder
```

This gets the newest version of what your copy of the repository [follows](#stable-versions-or-betas). If the server runs that
already, nothing happens. Otherwise it downloads the new version and makes a backup while the old one runs. It then changes a copy of
the database, so it needs room for that. If anything fails, the old version goes on with
everything it had, and the source goes back to it too. The server is away for some seconds, or longer with a large database.
A new version can need more ports. If another program has one, the upgrade says so before it starts.
If the new version doesn't start, going back takes a minute longer.
Agents go on as long as that is shorter than the outage limit of their host, which is 60 seconds
unless you change it.

If something ends it, such as a power cut, run it again, or run `./deploy/start`. Both bring back
a server with all data.

If you changed files of the swarm yourself, the upgrade stops before it changes anything. `./deploy/upgrade --without-update
/path/to/folder` builds what you have. `./deploy/upgrade --build /path/to/folder` updates too, and
[builds the new version](server.md#build-it-yourself) instead of downloading it.

**If it says that something isn't what was built for a version,** nothing was used, and the old version goes on. Try again. If it
comes back, tell the maintainers.

If your copy is from before `./update` existed, run `git pull` once before the first upgrade.

### Stable versions or betas

Choose what your copy gets:

| Command | You get | Its branch |
| --- | --- | --- |
| `./update stable` | Versions that passed all tests, also those with virtual machines. You have this after `git clone` | `main` |
| `./update beta` | New things first. Each beta passed the quick tests only | `develop` |

After that, `./update` alone gets the newest version of it, and `git status` says which branch you are on. Until the first stable version is
out, you get everything on `main` as it is.

You never lose anything by this. If you have a beta and choose stable versions, you keep it until a stable version has everything that is in it.

`./update` asks GitHub which versions are out. If GitHub doesn't answer, it changes nothing, and you can run it again later.

**If `./update` says that a version was changed, stop there.** A real version never changes, so someone may have taken over the project.
Ask the maintainers before you get a new copy, because a new copy can't notice it.

### Which version runs?

- **In OpenCode:** `/swarm-details` in a remote session shows the version of the server and of your plugin.
- **On the web page:** open the menu under your name. A host's page shows its **Worker version**.
- **In a terminal:** `/usr/local/lib/swarm-worker/swarm-worker --version` on a host, or `./version` in a copy of the repository.

`0.1.0-beta.2+3.af79cc89` means three commits after `0.1.0-beta.2`, and `0.0.0+af79cc89` is a commit from before the first version.
A copy with only newer guides is still `0.1.0-beta.2`.

## The hosts

Update the server first, because a worker that is newer can't connect to it. Then, on each host, get
the version that the server shows, and run `./deploy/host` without anything:

```sh
./update 0.1.0-beta.2
./deploy/host
```

It downloads the new worker while the old one runs, about 15 MB, and then changes to it. If
there is nothing new, the worker goes on without a restart. If the new one doesn't reach the server within 30 seconds, it goes
back to the one from before. It stays the same host, with all sandboxes and their files:

- Containers go on.
- Agents at work stop, and wait for their owner's next prompt.
- Virtual machines, and sandboxes [directly on the host](directly-on-a-host.md), start again. What ran in them ends.

To let work finish first, press **Start draining** on the host's page, and **Stop draining** after the update.

This doesn't update the program for sandboxes directly on the host. [Sandboxes directly on a host](directly-on-a-host.md) says how to do
that. It doesn't change images for virtual machines either. To make a newer one, run the command in
[Virtual machines](virtual-machines.md) again.

## The plugin

It updates itself when OpenCode's background service starts, and then once a day. Close OpenCode and open it again to use the new version.
To update at once, run this in the folder where you have OpenCode open:

```sh
opencode plugin update
```

If the server has another version, `/swarm-details` shows the command for exactly that one.
[Keep it up to date](opencode.md#keep-it-up-to-date) has the rest, such as being asked first, betas, and copies of this repository.

## OpenCode for agents

The server comes with a version of OpenCode for agents. Hosts fetch it by themselves and try it out,
and **Hosts > OpenCode** says how far each one is. Agents run it once you choose **Update all hosts**
there. They finish what they do first, and conversations stay. New prompts can wait for up to 10 minutes.
If something doesn't work with the new version, **Go back** on the same page brings back the one from
before, also with all conversations. If it failed on a host, **Try again** is next to that host.

### Try a newer version of OpenCode

![Trying a newer version of OpenCode on one host first](../pictures/opencode-versions.png)

OpenCode often has a new release before the swarm comes with it. You can try one under **Newer versions** on
the same page. The server then downloads about 100 MB from `registry.npmjs.org`, builds it and checks
it, which takes some minutes. A version that fails reaches no host. If only Claude or ChatGPT plans don't
work with it, the page says so, and you decide. Use it on one host first, and go back with one click if
you don't like it. The page says **Not tested** wherever a host has such a version. After an update of the
swarm, that host keeps it but misses the swarm's latest fixes, and the page offers to build it again.
The server only looks for new releases when you press the button, or once a day if you turn that on.

### Hosts that take no programs from the server

Whoever takes over your server could give your hosts a program of their own this way, and with it
read people's logins to Claude and ChatGPT there. If you don't want that on a host, start its worker
with `SWARM_ONLY_OWN_AGENT=1`. It then takes no programs from the server, and you always update it by
hand.
