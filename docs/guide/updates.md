# Update the swarm

Update in this order: the server, then each host, then the plugin in everyone's OpenCode.

## The server

```sh
git pull
./deploy/upgrade /path/to/folder
```

This builds the new version and makes a backup while the old one runs. It then changes a copy of
the database, so it needs room for that. If anything fails, the old version goes on with
everything it had. The server is away for some seconds, or longer with a large database.
A new version can need more ports. If another program has one, the upgrade says so before it starts.
If the new version doesn't start, going back takes a minute longer.
Agents go on as long as that is shorter than the outage limit of their host, which is 60 seconds
unless you change it.

If something ends it, such as a power cut, run it again, or run `./deploy/start`. Both bring back
a server with all data.

## The hosts

Update the server first, because a worker that is newer can't connect to it. Then, on each host:

```sh
git pull
./deploy/host
```

It builds the new worker while the old one runs, and then changes to it. If the new one doesn't reach the server within 30 seconds, it goes
back to the one from before. It stays the same host, with all sandboxes and their files:

- Containers go on.
- Agents at work stop, and wait for their owner's next prompt.
- Virtual machines, and sandboxes [directly on the host](directly-on-a-host.md), start again. What ran in them ends.

To let work finish first, press **Start draining** on the host's page, and **Stop draining** after the update.

The program for sandboxes directly on the host and images for virtual machines have their own updates, on
[their](directly-on-a-host.md) [pages](virtual-machines.md).

## The plugin

Everyone gets the new version of this repository on their computer, and runs `opencode service restart`.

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
