# Use a Mac as a host

A Mac with Apple silicon and Docker can be a host too. Its sandboxes are Linux containers, as on any other host. **They
can't use Xcode, so agents can't build iPhone apps there yet.** [Virtual machines](virtual-machines.md)
and sandboxes [directly on the host](directly-on-a-host.md) also need a Linux host.

## Before you start

- **Docker.** Docker Desktop only runs while its user is signed in to the Mac. So turn on "Start Docker
  Desktop when you sign in to your computer" in its settings. They also say how much memory all containers
  can use together. [Lima](https://lima-vm.io/docs/usage/autostart/) 2.2 or newer can start Docker before
  anyone signs in, but we haven't tried the swarm with it.
- **The user.** The worker, which is the host's program, runs as the user who runs Docker, and never as root. Best, nobody uses that account
  for anything else. It has to be an administrator of the Mac, because installing the worker needs `sudo`.
- **No sleep.** While a sandbox or an agent runs, the worker keeps the Mac awake. After that it may go to
  sleep, and is then offline until somebody wakes it up. If it is only a host, turn that off, and have it
  start again after a power cut: `sudo pmset -a sleep 0 autorestart 1`. Nothing keeps a laptop awake once
  you close it.
- **FileVault.** With it, nothing starts after a restart until somebody enters a password at the Mac. With
  Apple silicon and macOS 26 or newer, that also works over SSH, if "Remote Login" is on. Without FileVault,
  the worker starts by itself, but no password protects the Mac's disk.
- **4 GB of free space** on the Mac's disk.

## Add the Mac

1. In the web page, open **Hosts** and press **Add host**. Give it a name, and press **Create a code** on its page. The code works once,
   for one hour.
2. Sign in to the Mac as the user who runs Docker, open Terminal, and run what the page shows, **without `sudo`** before it:

   ```sh
   curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0
   oc-swarm host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

3. It downloads the worker, about 17 MB, asks for your password, and then for the code. After that, it downloads the image for sandboxes,
   about 175 MB. The host's page says **Online**.
4. macOS may say that a background item was added. Leave that on, or the worker won't start any more.

**If it says "macOS finds no way to the server",** macOS may keep the app that you typed the command in out of your network. Open System Settings,
**Privacy & Security**, **Local Network**, and turn that app on, such as Terminal. Then run the same command again. The code wasn't used, so it
still works until its hour is over.

Then [add a machine](hosts.md#add-a-machine), with the image `swarm-tools`.

If something is missing, it says what before it changes anything. If anything ends it in the middle, run it again.
[Its options](hosts.md#add-a-host) are the same as on Linux.

**What it does:** it puts the worker into `/usr/local/lib/swarm-worker`, and what the host knows into `/var/lib/swarm-worker`, which only you
can read. macOS starts the worker with the Mac, as the service `swarm-worker`, and again whenever it ends.

**If you have several Dockers,** it takes the one that your `docker` command uses. The host's updates stay with that one, because its sandboxes
are there, also if you choose another one for your own work later.

**If somebody installed the worker by hand,** it finds that one and changes nothing. It shows two
commands that put the old service away. Run them, and then `oc-swarm host`. It stays the same host, with all sandboxes.

## Look after it

- **What runs:** `oc-swarm status`
- **What the worker says:** `tail /var/lib/swarm-worker/worker.log`. Once that has more than 10 MB, the worker only keeps the end of it. If the host
  isn't online and there is no such file, look at `last exit code` in what `launchctl print system/swarm-worker` shows. With `78`, macOS can't
  write that file: the folder has to belong to the user who runs Docker.
- **To update:** [update the server first](updates.md), and then run this on the Mac. It brings the host to the version of its server:

  ```sh
  oc-swarm update
  ```

  Containers go on meanwhile. Agents that are at work stop, and wait for their owner's next prompt. If the new worker doesn't reach the server
  within 30 seconds, the one from before comes back.
- **To stop it** until the Mac starts again: `sudo launchctl bootout system/swarm-worker`. To start it earlier:

  ```sh
  sudo launchctl bootstrap system /Library/LaunchDaemons/swarm-worker.plist
  ```

- **If the server has another address now:** `/usr/local/lib/swarm-worker/swarm-worker move https://192.168.1.30:8080`, **without `sudo`**. Otherwise,
  the worker can't read what this saves.

**To remove the host,** first press **Remove** on its page while the worker runs, because it then deletes its sandboxes. Then run this on the Mac:

```sh
oc-swarm host --remove
```

It shows what stays, such as the image `swarm-tools`, and how to delete that too.

## What we tried

We did all of this on one Mac Studio with Apple silicon, macOS 15 and Docker Desktop 4.15: a new host, an agent that worked in a sandbox, an update,
an update to a version that doesn't start, and the removal. The server ran on the same Mac, and the AI was a stand-in. **Nobody has restarted
a Mac with it yet.**

- Through the [proxy](hosts.md#choose-how-sandboxes-connect), Git got files from GitHub over HTTPS, and SSH reached GitHub. Nobody has tried a
  database's client there.
- Older versions of Docker, such as 20, have no IPv6 in containers. Programs in there can't listen on `::1`, as some development
  servers do.

**To build the worker yourself,** run `./deploy/host` in a copy of the source instead, with `--build`. That needs Apple's command line tools
(`xcode-select --install`), Rust with `rustup`, and Node 24 or newer. We haven't tried that whole way yet.

## Sandboxes and agents directly on a Mac

Agents that work directly on a Mac are [planned](https://github.com/briandilley/oc-swarm/issues/51). Before you let those of several people share
one, check for yourself whether [Apple's license for macOS](https://www.apple.com/legal/sla/docs/macOSSequoia.pdf) allows that. It says that "only one user may
use the Apple Software at a time", with exceptions.

**When they come,** each sandbox gets an account of its own on that Mac. macOS doesn't let a program delete accounts, so
one is emptied after its sandbox, and only the same person gets it again. This is what an administrator then has to know:

- **Running a Mac app with Apple's App Sandbox uses the account up.** macOS makes a folder for each such app, and
  nobody can delete it or check what is in it. So once that sandbox is deleted, nobody gets its account again. All apps
  from Apple's App Store for Macs have the App Sandbox, and Xcode turns it on for new Mac apps. We tried this with such a
  folder, but not with a real app.
- **Apps for iPhones in a simulator don't do that.** We tried it with one small app in a simulator with iOS 18.0.
- **Somebody else can use it up too,** if a sandbox opens a folder in `/tmp`, `/var/tmp` or `/Users/Shared` for everybody. What
  other people put in there isn't deleted, and then nobody gets the account again.
- **So can a locked link.** If an agent or a program in the sandbox locks a link with `chflags -h uchg`, nobody gets the account
  again. Other locked files are fine. We don't know of a tool that does this by itself.
- **macOS doesn't limit the memory or the processor time of these sandboxes.** The size of a machine only counts when the swarm decides
  whether another sandbox may start. A single one can slow down the whole Mac, and nothing ends it by itself. Stop it on the page then.
- **An agent takes an account too,** if the Mac has no Docker. It counts towards what this Mac's settings allow, like a sandbox. It
  only reaches the AI services that its owner connected, and sandboxes can't read its files, also not those of the same person. Where
  Docker works, a new agent gets a container instead.
- **Claude Code can take as much memory as it wants there.** For an agent directly on a Mac, the size on the host's page only limits
  the part of OpenCode.
- **It depends on a tool that Apple calls deprecated.** macOS keeps an agent to those services with `sandbox-exec`. If an update of macOS changes
  that, agents don't start on this Mac, and their owners read why.
- **Used-up accounts count towards the most that this Mac's settings allow.** The page of the host says how many there are, and how
  many more can be made, as soon as one is used up.
- **Only a person can remove them,** in Terminal on the Mac itself. We haven't tried that yet, so the commands aren't here.
