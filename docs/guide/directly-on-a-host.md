# Sandboxes directly on a host

<!-- crates/server/tests/directly_on_a_real_host.rs runs the commands of this page in a real computer. -->

**For a Mac, there is [one command](mac.md#sandboxes-directly-on-the-mac) instead of all this.**

On a Linux host, sandboxes can also run without a container or virtual machine, each in an account of
its own on that computer. **This keeps the least apart, so only use it for people and projects you
trust.** It is off until an administrator turns it on for the host:

- All of them share the host's Linux. A mistake in it can let project code out, to other people's
  sandboxes and everything else on that computer.
- Every program on that computer can connect to what an agent starts on `localhost`. It can also take
  the port first, and then answer instead.
- They always have the [normal network](hosts.md#choose-how-sandboxes-connect), never the proxy. They also reach
  services that only listen on that computer's `127.0.0.1`, and every container there that has a network,
  also ports that it doesn't publish.
- They have no address for [shared models](shared-models.md#use-shared-models-in-a-sandbox) yet.
- A session can only start from a private repository at GitHub if its sandbox may use your
  [GitHub account](sessions.md#your-repositories-at-github).

Better don't use it on the computer of the swarm's own server. Whoever breaks out there is next to the
data of everyone. The page asks where the server runs, because the server can't always find that out,
such as in a virtual machine.

Only root can make accounts, and the worker shouldn't be root for this. So you install a small program
that does it for the worker, once, by hand. [Its own page](../../crates/accounts/README.md) says what it can do
and what it never does. The host needs `sudo`, systemd and the second version of cgroups, as current
systems have. Run all of this in the folder of this project.

1. Give the worker a user of its own without root's rights. Agents still need Docker, so it has to be
   allowed to use that. **Whoever may do that can become root, so nobody else should use this account.**
   If the host also runs virtual machines, add the group `kvm` in the same way. If a worker runs there
   already, stop it first.

   ```sh
   sudo useradd --create-home --user-group swarm
   sudo usermod --append --groups docker swarm
   sudo mkdir -p /var/lib/swarm-worker
   sudo chown -R swarm: /var/lib/swarm-worker
   ```

2. Build the worker with the first three commands of [Run the worker by hand](hosts.md#run-the-worker-by-hand), and put it where this user
   can read it:

   ```sh
   sudo install -D -t /usr/local/lib/swarm-worker target/release/swarm-worker target/sandbox/*
   ```

   From now on, run it as this user, also when you join:
   `sudo -u swarm /usr/local/lib/swarm-worker/swarm-worker run`. A service for it needs `User=swarm`.
3. Build the program for accounts, and install it with its files for systemd:

   ```sh
   ./crates/accounts/build
   sudo install -D -m 755 "target/sandbox/swarm-accounts-$(uname -m)" /usr/local/libexec/swarm-accounts
   sudo install -m 644 crates/accounts/systemd/* /etc/systemd/system/
   sudo sed -i "s/^SocketUser=.*/SocketUser=swarm/" /etc/systemd/system/swarm-accounts.socket
   ```

4. Write its settings. These allow 20 sandboxes, which can use 4 GB of memory and two processors together:

   ```sh
   sudo tee /etc/swarm-accounts.conf <<END
   worker = $(id -u swarm)
   folder = /var/lib/swarm-sandboxes
   most-accounts = 20
   all-memory = 4096
   all-processes = 4000
   all-processors = 200
   END
   ```

   For other limits, change the numbers here and in `/etc/systemd/system/swarm-sandboxes.slice`, which has to
   say the same. At most half of the computer's memory and processors is a careful choice. For more than 30
   sandboxes, also raise `MaxConnections` in `swarm-accounts.socket`, to at least 10 more than
   `most-accounts`.
5. If the computer gets its users from a directory service, such as LDAP, make sure that nobody there
   has a number from 70000 to 99999, also not for containers. The program can't see all of those.
6. Start it:

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl enable --now swarm-accounts.socket
   ```

The page of the host then has a part "Sandboxes directly on this host". It says what is missing, or lets
you turn this on after you read what it means. Then choose "Directly on the host" in the settings of a
machine there. People see that on the page of the machine and in OpenCode.

**To update** the program, build and install it again. Your settings stay:

```sh
./crates/accounts/build
sudo install -m 755 "target/sandbox/swarm-accounts-$(uname -m)" /usr/local/libexec/swarm-accounts
```

Sandboxes that run go on with the old one until they stop. To update the worker, stop it and do step 2
again. That ends what runs in these sandboxes, but their files stay.

**To stop this**, press "Turn off" on the page of the host. All of these sandboxes stop, nobody can start
them, and their files stay until their owners delete them. That also happens by itself if the host joins
again, if you restore the server from a backup, and if the server finds itself on the same computer
without anyone having accepted that. On the host itself, this ends everything at once, also without the
server:

```sh
sudo systemctl disable --now swarm-accounts.socket
sudo systemctl stop 'swarm-accounts@*.service'
```
