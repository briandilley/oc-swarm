# Use a Mac as a host

A Mac with Apple silicon and Docker can be a host too. Its sandboxes are Linux containers, as on any other host. **For Xcode and
iPhone apps, it can also have [sandboxes directly on the Mac](#sandboxes-directly-on-the-mac)**, once you set that up.
[Virtual machines](virtual-machines.md) still need a Linux host.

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
- **8 GB of free space** on the Mac's disk, and as much in Docker. Most of that is only needed while the host sets up
  [the image](hosts.md#the-image-and-its-script) for its sandboxes. With an image of your own and no script, 4 GB are enough.

## Add the Mac

1. In the web page, open **Hosts** and press **Add host**. Give it a name, and press **Create a code** on its page. The code works once,
   for one hour.
2. Sign in to the Mac as the user who runs Docker, open Terminal, and run what the page shows, **without `sudo`** before it:

   ```sh
   curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0
   oc-swarm host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

3. It downloads the worker, about 17 MB, asks for your password, and then for the code. The host's page then says **Online**.
4. **If the server is in your local network, macOS asks once** at the Mac's screen whether "swarm-worker" may find devices on local networks.
   Click **Allow**, because the host can't reach its server without that. The command waits up to 10 minutes for this. The code isn't used
   before that.
5. macOS may say that a background item was added. Leave that on, or the worker won't start any more.

**If it says "macOS finds no way to the server",** check the address first. If you didn't type the command in Terminal, but in another app such as
iTerm, macOS may keep that app out of your network. Open System Settings, **Privacy & Security**, **Local Network**, and turn it on. Then run the
same command again. The code wasn't used, so it still works until its hour is over.

Then [add a machine](hosts.md#add-a-machine). The host sets up [its image](hosts.md#the-image-and-its-script), which needs about 2 GB in Docker.

If something is missing, it says what before it changes anything. If anything ends it in the middle, run it again.
[All its options](hosts.md#add-a-host) are in the guide for hosts.

**What it does:** it puts the worker into `/usr/local/lib/swarm-worker`, and what the host knows into `/var/lib/swarm-worker`, which only you
can read. The program that macOS starts is `/Library/PrivilegedHelperTools/swarm-worker`. It stays there in all versions, so that macOS
[doesn't ask again](../adr/0078-the-worker-of-a-mac-stays-in-one-place.md) about the local network. macOS starts it with the Mac, as the
service `swarm-worker`, and again whenever it ends.

**If you have several Dockers,** it takes the one that your `docker` command uses. The host's updates stay with that one, because its sandboxes
are there, also if you choose another one for your own work later.

**If somebody installed the worker by hand,** it finds that one and changes nothing. It shows two
commands that put the old service away. Run them, and then `oc-swarm host`. It stays the same host, with all sandboxes.

### If macOS keeps the host out of the network

The host is offline then, and its log says `No route to host (os error 65)`.

- **You only have SSH:** the question is at the Mac's screen, and only somebody there can answer it. If the Mac is locked, it appears once you
  unlock it. Screen Sharing should show it too, but we haven't tried that.
- **There is no question:** macOS asks once and remembers the answer, also **Don't Allow**. Open System Settings, **Privacy & Security**, and
  further down **Local Network**. Turn on each **swarm-worker** there, because older versions may have left some. The host comes online by
  itself, without a restart.
- **You weren't signed in at the screen** when you added the Mac or ran this first update, but only over SSH: macOS lets the host through until you
  sign in there, and then keeps it out. Sometimes it doesn't even ask, and only System Settings help, as above. `oc-swarm host` and `oc-swarm update` say it
  at the end. So sign in at the screen before you run them.

## Look after it

- **What runs:** `oc-swarm status`
- **What the worker says:** `tail /var/lib/swarm-worker/worker.log`. Once that has more than 10 MB, the worker only keeps the end of it. If the host
  isn't online and there is no such file, look at `last exit code` in what `launchctl print system/swarm-worker` shows. With `78`, macOS can't
  write that file: the folder has to belong to the user who runs Docker.
- **To update:** [update the server first](updates.md), and then run this on the Mac. It brings the host to the version of its server:

  ```sh
  oc-swarm update
  ```

  Containers go on meanwhile. Agents that are at work stop, and wait for their owner's next prompt. Sandboxes directly on the Mac start
  again: their files stay, but what ran in them ends. If the new worker doesn't reach the server
  within 30 seconds, the one from before comes back.

  **The first update from `0.1.0-beta.15` or before needs one more click** if the server is in your local network: macOS asks at the Mac's
  screen about "swarm-worker", so click **Allow**. The worker from before goes on while the update waits for that, and no agent stops. If
  nobody clicks within 10 minutes, nothing has changed. Click later, and run it again. **Updates after that one don't ask.**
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

It shows what stays, such as the key of this host, and how to delete that too. Accounts of sandboxes directly on the Mac
stay as well, because macOS lets no program delete them. If it says that the worker still deletes sandboxes, wait some minutes and run it again.
Otherwise, their files stay too.

## What we tried

We did this on one Mac Studio with Apple silicon, macOS 15 and Docker Desktop 4.15: a new host, an agent that worked in a sandbox, an update,
an update to a version that doesn't start, and the removal. The server ran on the same Mac, and the AI was a stand-in. **Nobody has restarted
a real Mac with it yet.**

- Through the [proxy](hosts.md#choose-how-sandboxes-connect), Git got files from GitHub over HTTPS, and SSH reached GitHub. Nobody has tried a
  database's client there.
- Older versions of Docker, such as 20, have no IPv6 in containers. Programs in there can't listen on `::1`, as some development
  servers do.

We only tried [what macOS asks about the local network](#if-macos-keeps-the-host-out-of-the-network) in a virtual machine with macOS 15.6.1, with a
stand-in for Docker and the server in another virtual machine.

**To build the worker yourself,** run `./deploy/host` in a copy of the source instead, with `--build`. That needs Apple's command line tools
(`xcode-select --install`), Rust with `rustup`, and Node 24 or newer. We haven't tried that whole way yet.

## Sandboxes directly on the Mac

In these, agents use the Mac's own tools. They can build iPhone apps with Xcode, and test them in a simulator. Each sandbox gets an account of
its own on that Mac. The agent itself stays in its container, so the Mac still needs Docker.

**This keeps less apart than containers do, so only use it for people and projects you trust.** It is off until you set it up and
turn it on.

Before you let agents of several people share a Mac, check for yourself whether
[Apple's license for macOS](https://www.apple.com/legal/sla/docs/macOSSequoia.pdf) allows that. It says that "only one user may use
the Apple Software at a time", with exceptions.

### Set it up

1. Install Xcode, open it once, and let it install what it asks for. Under **Xcode > Settings > Components**, get the simulator for iOS that
   it offers. Sandboxes can't download that themselves. Without it, Xcode refuses to build for iPhones at all.
2. Run this as the user who runs Docker, **without `sudo`** before it. The host and its server need 0.1.0-beta.13 or newer:

   ```sh
   oc-swarm host --macos-sandboxes
   ```

   It installs a small program that makes the accounts, and asks for your password for that.
   [Its own page](../../crates/accounts/README.md) says what it can do and what it never does.
3. On the host's page, press **Turn on** at **Sandboxes directly on this host**, after you read what it means.
4. Press **Add machine**, and choose **macOS** as its system. On its page, choose **Directly on the host** for its sandboxes, and the normal
   network.

**How much they get:** there can be 20 of these sandboxes. Those that run get half of the Mac's memory together, without what Docker may use, and
half of its cores. The command shows these numbers. To change them, use `sudo nano /etc/swarm-accounts.conf`. That counts at once, and updates
never change it.

**Updates** of the host also bring this program. If you go back to 0.1.0-beta.12 after that, the host still offers these
sandboxes, but never agents.

**To stop it,** press **Turn off** on the host's page. The files of the sandboxes stay until their owners delete them.

### What agents can do there

| | |
| --- | --- |
| Build an app for a simulator, or for an iPhone without signing it | Works |
| Unit tests, and tests that tap through the app, in a simulator | Works |
| Sign with a certificate that you made yourself | Works, but the keychain has to be unlocked after each start of the sandbox, with `security unlock-keychain` |
| Sign with a certificate from Apple, or install on a real iPhone | Not tried |

We tried that on one Mac with macOS 15.6 and Xcode 26.3, with one small app, in accounts like those of the sandboxes. **Nobody has done it
through the swarm yet.**

### What to know before you turn it on

- **macOS doesn't limit the memory or the processor time of these sandboxes.** The size of a machine only counts when the swarm decides
  whether another sandbox may start. A single one can slow down the whole Mac, and nothing ends it by itself. Stop it on the page then.
- **Builds in several sandboxes at once slow the whole Mac down.** They have a lower priority, so that whoever works on the Mac comes first.
  Simulators don't have that, because macOS starts them.
- **They reach every folder that is open to everybody,** such as `/Users/Shared`, folders on other disks, and home folders that somebody has
  opened. What everybody may change there, they can change too.
- **They always have the normal network.** So they reach the internet, your home network, and services that only listen on the Mac's `127.0.0.1`.
- **If the Mac gets its users from a directory service,** such as LDAP, make sure that nobody there has a number from 70000 to 99999.
  They could open the files of sandboxes.

macOS doesn't let a program delete accounts. So one is emptied after its sandbox, and only the same person gets it again:

- **Something can get from one project of a person into another one of theirs.** A few folders of macOS stay in the account, and nobody can check
  that they are empty.
- **Running a Mac app with Apple's App Sandbox uses the account up.** macOS makes a folder for each such app, and
  nobody can delete it or check what is in it. So once that sandbox is deleted, nobody gets its account again. All apps
  from Apple's App Store for Macs have the App Sandbox, and Xcode turns it on for new Mac apps. We tried this with such a
  folder, but not with a real app. Apps for iPhones in a simulator don't do that.
- **Somebody else can use it up too,** if a sandbox opens a folder in `/tmp`, `/var/tmp` or `/Users/Shared` for everybody. What
  other people put in there isn't deleted, and then nobody gets the account again.
- **So can a locked link.** If an agent or a program in the sandbox locks a link with `chflags -h uchg`, nobody gets the account
  again. Other locked files are fine. We don't know of a tool that does this by itself.
- **Empty accounts count towards the most that this Mac's settings allow.** If Alex once had 20 of these sandboxes and deleted them all,
  Riley can't make one. The page doesn't warn about that.
- **Used-up accounts count too.** The page of the host says how many there are, and how
  many more can be made, as soon as one is used up.
- **Only a person can remove them,** in Terminal on the Mac itself. We haven't tried that yet, so the commands aren't here.

**Agents can't run directly on a Mac yet,** without Docker. That's [planned](https://github.com/briandilley/oc-swarm/issues/51).
