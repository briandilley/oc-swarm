# Use a Mac as a host

A Mac with Docker can be a host too. Its sandboxes are Linux containers, as on any other host. **They
can't use Xcode, so agents can't build iPhone apps there yet.** [Virtual machines](virtual-machines.md)
and sandboxes [directly on the host](directly-on-a-host.md) also need a Linux host.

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

We followed this guide on a Mac Studio with Apple silicon, macOS 15 and Docker Desktop 4.15, up to an agent that worked in a sandbox
there. The AI was a stand-in. The service in step 3 started the worker, also again after a crash and after an update. **Nobody has
restarted a Mac with it yet.**

- Through the [proxy](hosts.md#choose-how-sandboxes-connect), Git got files from GitHub over HTTPS, and SSH reached GitHub. Nobody has tried a
  database's client there.
- Older versions of Docker, such as 20, have no IPv6 in containers. Programs in there can't listen on `::1`, as some development
  servers do.

There is no download for a Mac yet, so you build the worker yourself.

Install and set up this first:

- **Apple's command line tools,** with `xcode-select --install`, then Rust with `rustup` and Node 24 or
  newer. You don't need Xcode itself.
- **Docker.** Docker Desktop only runs while its user is signed in to the Mac. So turn on "Start Docker
  Desktop when you sign in to your computer" in its settings. They also say how much memory all containers
  can use together. [Lima](https://lima-vm.io/docs/usage/autostart/) 2.2 or newer can start Docker before
  anyone signs in, but we haven't tried the swarm with it.
- **No sleep.** While a sandbox or an agent runs, the worker keeps the Mac awake. After that it may go to
  sleep, and is then offline until somebody wakes it up. If it is only a host, turn that off, and have it
  start again after a power cut: `sudo pmset -a sleep 0 autorestart 1`. Nothing keeps a laptop awake once
  you close it.
- **FileVault.** With it, nothing starts after a restart until somebody enters a password at the Mac. With
  Apple silicon and macOS 26 or newer, that also works over SSH, if "Remote Login" is on. Without FileVault,
  the worker starts by itself, but no password protects the Mac's disk.

The worker runs as the user who runs Docker there, and not as root. Best, nobody uses that account for
anything else. Do all of this as that user. `sudo` needs an administrator:

1. Get the files, then build the worker and install it. Stay in this folder for the other steps:

   ```sh
   git clone https://github.com/briandilley/oc-swarm.git
   cd oc-swarm
   ./crates/helper/build
   (cd agent && npm ci && npm run build)
   cargo build --release -p swarm-worker
   sudo mkdir -p /usr/local/lib/swarm-worker /var/lib/swarm-worker
   sudo install target/release/swarm-worker target/sandbox/* /usr/local/lib/swarm-worker
   sudo chown -R "$(whoami)" /var/lib/swarm-worker
   ```

2. Join with the command from the host's page, under **On a Mac, or by hand**, but **without `sudo`** and with the installed worker. Do the
   same for `move`. Otherwise, the service can't read what they save:

   ```sh
   /usr/local/lib/swarm-worker/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

3. Fill in who you are and where your Docker is, and start the service:

   ```sh
   cp crates/worker/launchd/swarm-worker.plist target/
   plutil -replace UserName -string "$(whoami)" target/swarm-worker.plist
   plutil -replace EnvironmentVariables.DOCKER_HOST -string \
     "$(docker context inspect --format '{{.Endpoints.docker.Host}}')" target/swarm-worker.plist
   sudo install -m 644 target/swarm-worker.plist /Library/LaunchDaemons/
   sudo launchctl bootstrap system /Library/LaunchDaemons/swarm-worker.plist
   ```

   macOS may say that it added a background item. Leave that on. What the worker says is in
   `/var/lib/swarm-worker/worker.log`, which only you can read. If the host's page doesn't say that it's online, and there
   is no such file, look at `last exit code` in what `launchctl print system/swarm-worker` shows. With `78`, macOS can't
   write that file: the folder has to belong to you.

Then make [the image with tools](hosts.md#the-image-with-tools) and [add a machine](hosts.md#add-a-machine).

**To update** the worker, [update the server first](updates.md). Then run this in the folder from step 1, with the version
that the server shows. The last command has the worker save people's logins and end, and the new one starts by itself.
Containers go on meanwhile. Agents that are at work stop, and wait for their owner's next prompt:

```sh
./update 0.1.0-beta.2
./crates/helper/build
(cd agent && npm ci && npm run build)
cargo build --release -p swarm-worker
sudo install target/release/swarm-worker target/sandbox/* /usr/local/lib/swarm-worker
sudo launchctl kill SIGTERM system/swarm-worker
```

**To stop** it until the Mac starts again, run `sudo launchctl bootout system/swarm-worker`. The last command
of step 3 starts it earlier. The log only grows, by a few lines for each session. To empty it, also while the worker
runs: `: > /var/lib/swarm-worker/worker.log`

**To remove** the host, first press "Remove" on its page while the worker runs, because it then deletes its
sandboxes. Once `docker ps --all --filter label=swarm.host` shows none any more:

```sh
sudo launchctl bootout system/swarm-worker
sudo rm -r /Library/LaunchDaemons/swarm-worker.plist /usr/local/lib/swarm-worker /var/lib/swarm-worker
```
