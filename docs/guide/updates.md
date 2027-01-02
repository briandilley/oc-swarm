# Update the swarm

Update in this order: the server, then each host. The plugin in everyone's OpenCode updates itself.

## The server

```sh
oc-swarm update
```

This gets the newest version of the program itself, makes a backup while the old server runs, and then changes the server to the new version. If
this computer is a host too, it comes last. If everything is up to date, nothing happens. Nothing ever updates by itself: only you start this.

It changes a copy of the database, so it needs room for that. If anything fails, the old version goes on with everything it had. The server is
away for some seconds, or longer with a large database. A new version can need more ports. If another program has one, the update says so before
it starts. Only a problem with [phones](phone.md) never stops an update, unless you chose `SWARM_PHONES=on`. A new version that ends again
each time is given up after some seconds, and one that runs but never gets ready after a minute. Then the old one comes back. Agents go on
as long as all of that is shorter than the outage limit of their host, which is 60 seconds unless you change it.

**Phones can connect without a setting now,** and in older versions they couldn't. If you never chose `SWARM_PHONES`, the
first update from one of those also downloads their part, about 135 MB, and opens port 28088 if you have no domain. It says so once.
To turn that off, see [OpenCode Mobile](phone.md#turn-it-off). If you turned it off before, it stays off.

**Agents can install system packages now,** in containers. From `0.1.0-beta.12` or before, sandboxes stay as they are, and **the next time
someone resets theirs, agents are root in it,** if the host has Docker 29.10.1 or newer, which is in Docker Desktop since 4.101.0. The same goes for each new one. That is weaker than before: if you rely
on containers to keep people apart who don't trust each other, set **System packages** to **Off** on each machine's page right after the update, before anyone
resets a sandbox or sets up a new one, or use virtual machines. With an older Docker, nothing changes until you update it or choose **On**. [Let agents install system packages](hosts.md#let-agents-install-system-packages) says more.

If something ends it, such as a power cut, run it again, or run `oc-swarm server`. Both bring back a server with all data.

**The backup** goes to the folder in the setting `SWARM_BACKUP_FOLDER`. Without that, it is on the server's own disk, and the newest three stay
there. [Another disk is better](backups.md).

**With Homebrew,** `oc-swarm update` doesn't change the program itself. It says when there is a newer one. Run `brew upgrade oc-swarm` then, and
`oc-swarm update` again for the server and the host.

**If it says that something isn't what was built for a version,** nothing was used, and the old version goes on. Try again. If it
comes back, tell the maintainers.

**With a copy of the source** instead of the program, see [its own guide](from-source.md#update).

### Stable versions or betas

| Command | You get |
| --- | --- |
| `oc-swarm update stable` | Versions that passed all tests, also those with virtual machines |
| `oc-swarm update beta` | New things first. Each beta passed the quick tests only |
| `oc-swarm update 0.1.0-beta.7` | Exactly this version, if it is newer than yours |

After the first two, `oc-swarm update` alone gets the newest version of that kind. Before you choose, it follows the kind that you installed. Until
the first stable version is out, there are only betas.

You never lose anything by this. If you have a beta and choose stable versions, you keep it until a stable version has everything that is in it.
If you follow betas, `oc-swarm update` tells you once a stable version has everything of the newest one.
It never goes back to an older version, because that couldn't read the newer database.

It asks GitHub which versions are out. If GitHub doesn't answer, it changes nothing, and you can run it again later.

### Which version runs?

- **In OpenCode:** `/swarm-details` in a remote session shows the version of the server and of your plugin.
- **On the web page:** open the menu under your name. A host's page shows its **Worker version**.
- **In a terminal:** `oc-swarm status` shows the program, the server and the host on this computer.

A version such as `0.1.0-beta.2+3.af79cc89` was [built from a copy of the source](from-source.md#which-version-is-this-copy).

## The hosts

Update the server first, because a host gets the version of its server. Then run this on each host:

```sh
oc-swarm update
```

It brings the host to the version of its server, and not to a newer one. The worker knows that version once it has been connected. This asks for
your password, because the worker belongs to root.

It downloads the new worker while the old one runs, about 15 MB, and then changes to it. If
there is nothing new, the worker goes on without a restart. If the new one doesn't reach the server within 30 seconds, it goes
back to the one from before. It stays the same host, with all sandboxes and their files:

- Containers go on.
- Agents at work stop, and wait for their owner's next prompt.
- Virtual machines, and sandboxes [directly on the host](directly-on-a-host.md), start again. What ran in them ends.

Machines keep [their image and script](hosts.md#the-image-and-its-script), and so do their sandboxes. If the new version has another standard script,
the machine's page says so.

**From `0.1.0-beta.12` or before:** machines with the image `swarm-tools` go on with it, but nothing updates it any more. For the new setup, with Node, Python and
much more, press **Use the standard setup** on the machine's page. If the machine uses the proxy, also add these three sites to its list. New machines have them:

- `nodejs.org`, `mise-versions.jdx.dev` and `tuf-repo-cdn.sigstore.dev`, with which `mise` gets other versions of Node

To let work finish first, press **Start draining** on the host's page, and **Stop draining** after the update.

**On a Mac, the first update from `0.1.0-beta.15` or before needs one more click** if the server is in your local network. macOS asks at the Mac's screen
whether "swarm-worker" may find devices on local networks. Click **Allow**. The update waits up to 10 minutes for that, while the old worker goes on.
**Updates after that one don't ask.** [Use a Mac as a host](mac.md#if-macos-keeps-the-host-out-of-the-network) says what to do if there is no question.

On Linux, this doesn't update the program for sandboxes directly on the host. [Sandboxes directly on a host](directly-on-a-host.md) says how to
do that. On a Mac, it does. It doesn't change images for virtual machines either. To make a newer one, run the command in
[Virtual machines](virtual-machines.md) again.

## The plugin

**If your plugin is from `0.1.0-beta.10` or before, update it,** because agents in your local chats can use your remote sessions there without
asking you.

It updates itself when OpenCode's background service starts, and then once a day. Close OpenCode and open it again to use the new version.
To update at once, run this in the folder where you have OpenCode open:

```sh
opencode plugin update
```

If the server has another version, `/swarm-details` shows the command for exactly that one, if npm has it.
If the old version is still there after that, see [If OpenCode doesn't notice a change](opencode.md#if-opencode-doesnt-notice-a-change).
[Keep it up to date](opencode.md#keep-it-up-to-date) has the rest, such as being asked first, betas, Git, and copies of this repository.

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
