# OpenCode Swarm

Run coding agents on machines you control from one [OpenCode](https://opencode.ai/) client.

**Status: early development.** You can start the central server, invite
people, join hosts, choose who may use each machine, and work with agents in
sandboxes on them. Sandboxes are Docker containers, or virtual machines on Linux hosts.
You do all of that in the server's web pages. From OpenCode you can start agents on your
machines, talk to them, answer what they ask and read what they changed.

## How it would work

Riley works locally in OpenCode and sends a test run to a shared Linux
machine. Before launch, Riley reviews the task, repository, model, and
permissions. The remote agent runs in its own sandbox. Riley can check its
progress, review a diff, or answer a permission request from the same
terminal. Closing the laptop leaves the remote task running.

The first deployment should fit on one Linux machine. Administrators can
add machines over a VPN and decide who can use each machine or shared
model. Users keep their own accounts, credentials, and workspaces.

## Run the server

You need Docker with Compose. This builds the server, starts it with PostgreSQL
and waits until both are ready:

```sh
./deploy/start
```

The first time, it also prints a link for creating the administrator. The link
works once, for one hour. Open it on any device in the same network, such as your phone.

Browsers warn that they don't know the server's certificate, because the server made it
itself. Go on if this is your own network. Some browsers ask again from time to time.
Connections are encrypted, and `http://` addresses only lead to the `https://` one.

Run `./deploy/start` again when the computer has another address or name. To update the server,
see [Upgrade](#upgrade). Better, give it a fixed address in your router's
settings, so that hosts and people still find it. The computer's name with `.local`, such as
`https://home-server.local:8080`, also works on many networks.

### Sign in with passkeys

A passkey signs you in with your phone, computer, password manager or security key. You can use it
instead of a password: choose it when you open your link, or add it later under "How you sign in" in
the menu with your name.

Browsers only allow passkeys at `http://localhost`, or if the server has a domain and a certificate
that they trust. So they don't work at an address like `https://192.168.1.10:8080`. See "With a
domain" below. They belong to that name. If you change it, people sign in with their password,
or need a new link.

You can choose a new password on the same page. It signs out your other browsers, but not your
devices with OpenCode.

If someone loses their passkeys or forgets their password, an administrator creates a new link for
them under "People". If no administrator can sign in any more, run this where the server runs:

```sh
./deploy/sign-in-link alex
```

It prints a link that works once, for one hour. Whoever opens it chooses how `alex` signs in, and
everything that worked before ends.

### Sign in with a service that you already have

If people already have accounts at a sign-in service of yours, they can use those here too. The service
has to support OpenID Connect and be at an `https://` address. You can connect one. Passwords and
passkeys go on working, also while it is away.

1. Open "People", and press "Connect one" next to "Sign-in provider". The page shows the redirect
   address, which is your server's address with `/sign-in/provider` at the end.
2. At the service, create an application for the swarm, often called a client. It needs a client secret
   and exactly that redirect address. If it asks what the swarm may see, `openid` and `profile` are enough.
3. Back on the page, enter a name for the button, the service's address, the client ID and the client
   secret. The address is what the service calls its issuer. Nobody can see the secret here again.
4. If browsers warn about the service's certificate, paste that certificate too, or the one of the
   authority that made it. It only counts for this service. The page says so 30 days before it ends.

These three were tried from start to end:

- **Keycloak 26.8.4** works with just these steps.
- **Authentik 2026.11.1** also needs a "Signing Key" in the provider's settings, and may ask for the
  password twice. When someone confirms that it's them, it may ask for nothing if they signed in
  there in the last ten minutes.
- **Authelia 4.39.28** only tells the swarm the name of someone's account if its settings say so.
  Without that, people can't see whose account they are about to link. Add this to what you have there:

  ```yaml
  identity_providers:
    oidc:
      claims_policies:
        swarm:
          id_token: ['preferred_username', 'name']
      clients:
        - client_id: 'swarm'
          claims_policy: 'swarm'
  ```

  Authelia doesn't promise to keep this setting. If it goes away, only the name is missing again.

**Everyone links their own account.** Someone new opens the sign-in link that you send them, and
chooses the service there instead of a password. Whoever is here already presses "Link account" under
"How you sign in" in the menu with their name. Nobody is linked by a name or an email address, and an
account that nobody linked can't sign in.

**The service only says who someone is.** You still add people yourself, and their roles, groups and
machines are only decided here.

**If you remove someone at the service, remove them under "People" too.** They can't sign in through
the service any more, but until you do that:

- They stay signed in here, in their browsers and in OpenCode, and their agents go on.
- Their password and passkeys here still work.

One administrator always keeps a password or a passkey, so that someone can get in if the service
breaks. If `SWARM_URL` or the server's address changes, enter the new redirect address at the service.

### Settings

Put settings in `deploy/.env`, one per line, and run `./deploy/start` again:

| Setting | What it does |
| --- | --- |
| `SWARM_OPEN_TO=computer` | Only this computer can open the server, at `http://localhost:8080` |
| `SWARM_OPEN_TO=network` | Opens it to the network even if the computer has a public address |
| `SWARM_PORT=9000` | Uses another port |
| `SWARM_PREVIEW_PORT=30000` | The first of eight more ports, which show programs that run in sandboxes. Usually 28080 to 28087 |
| `SWARM_TIME_ZONE=Europe/Berlin` | When a day begins for usage. `./deploy/start` adds this computer's time zone the first time |
| `SWARM_URL=https://swarm.example` | The address people use, if you have a domain of your own |
| `SWARM_TLS_CERT=/path/to/cert.pem` | Your own certificate for that domain, with all certificates it needs |
| `SWARM_TLS_KEY=/path/to/key.pem` | The key of your certificate |
| `SWARM_PREVIEW_NAME=swarm-previews.example` | A second name, only for programs that run in sandboxes. See [Previews with a domain](#previews-with-a-domain) |
| `SWARM_PHONES=on` | Lets people use the swarm from OpenCode Mobile. See [OpenCode Mobile](#opencode-mobile) |
| `SWARM_PHONES_PORT=29088` | Another port for phones, if you have no domain. Usually 28088 |
| `SWARM_PHONES_MEMORY=4g` | How much memory that may use. Usually 2 GB, enough for six people at the same moment |
| `SWARM_BUILDER_MEMORY=6g` | How much memory trying another version of OpenCode may use, for some minutes. Usually 4 GB. Without that, it waits with about 40 MB |
| `SWARM_BACKUP_FOLDER=/path/to/folder` | Where `./deploy/backup` and `./deploy/upgrade` keep backups |
| `SWARM_BACKUPS_TO_KEEP=14` | How many backups stay there |
| `SWARM_PROJECT=second` | Another name in Docker, for a second server on this computer. It also needs its own copy of the source, port, ports for previews and image |
| `SWARM_IMAGE=second:local` | Another name for the server's image |

If the computer has a public address, `./deploy/start` says so and only this computer can
open the server until you choose. Docker's open ports can bypass the computer's firewall. A
rented server often has a public address that it can't see itself. Set `SWARM_OPEN_TO=computer`
there, unless everyone on the internet may reach the sign-in page.

**With a domain, browsers don't warn.** Set `SWARM_URL` and your certificate as above, and run
`./deploy/start` after each renewal. The server uses the new one within an hour. Or put an HTTPS
proxy on the same computer and set only `SWARM_URL`. The server then stays at
`http://localhost:8080` for the proxy, which has to pass on WebSockets, or hosts can't connect. If you change to a domain later, join hosts again with a
new code from their page, and connect OpenCode again. Passkeys only work at the address where people
added them.

If you run `swarm-server` without Compose, `swarm-server --help` lists its settings.

### Previews with a domain

People can open a web server that runs in their sandbox in the browser. Without a domain, that needs
no setup. With one, previews need **a second name under another domain**, because pages from a sandbox may be
hostile. Under the swarm's own domain, they could sign people out of the swarm.

1. Get the second name, and have it lead to the same address as the first.
   - **Use a domain for nothing else.** A preview gets the cookies that other pages set for the whole
     domain, such as a login for your home, and opening one can sign you out there.
   - **If you only have one domain,** a free name from a service for dynamic DNS is enough, such as
     `alex-previews.duckdns.org`. It doesn't matter that others have names there too. Names of one tailnet
     (`ts.net`), at `nip.io` or below one router's name aren't separate enough.
   - If you don't want a second name, leave it out. The swarm works, and people bring ports to their own computer
     with [`/swarm-ports` in OpenCode](#connect-opencode).
2. Get a certificate for the second name too. With certificate files, one certificate needs both names, such as with
   `certbot certonly -d swarm.example -d swarm-previews.example`.
3. Put this in `deploy/.env`, and run `./deploy/start`. It says so if a name isn't separate enough, and the server
   that runs goes on:

   ```sh
   SWARM_URL=https://swarm.example
   SWARM_PREVIEW_NAME=swarm-previews.example
   ```

4. Let the ports 28080 to 28087 through your firewall and VPN. `SWARM_PREVIEW_PORT` chooses eight others. From
   the internet, your router has to forward them too. Without that, previews only work at home or over the VPN.

With certificate files, that is all. A proxy also has to offer those ports, and send everything to the same
address as the swarm. These settings are complete, and our tests run them.

Caddy, which gets the certificates itself if the internet reaches it, or with a plugin for your DNS service:

```caddyfile
swarm.example,
swarm-previews.example:28080,
swarm-previews.example:28081,
swarm-previews.example:28082,
swarm-previews.example:28083,
swarm-previews.example:28084,
swarm-previews.example:28085,
swarm-previews.example:28086,
swarm-previews.example:28087 {
	reverse_proxy 127.0.0.1:8080
}
```

nginx, inside of `http`:

```nginx
map $http_upgrade $connection_upgrade {
  default upgrade;
  '' close;
}
server {
  listen 443 ssl;
  listen 28080-28087 ssl;
  server_name swarm.example swarm-previews.example;
  ssl_certificate /path/to/cert.pem;
  ssl_certificate_key /path/to/key.pem;
  client_max_body_size 0;
  proxy_http_version 1.1;
  proxy_buffering off;
  proxy_read_timeout 1h;
  # With the port. $host would leave it out, and the server couldn't tell previews apart.
  proxy_set_header Host $http_host;
  proxy_set_header Upgrade $http_upgrade;
  proxy_set_header Connection $connection_upgrade;
  location / {
    proxy_pass http://127.0.0.1:8080;
  }
}
```

Traefik needs an entry point for 443 and one for each of the eight ports, and one router for all of them with the rule
``Host(`swarm.example`) || Host(`swarm-previews.example`)``. Its service is `http://127.0.0.1:8080`. It passes on the
host and WebSockets by itself, which we tried once. Our tests don't run it.

Any other proxy has to pass on the `Host` header unchanged with its port, and WebSockets. It must not ask people
to sign in for previews, because programs in sandboxes could get that login. **Cloudflare's proxy and Tailscale Funnel don't work
for previews**, because they don't offer these ports. If one of them is in front of the swarm, have the second name lead
to your computer directly.

### OpenCode Mobile

People can see their remote sessions on their phone, go on with them, answer agents and start new ones, while
their own computers are off. It is off until you turn it on.

1. Put this in `deploy/.env`, and run `./deploy/start`:

   ```sh
   SWARM_PHONES=on
   ```

2. Everyone adds their own phone under "Where you're signed in" in the menu with their name, with **Add a phone**.

**Without a domain, each phone needs a certificate first**, because the app only connects to servers that the phone
trusts. The page shows each step, and you do them once:

1. Scan the first QR code with the phone's camera, and tap "Get the certificate".
2. Install it. On an iPhone, that is Settings > Profile Downloaded > Install.
3. **On an iPhone, turn it on too.** Go to Settings > General > About > Certificate Trust Settings, and turn on the
   switch next to "OpenCode Swarm for phones". Installing alone isn't enough.

The certificate only vouches for the addresses of your server, and the server deleted the key that made it. So nobody
can use it to look into your other connections. It works for ten years. If the server's address changes, run
`./deploy/start`, install the new certificate and add the phone again. The page tells you. In most routers you can give
the server a fixed address, which avoids this. To remove the certificate from an iPhone, go to Settings > General > VPN &
Device Management.

Phones use port 28088 for this, next to the usual one. A firewall on the server has to let it through.
If something else has it, put another in `deploy/.env`, such as `SWARM_PHONES_PORT=29088`, and add the phones again.

We tried these steps on one iPhone. We haven't tried them on Android yet, where they should work too.

**Phones can also connect without any encryption**, if an administrator turns on "Allow phones without encryption" under
"People". Nobody installs a certificate then, but anyone in the same network can read everything that these phones send
and get, and use the swarm as their owners. In another network, such a phone may even send its sign-in to a stranger's
device that has the same address there. Only do this in a network where you trust everyone, and use the certificate for
phones that leave the house.

- It only works at addresses of private networks, including VPNs such as Tailscale. With Docker Desktop, the server may
  not see where a phone really is, so there it only checks its own address.
- These phones get no notifications.
- Turning it off signs all of them out at once. Phones with the certificate stay signed in.

**With a domain** and a certificate that phones trust by themselves, such as from Let's Encrypt, nobody installs
anything. Set it up as in [Settings](#settings), with certificate files or a proxy. Phones have to reach that address,
over your network, a VPN or the internet.

This starts one more container, `phones`. It has a stock OpenCode for each person who uses their phone right now, and
no network. The first time, building it takes a few minutes. If it doesn't start, everything else works as before, and
`./deploy/start` says so. It keeps nothing that the server doesn't have, so backups leave it out.

**A proxy** needs nothing more than for the swarm itself. The settings under
[Previews with a domain](#previews-with-a-domain) work for phones too, and our tests run that. Without previews, leave
out the second name and its ports. With others, make sure that the proxy

- passes on the `Authorization` header, and doesn't ask people to sign in to the proxy itself, because the app can't,
- passes on answers as they arrive, without collecting them first. In nginx, that is `proxy_buffering off`.

**Notifications** say on a phone when an agent asks something or is done, also while the app is closed.

- **On an iPhone**, everyone turns them on themselves, in the app under the gear, **Notifications**, **Allow
  Notifications**. It then hears of prompts that were sent from it, and of sessions with **Always Notify**.
- **On Android**, the app asks for them with the first prompt. If its person allows them, it hears of **all** their
  sessions. In the app's settings under **Notifications**, they can choose **Only When It Needs Me** or turn them off,
  and they can mute single sessions. We haven't tried this on a real Android phone yet.

They go through a service of the app's maker, because only that reaches a closed app. The server has to reach
`opencode-notify-relay.anomalyco.workers.dev` for that. The service can't read them, but it sees which phone gets one,
when, and your server's internet address. With an Android phone, that is each time that any agent of its person asks
something or is done, so it shows roughly when they work. If you don't want that, an administrator turns them off for
everyone under **People**. An iPhone then says that a plugin isn't installed, and offers to install it. Ignore that,
because it would only start an agent that can't help. An Android phone says that the server doesn't support notifications.

If more people use their phones at the same moment than there is room for, the others wait, and their page says why.
Give it more memory with `SWARM_PHONES_MEMORY`.

`SWARM_PHONES=off` and `./deploy/start` remove the container with all it has. Phones that people added stay listed
until they sign them out, and work again if you turn it back on within 30 days.

### Back up

This makes a backup while the server runs, best on another disk or computer:

```sh
./deploy/backup /path/to/folder
```

It checks each backup and keeps the newest 14. One is a single file with people, hosts, access,
conversations, AI accounts and `deploy/.env`. **Keep it as safe as the server.** Only the AI keys,
the files of prompts that still wait and the key of the server's certificate are encrypted.
Everyone's conversations and hashes of their passwords aren't. While it works, it needs about twice
the space of the finished file.

**The encryption key isn't in there, and you need it to restore.** Show it once, and keep it
apart from the backups, such as in a password manager. It never changes:

```sh
./deploy/backup --show-key
```

The server also seals each backup with that key. Without the key, nobody can change a backup
unnoticed, for example to add an administrator.

Files in sandboxes aren't in a backup either, and neither are people's logins for Claude and ChatGPT.
They are on the hosts. A certificate of your own isn't in there either.

To make one every night, put the folder in `deploy/.env` as `SWARM_BACKUP_FOLDER`, and add this
line with `crontab -e`. Use a user who may run Docker:

```
30 3 * * * /path/to/oc-swarm/deploy/backup > "$HOME/swarm-backup.log" 2>&1
```

Look at the folder now and then. If a backup fails, the older ones stay, and the log says why.

### Restore

On a new computer, get the source, and copy the backup there. If something failed on this
computer, and its server still has people, add `--replace`. It then makes a backup of that server
first.

1. Turn the old server off, if it still runs somewhere. Both have the same certificate, so hosts
   would go back and forth between them, and stop and start work each time.
2. Run this, and paste the encryption key when it asks:

   ```sh
   ./deploy/restore /path/to/file.backup
   ```

3. If the server has another address now, run this on each host. It only accepts your own server:

   ```sh
   sudo ./target/release/swarm-worker move https://the-new-address:8080
   ```

4. Sign in as an administrator. What was removed after the backup is back, such as people,
   administrators, hosts, access and AI keys, and so are passwords that changed, passkeys that
   people removed, and accounts at your sign-in provider that they unlinked. Look through "People"
   first, and remove whoever shouldn't be there or be an administrator any more. Then look under
   "Hosts" how the sandboxes of each machine connect, because one may have the
   [normal network](#choose-how-sandboxes-connect) again although you took it away. Each host's page
   also shows which [model servers it reaches](#share-models-that-run-on-a-host), and an address that
   you removed is back too.
5. Whoever changed their password, removed a passkey or unlinked an account since the backup should get
   a new sign-in link, under "People". The old ones work until they use it, and the link already works
   while the server is closed.
6. Press "Open the server".

Passkeys only work if the server still has the same name. Otherwise, people sign in with their
password or need a new link. If you can't sign in yourself, run `./deploy/sign-in-link <username>`.

If you connected a sign-in provider, its settings are the old ones again too, such as its client
secret. If the server has another address now, the provider has to know the new one.

The server is closed until then. Only administrators can sign in, nothing runs, and hosts delete
nothing. So if it was the wrong backup, you can still restore another one with `--replace`. Once the
server is open, everyone signs in again, and connects OpenCode again. Whoever connected GitHub also
signs in there again, on the page "Git connections". Stopped sandboxes and agents wait until someone
starts them.

Logins for Claude and ChatGPT keep working, also if they are newer than the backup. The page "AI
connections" says if someone has to sign in again. Accounts that people added after the backup are
gone, and their logins end by themselves once the server is open and the host is connected. People
add those accounts again.

Sandboxes that are newer than the backup stay on their hosts. Once a host is connected, people find
theirs again, stopped and with the name "From before the restore". The page of the host says if it
has some without an owner, for example of someone who was invited after the backup.

Sessions that are newer than the backup come back too, with their history. They are stopped, and go on
with their owner's next prompt. The page "Sessions" says if some may still be missing because a host is
offline or its worker is too old. Someone may find a session again that they had deleted, if its host
was offline then or if it is in the backup. They can delete it again.

The server doesn't know hosts that joined after the backup. They stop their work, and have to join
again as new hosts. Add them under "Hosts" and run what their pages say. Their earlier sandboxes stay
there, stopped, but the server can't show them or give them back. The host's earlier ID is in
`/var/lib/swarm-worker/settings.json`, under `earlier_host_ids`. With it, you can find the containers
and copy what people still need:

```sh
sudo docker ps --all --filter label=swarm.host=the-earlier-id
sudo docker cp the-name:/workspace ./copy
```

The disks of virtual machines are in `/var/lib/swarm-worker/qemu/sandboxes/the-earlier-id`. Nothing
deletes any of this by itself. Once nobody needs it, use `sudo docker rm` and delete that folder.

If something ends this, such as a power cut, run the same command again.

If you lost the encryption key, `./deploy/restore --without-key /path/to/file.backup` brings back
everything else. People enter their AI keys again, you enter the client secret of your sign-in
provider, and every host has to join again. The settings in the backup aren't used, and are in
`deploy/.env.from-backup`.

**Only do this if nobody else could write to the place where the backup was kept.** Without the key,
nothing can tell whether it was changed. A changed backup can add an administrator, and loading it
can also run programs in the database's container, which has the data of the server that is there
now. In a terminal, `restore` asks you to confirm this. Elsewhere, `--without-key` is your answer.

### If you lose the encryption key

A running server goes on until it restarts, and won't start with another key. This deletes all
saved AI and Git connections, the keys of model servers and the sign-in provider's client secret, and
drops prompts that still wait with files, so that it can use a new one. People then enter their keys
again and connect Git again. Nothing else is lost:

```sh
docker compose -p oc-swarm -f deploy/compose.yaml run --rm server --replace-encryption-key
```

Hosts and OpenCode recognize the server by `deploy/secrets/certificate-key`. Whoever has it can
pretend to be your server. Backups have it, encrypted with the encryption key. If it is lost, they
all have to join or connect again.

### Upgrade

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

Update your hosts afterward, in the same way as you installed them. Update OpenCode's plugin too.

The server comes with a version of OpenCode for agents. Hosts fetch it by themselves and try it out,
and **Hosts > OpenCode** says how far each one is. Agents run it once you choose **Update all hosts**
there. They finish what they do first, and conversations stay. New prompts can wait for up to 10 minutes.
If something doesn't work with the new version, **Go back** on the same page brings back the one from
before, also with all conversations. If it failed on a host, **Try again** is next to that host.

OpenCode often has a new release before the swarm comes with it. You can try one under **Newer versions** on
the same page. The server then downloads about 100 MB from `registry.npmjs.org`, builds it and checks
it, which takes some minutes. A version that fails reaches no host. If only Claude or ChatGPT plans don't
work with it, the page says so, and you decide. Use it on one host first, and go back with one click if
you don't like it. The page says **Not tested** wherever a host has such a version. After an update of the
swarm, that host keeps it but misses the swarm's latest fixes, and the page offers to build it again.
The server only looks for new releases when you press the button, or once a day if you turn that on.

Whoever takes over your server could give your hosts a program of their own this way, and with it
read people's logins to Claude and ChatGPT there. If you don't want that on a host, start its worker
with `SWARM_ONLY_OWN_AGENT=1`. It then takes no programs from the server, and you always update it by
hand.

## Add a host

A host is a computer that will run agents. It can be the one running the server.
Add it under **Hosts** in the server's web pages and create a code. Then build the
worker on that computer, which needs Rust with `rustup` and Node 24 or newer, and
join:

```sh
./crates/helper/build
(cd agent && npm ci && npm run build)
cargo build --release -p swarm-worker
sudo ./target/release/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
sudo ./target/release/swarm-worker run
```

The page shows the whole `join` command for your server. It asks for the code. The fingerprint
says how to recognize the server, and the host never connects to another one. `run` keeps the
host connected and opens no ports. If you use a certificate from your own authority, add
`--ca-file` to `join` instead.

To keep the worker running, have a service manager start it with the computer, and again
whenever it ends, for whatever reason. For systemd, that is `Restart=always`. Also have it end
before Docker does, such as with `After=docker.service`, and give it at least a minute for that. People's
logins to ChatGPT are then saved, even if one is just being renewed. Containers go on
without a worker, so nobody can stop them from the server's pages until one is back. Those with
the normal network stop by themselves after the host's outage limit. For a Mac, there is
[a file for that](#use-a-mac).

The host also needs Docker for running sandboxes, and an image with the tools that agents
use. This makes one on the host with Git and GitHub's `gh`. Add what your projects need:

```sh
docker build --pull -t swarm-tools - <<'END'
FROM buildpack-deps:stable-scm
ADD --chmod=644 https://cli.github.com/packages/githubcli-archive-keyring.gpg /etc/apt/keyrings/github.gpg
RUN echo "deb [signed-by=/etc/apt/keyrings/github.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github.list && apt-get update && apt-get install -y gh
END
```

`gh` comes from GitHub's own packages, because the one in Debian stable is too old for GitHub.
Run this again to update the tools. Sandboxes keep the image they started with until someone
resets them.

Add a machine to the host, choose who can use it and how its sandboxes connect, and set up its
sandboxes with the image `swarm-tools`. Any other image works too, such as `debian:stable`, but
sessions can only start from a repository if it has Git and `ca-certificates`.

People can then set up a sandbox of their own on it. Each one has none of the host's files.

### Use a Mac

A Mac with Docker can be a host too. Its sandboxes are Linux containers, as on any other host. **They
can't use Xcode, so agents can't build iPhone apps there yet.** [Virtual machines](#use-virtual-machines)
and sandboxes [directly on the host](#run-sandboxes-directly-on-a-host) also need a Linux host.

Some of our tests run with Docker Desktop on a Mac with an Intel processor. **Nobody has tried a Mac with
Apple silicon yet, or the service below on any Mac.**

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
anything else. Do all of this as that user, in the folder of this project. `sudo` needs an administrator:

1. Build the worker with the first three commands of [Add a host](#add-a-host), and install it:

   ```sh
   sudo mkdir -p /usr/local/lib/swarm-worker /var/lib/swarm-worker
   sudo install target/release/swarm-worker target/sandbox/* /usr/local/lib/swarm-worker
   sudo chown -R "$(whoami)" /var/lib/swarm-worker
   ```

2. Join with the command from the host's page, but **without `sudo`** and with the installed worker. Do the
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
   `/Library/Logs/swarm-worker.log`, which only you can read.

Then go on with the image `swarm-tools` in [Add a host](#add-a-host).

**To update** the worker, build it again, and run this. It saves people's logins, ends, and the new one
starts by itself. Containers go on meanwhile. Agents that are at work stop, and wait for their owner's next
prompt:

```sh
sudo install target/release/swarm-worker target/sandbox/* /usr/local/lib/swarm-worker
sudo launchctl kill SIGTERM system/swarm-worker
```

**To stop** it until the Mac starts again, run `sudo launchctl bootout system/swarm-worker`. The last command
of step 3 starts it earlier. The log only grows, so delete it now and then while the worker is stopped.

**To remove** the host, first press "Remove" on its page while the worker runs, because it then deletes its
sandboxes. Once `docker ps --all --filter label=swarm.host` shows none any more:

```sh
sudo launchctl bootout system/swarm-worker
sudo rm -r /Library/LaunchDaemons/swarm-worker.plist /Library/Logs/swarm-worker.log \
  /usr/local/lib/swarm-worker /var/lib/swarm-worker
```

### Choose how sandboxes connect

Nothing can run on a new machine until you choose this on its settings page:

- **Normal network:** most things work without extra settings, such as Git over SSH, databases
  and package managers. Project code can then also reach other devices at home, such as your
  router and network drives, and services on the host. Choose this only for people and projects
  you trust.
- **Through the proxy:** only to sites you approve or the public internet, never to your home
  network or the host. The list starts with common Git hosts and package registries. Most
  tools connect without extra settings.

Containers and virtual machines are kept apart from each other either way, and so are the containers
that hold people's logins. Sandboxes [directly on the host](#run-sandboxes-directly-on-a-host) aren't:
they can connect to every container there that has a network, also to ports that it doesn't publish.

You can switch at any time, and files stay. Switching to the proxy restarts
running sandboxes at once. Switching to the normal network waits until each is stopped and
started.

Some things to know about the proxy:

- A site on the list without a port means 80 and 443. Others need theirs, such as
  `db.example.com:5432`.
- Git over SSH needs port 22. New machines allow it for the Git hosts on their list. On a machine
  from before, add `github.com:22` to the approved destinations.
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
- A host whose worker is from before this network can't have it until you update the worker. If you
  go back to such a worker, sandboxes with the normal network stay stopped until you update it again.
- Images for virtual machines from an older version only work with the proxy. Run
  `swarm-worker prepare-image` once more.

Everything in a sandbox runs as the user with the number 1000. If the image has no name for it, it
is called `agent`. Otherwise its name stays, but its home folder becomes `/home/agent`, which is
also what `HOME` says. Programs that ask for the user's home, such as `ssh`, then no longer find
what the image keeps in the old one, such as `.ssh`. Put that in `/home/agent` in your image.

### Unused sandboxes sleep

A personal sandbox that nobody used for 30 minutes stops by itself, so that its place is free. Its
files stay, and the next prompt wakes it up. So do looking at its files, running a command and
opening a terminal. Sleeping ends programs in it, such as a development server. Whoever needs one
for longer chooses "Keep running" on the page of the sandbox, for up to 8 hours. An open preview or
port keeps it awake for that long too. You can change both times on the page of the host. Before
this version, sandboxes ran until someone stopped them.

### Use virtual machines

On a Linux host, sandboxes can also be small virtual machines. Each has its own Linux,
which keeps project code further away from the host than a container does. The host's
processor has to support virtualization, which some computers have turned off in their
firmware settings. On Debian and Ubuntu, install QEMU and make an image:

```sh
sudo apt install qemu-system-x86 qemu-utils e2fsprogs
sudo ./target/release/swarm-worker prepare-image
```

On an ARM computer, install `qemu-system-arm` instead of `qemu-system-x86`. The second
command downloads Alpine Linux, checks it, and makes an image of about 30 MB. Then choose
QEMU and the image on the machine's settings page. If something is missing, the page says
what to do.

You can run the worker without root if its user is in the `kvm` group. Use the same
user for every command.

When the worker ends, its virtual machines first save their files, and it waits for them.
That takes a moment, or up to ten minutes with a slow disk. If a service manager runs the
worker, let it wait that long. For systemd, that is `TimeoutStopSec=11min`.

If project code broke out of a virtual machine and took over QEMU, the worker still keeps it
away from the host's network, from Docker and from other programs. To keep it away from files too,
the host needs Linux 5.13 or newer with Landlock, or has to allow user namespaces. Most do.
If yours has neither, the machine's settings page says so.

Alpine has few tools, and no Git, which agents need to start from a repository. To use
your own, make an image from a container. This one has the tools from
[Add a host](#add-a-host). Settings from its Dockerfile, such as `ENV`, aren't included:

```sh
docker create --name tools swarm-tools
docker export tools | gzip > tools.tar.gz
docker rm tools
sudo ./target/release/swarm-worker prepare-image --name tools --files tools.tar.gz
```

Agents still need Docker on the host, because they run in a container of their own. Without
it, the machine's page says so, and nobody can start a session there. The
commands and files of their sessions stay in the virtual machine. When the worker
restarts, so do its virtual machines. Their files stay.

### Run sandboxes directly on a host

On a Linux host, sandboxes can also run without a container or virtual machine, each in an account of
its own on that computer. **This keeps the least apart, so only use it for people and projects you
trust.** It is off until an administrator turns it on for the host:

- All of them share the host's Linux. A mistake in it can let project code out, to other people's
  sandboxes and everything else on that computer.
- Every program on that computer can connect to what an agent starts on `localhost`. It can also take
  the port first, and then answer instead.
- They always have the [normal network](#choose-how-sandboxes-connect), never the proxy. They also reach
  services that only listen on that computer's `127.0.0.1`, and every container there that has a network,
  also ports that it doesn't publish.
- They have no address for [shared models](#use-shared-models-in-a-sandbox) yet.

Better don't use it on the computer of the swarm's own server. Whoever breaks out there is next to the
data of everyone. The page asks where the server runs, because the server can't always find that out,
such as in a virtual machine.

Only root can make accounts, and the worker shouldn't be root for this. So you install a small program
that does it for the worker, once, by hand. [Its own page](crates/accounts/README.md) says what it can do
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

2. Build the worker with the first three commands of [Add a host](#add-a-host), and put it where this user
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

## Share models

If you run vLLM, Ollama, llama.cpp or another model server yourself, others in the swarm can use its
models. They never see its address or key. The swarm doesn't install it, or download models.

1. Open **Shared models** and press **Add model server**. Enter its address, such as
   `http://192.168.1.30:11434`, its key if it has one, and how many requests it handles at once. With
   `http`, everyone's prompts and the key travel unencrypted through your network. A public address
   needs `https`.
2. The page lists the server's models. Press **Publish** next to one, or **Enter by hand** if it isn't
   there. Check what the page couldn't find out: the protocol, the context and whether the model can
   use tools. Agents can't work without tools, and need a context of about 64,000 tokens for coding.
3. Choose **Everyone**, or **Only you for now** and then add people and groups on the model's page.
   Until you publish a model, nobody else sees it.

People then find it in [OpenCode](#connect-opencode), for [agents](#work-with-an-agent-1) on every
machine, and in [programs in their sandbox](#use-shared-models-in-a-sandbox). If you hide or remove a
model, or take someone's access away, answers that are still being written end at once.

If the model runs in Ollama, set `OLLAMA_CONTEXT_LENGTH` there to at least the context that you enter.
With Anthropic Messages, which Claude Code needs, and with OpenAI Chat Completions, Ollama cuts off
longer prompts without saying so. For OpenCode, choose Ollama's own API.

At a busy model server, people take turns, however much each of them asks. If you still want to hold
someone back, press **Add limit** on the model's page, and enter how many requests they can have at
once or per minute. What goes over that waits, while everyone else goes ahead. Nobody has a limit
at first.

Administrators can add model servers. To let someone else do it, open them under **People** and press
**Allow** next to "Model servers". They can then point the swarm at addresses in your private
network, so only choose people you trust with that.

### Share models that run on a host

Ollama and others often only listen on their own computer. If that is one of your hosts, you don't have
to open a port. On the host's page, under "Model servers that this host reaches", add its address,
such as `127.0.0.1:11434`. Then add the model server under "Shared models", and choose the host under
"Reached from".

Everyone who may add model servers can use the addresses in this list, but only to ask models and
list them. Adding or removing one shows in the audit log. If you remove an address, nobody can use
the models there any more.

If a model server listens in your network, choose the swarm server there instead. That also works
while your hosts are offline.

## Work with an agent

Add an AI connection with your own API key, from the menu under your name. Then start
a session: choose a machine, the connection, a model and what the agent should do. You can
close the browser while it works.

### Your sandbox on a machine

**Set up your machines** on the first page lists every machine that you may use. Choose one or more
and start them together. If one is offline or fails, the others go on, and you can try it again
later. You get a sandbox on each that stays, and only do that once. The page then shows what is
done and what is left on each machine, such as signing in to your Claude plan. Your ChatGPT
accounts are there too, but you sign in to those from OpenCode. You can leave the page and come
back, also on your phone.

It also shows whether your npm and `gh` logins in the sandbox still work, and lets you sign in there.
If it can't tell, it says so, and the login may still work. For any other tool, open a terminal.

All your sessions on the machine can work in the sandbox, each in a folder of its own with its own
copy of the code. Tools that you install and sign-ins such as `gh` are then there for every session.

**The folders only keep work apart. They don't protect it.** Code that one session runs can read
and change the files of your other sessions there, and use everything you signed in to. For code
that you don't trust, choose **A new sandbox** when you start the session. Nobody else can use
your sandboxes.

**Remove** on that page deletes your sandbox, after it shows what goes with it. If no other machine
that you set up needs your Claude logins there, it also offers to sign you out.
If you added more sandboxes on that machine, **Delete** is next to each instead, and the last one
is removed like this.

**Reset** replaces your sandbox with a new, empty one. The page first lists the sessions that
work in it and what they haven't committed or pushed. It doesn't list files that Git ignores,
such as `.env`, but those go too, with your sign-ins, installed tools and settings there. You
can still read those sessions, but they can't go on. To use a changed image or size of the
machine, reset your sandbox.

### Files

**Files** on the page of a sandbox or a session shows what is in it. You can read text and look
at pictures there, download files and folders, and upload files of up to 1 GB. A folder arrives
as one zip file. If the connection breaks during an upload, **Try again** sends the same file.
To change, move or delete files, ask the agent or run a command.

Hidden files can contain saved logins, such as the one of `gh` in your sandbox. The page only
shows them if you ask, and leaves them out of a folder's download unless you include them. Take
care where you keep such a download.

### Use shared models in a sandbox

Sandboxes that run [directly on a host](#run-sandboxes-directly-on-a-host) don't have this yet. Agents
there can use shared models like everywhere else.

Programs in your sandbox can use the shared models that you may use, without a key.
`SWARM_MODELS_URL` has their address, which only works inside the sandbox:

```sh
curl $SWARM_MODELS_URL/v1/models
```

Most programs want `$SWARM_MODELS_URL/v1` as the address of an OpenAI-compatible service, and any
text as its key. Claude Code wants the address in `ANTHROPIC_BASE_URL`, any text in
`ANTHROPIC_API_KEY`, and the name of the model in both `ANTHROPIC_MODEL` and
`ANTHROPIC_DEFAULT_HAIKU_MODEL`.

Each model only works with the one protocol that whoever shared it chose. `/v1/models` lists those
that speak a protocol of OpenAI or Anthropic, and `/api/tags` those with Ollama's own API. If a request
uses the wrong one, the error names the right one. What programs ask counts as yours when people
take turns.

### Work with an agent

To work on existing code, enter the address of a Git repository, and a branch if
you don't want its usual one. The sandbox clones it before the agent starts, so the
machine's image needs Git and `ca-certificates`. The one from [Add a host](#add-a-host) has
both, and `debian:stable` has neither. If the machine uses the proxy, the Git host also has to
be among its approved sites. If cloning fails, the session's page says why and lets you try
again.

The clone has the last 50 commits. An agent that needs more can run
`git fetch --unshallow`. Submodules and files in Git LFS aren't downloaded.

Agents follow the repository's `AGENTS.md`, and can use the skills in its `.agents/skills`
and `.opencode/skills` folders. They ignore its `opencode.json`, and the agents, commands,
plugins and MCP servers in `.opencode`, because those could run programs or change what an
agent is allowed to do.

An agent reads and changes files in its session's folder by itself. In your sandbox, it asks
before it uses other files, and it always asks before it runs a command. You see exactly what would run, and can allow it once, allow it and similar
commands for the rest of the session, or refuse. Give a reason when you refuse, and the
agent tries something else. Without one, it stops. It waits for you however long that
takes.

Send another prompt while the agent works to correct it. It reads that before its next
step. **Stop** ends what it does, with every command it started. **Show changes** compares
the session's files with how they were when it started.

**Add files** sends files along with a prompt, such as a screenshot or a log. You can also drop
them anywhere on the page or paste them. A prompt can have up to 10 files with 20 MB together.
The agent finds them in the `.swarm-files` folder of its session, which Git and **Show changes**
leave out. The AI also sees PNG, JPEG, GIF and WebP pictures, if its model can. The conversation
says whether it did. On an iPhone, choose **Pictures** for photos, because **Any files** gives the
agent a format that the AI can't see. Larger files go through **Files**. The server keeps files
encrypted until the agent has them, and then deletes them.

If an agent is interrupted, its session says why and waits for you. That happens when its
machine restarts or loses contact with the server for too long, when you lose access to the
machine, or when you disconnect its AI connection. Nothing goes on or runs again by itself.
Send a prompt to continue.

If someone in the swarm shares models with you, choose "Shared local models" as the AI connection,
and then a model. You need no key, and everyone has this connection. It only has models that can use
tools. The agent's requests go through the swarm to that model, and so do the files that it reads
and the output of its commands. Whoever runs the swarm's server or the model's server could
technically read all of that. If others use the model too, the agent waits for its turn, and the
session shows its place in line. If there is room and only your own limit for this model holds it
back, the session says that instead. Its subagents use the same model.

If the model can't be reached, or nobody shares it with you any more, the session says so and keeps its
work. Send a prompt to try again, or choose another model. The agent never does that for you. If a
machine's host is too old for shared models, the page and OpenCode say that an administrator has to update it.

You can use your own Claude plan, such as Pro or Max, instead of an API key, on every machine
that you may use. Nobody has to allow that. Open **AI connections**, then **Sign in to Claude**.
Claude Code itself asks you there, also on a phone: you open its link, approve, and paste the code
that you get. You can leave the page and come back, and have 15 minutes each time. Before you sign
in, know that:

- The plan has to be your own, and only you may use it
- Everything that an agent reads for its work goes to Anthropic
- You sign in once for each host. Your login stays in your own container there

If you have several plans, such as a private one and one from work, sign in to each, also on the
same host. You name them, and choose one for each session.

The first time someone does this on a host, it downloads Claude Code from Anthropic. That takes
about 260 MB on the host's disk, and as much again for each person who uses a plan there. Claude
Code isn't part of this project.

If a Claude plan reaches its limit or its login ends, the session says so and waits. It never goes
on with another connection, or one that costs more, unless you choose that. At a limit, you can
choose an API key or a ChatGPT plan, but no other Claude plan. **AI connections** shows where you are
signed in, and lets you sign out. This stops your agents that use the plan there, and deletes its
login with everything that Claude Code kept. Your other plans stay signed in.

You can use your own ChatGPT plan too, on every machine that you may use. Run `/swarm-chatgpt` in
[OpenCode](#connect-opencode) to sign in. Nobody has tried this with a real plan yet, only with a
stand-in for OpenAI. Before you sign in, know that:

- The account has to be your own, and only you may use it
- OpenAI's [terms](https://openai.com/policies/sign-in-with-chatgpt-terms) only allow this on your
  own computer or "a remote runtime only that user controls". Whoever has root on the machine's
  host could read your login. Nobody asked OpenAI whether a host that someone else runs is
  allowed, so decide for yourself
- OpenAI forbids "Creating multiple accounts, splitting usage, rotating accounts, or otherwise
  bypassing usage limits". You can add several accounts that you have anyway, but don't use one to
  get around the limit of another
- Everything that an agent reads for its work goes to OpenAI
- You sign in once for each host. Your login stays in your own container there

At a limit, the session says so and waits. OpenAI doesn't say until when, so send your prompt again
later. **AI connections** shows your accounts, and lets you rename them and sign out. That stops
your agents that use the account, ends the login at OpenAI and deletes it on the host. If OpenAI
doesn't confirm it, the page says where to end the login in ChatGPT.

Disconnecting an AI connection stops every agent that uses it. In each of those sessions you
can choose another connection and a model, and the conversation goes on in the same sandbox.
The new service then gets the whole conversation. If a machine is offline at that moment, an
agent there may use the key until the machine is back or stops by itself. The page tells you,
so that you can revoke the key at the service.

If no agent could begin with a prompt for a day, for example because its host was offline, the
prompt is taken back, and the session tells you to send it again.

You can read your sessions while their host is offline. The page says so, and whether the
agent may have done more than you see. The rest appears once the host is back. Nobody else
can open your sessions, not even an administrator.

**Delete** on a session's page removes the conversation and its files: only its folder in your
sandbox, or the whole sandbox if it had its own. If the host is offline, its own copy goes as
soon as it is back. Copies in backups stay until
you delete those.

The server takes your saved AI keys out of everything agents say and do before it keeps or
shows that, including titles and prompts that an agent has read. It can't recognize a key
that is written differently, such as in Base64 or split over several messages, one with
fewer than 8 characters, or one that you disconnected before. Your key can also be in files
in the sandbox if you put it there. If an agent wants to use one of your shared tools, or write to
another agent, with a key in it, that doesn't happen, and the agent hears why.

Some services that you run yourself take any key, or none. Turn on **It needs no key** when you add
one. If you enter an ordinary word instead, such as "password", you see "[key removed]" wherever an
agent writes that word. To change that later, choose **It needs no key** in the connection's menu.
If it was a real key, revoke it at the service first, because the server then stops removing it.

Your agents run apart from their sandboxes, in a container on the host that can only
reach the AI services you chose. It holds your key in memory while you use it, and stops
15 minutes after your last session went quiet.

### Private repositories at GitHub

Open **Git connections** in the menu under your name and connect GitHub once. **Set up your
machines** also leads there and back, and has a switch for each machine. `git` and `gh` then
work in all your personal sandboxes, also in later ones, if the machine's image has them. The
one from [Add a host](#add-a-host) does. GitHub leads you through three pages, where you create
an app that belongs only to you, allow it to act for you, and choose the repositories that it
may use. This also works if GitHub can't reach your server.

**Any code in a sandbox that has the connection can read and change all of these
repositories, and open, approve and merge pull requests there.** You can turn it off for each
sandbox, and a new sandbox for a single session only gets it if you say so. A session can still
start from a private repository there. The sandbox can then read that repository while it copies
it, and nothing else.

On a machine that uses the proxy, `gh` also needs `api.github.com` among the approved sites. New
machines have it, and so do older ones whose list nobody changed. If yours doesn't, `gh` and the
sandbox's page say so.

Pull requests in other people's projects don't work with the connection. Sign in to `gh` for those,
under **Set up your machines**. That login reaches everything that your account does. If you let `gh`
set up `git` too, `git` in that sandbox uses it instead of the connection. When you disconnect, the login ends at GitHub too, and the page shows where
to delete the app.

## Connect OpenCode

You need OpenCode on macOS or Linux, tested with version 2.6.7, and a copy of this
repository.
Nothing has to be built. Add the full path of its `plugin` folder to
`~/.config/opencode/opencode.json`, next to any plugins you already have:

```json
{
  "plugins": ["/path/to/oc-swarm/plugin"]
}
```

If you used the plugin before, its line was in `cli.json` in the same folder. Move it, because only
part of the plugin works there. The plugin says so once.

Run `opencode` as usual, then `/swarm`. Enter the server's address. If the server made its own
certificate, OpenCode shows a fingerprint. Compare it with the one that `./deploy/start` printed,
or the one on the server's page in a browser where you're signed in, and type `yes` if they're
the same. From then on, OpenCode sends nothing to any other server at that address.

Then open the page it shows in your browser and type in the code. `/swarm` now lists your machines and your remote
sessions, first those that need you. Type to search. `/swarm-list` shows your remote sessions as well, but stays open beside
your chat and updates by itself.

Choose a machine to start a session there, then an AI connection and a model. If you have several sandboxes on a machine,
each has a line of its own. Before anything starts, OpenCode shows which repository and branch the agent begins with, what it
won't get from your computer, such as changes you haven't pushed, or why it begins with an empty folder. Press Enter to
start, or choose **Change** for another repository or branch. Nothing about your repository leaves your computer before your
first prompt. Or choose a session to go on with it. Either opens as a normal session of OpenCode in a tab of its own, with everything
that happened so far. Type what the agent should do. Its reply and the tools it uses appear as they happen, and
Esc twice stops it. When it needs your answer, a question shows exactly what it wants to do. Allow it once, for the
session, or refuse and say why. Your local sessions stay as they are, and `/new` starts another one.

To send a file, drop it on the prompt. `[File 1: error.log]` appears there, and the file goes with your prompt. Delete that
to leave it out, or drop the file again if you meant its path. You can also paste a picture that you copied. A prompt takes up
to 10 files, 20 MB together, and no folders. If a name often belongs to secrets, such as `.env` or `id_ed25519`, OpenCode
asks before anything leaves your computer. If a file can't be sent, your prompt isn't sent either. It stays in the session
with the reason, and the up arrow gets it back. OpenCode keeps no copy of the files in such a session, with one exception: its
terminal keeps pictures that you paste from the clipboard, as long as your prompt is in its history. It does keep the
conversation, and so whatever the agent quotes from a file.

To go on with another model, run `/models`. In such a session, it lists only what remote agents can use on that machine. The
change goes along with your next prompt. If the model belongs to another AI connection, OpenCode asks first, because
the whole conversation then goes to that service. The same holds for another shared model. It also asks if you changed the model in another way than in this
list, such as with a key or on your phone, because it can't tell whether you meant to. Until you answer, nothing is sent.
If the agent is still working, it finishes with the model from before.

Some AI services don't list their models, so `/models` can't either. Then run `/swarm` once, choose the same machine and that
AI connection, type the model's name and start. No prompt is needed. From then on, `/models` has that model in all your
sessions on this machine.

If nobody uses your sandbox for a while, it [goes to sleep](#unused-sandboxes-sleep). A line above the prompt says so, and names
the programs that ended. Your next prompt wakes it up, and the answer starts by saying that, also in OpenCode's other
apps.

An agent can leave a command running in the background, such as a long build or a development server. The line above the
prompt names it, and once it ends, what the agent does next appears by itself. Esc only stops an agent at work. It then
also ends what runs in the background, but doesn't say so. `/swarm-stop` works in both cases and says what ended, also in
OpenCode on your phone. If something else ends a command that the agent waits for, such as a restart of the machine, the
session says why.

Remote agents can't see your other local files, and nothing in such a session runs on your computer. So `!` commands and your
own commands are refused there, and OpenCode says so. An `@` is refused too, because it names something on your
computer. To name a file on the machine, write its path without the `@`.

`/diff` shows what the remote agent changed. `/swarm-details` shows the state of the session, its repository, its model and
what it used, with links to its web pages. `/swarm-new` starts a session on the swarm's own page.

If a session can't go on, a line above the prompt says why and what helps. For a repository that couldn't be cloned, that is
`/swarm-clone`, which tries again.

On that page:

To add a file, drop it on the prompt box. Your terminal pastes its path, and OpenCode makes that
a file and says so above the prompt. Press Ctrl+T if you meant the text, or to remove a file again.
Ctrl+L asks for a path instead, and Ctrl+V adds a picture that you copied, such as a screenshot.
Names that often belong to secrets, such as `.env` or `id_ed25519`, need a `yes` first. If
OpenCode runs on another computer over SSH, it only finds files there.

If you saved an API key for Anthropic, OpenAI or OpenRouter in OpenCode, your remote agents can use
it too. Run `/swarm-add-account`, choose the account and type `yes`. OpenCode then copies the key
to the server, which keeps it encrypted until you disconnect it on the web page, under
**AI connections**. The page also says which computer it came from. Your account in OpenCode stays
as it is. Sign-ins such as a ChatGPT plan can't be copied, and OpenCode says why. For other
services, enter a key on the web page.

To use your ChatGPT plan, run `/swarm-chatgpt`. It asks for a machine, shows OpenAI's rules, asks for
a name for the account, and opens OpenAI's page in your browser. If there is no browser on this
computer, for example over SSH, open the link on any device and sign in there. The last page can't
open then, which is fine: copy its address, which starts with `http://127.0.0.1`, and paste it
into OpenCode. You have 15 minutes. Signing this computer out of the swarm doesn't end your login
to ChatGPT.

If you haven't set up a machine yet, `/swarm` says so and opens the web page where you do
that. If a Claude plan needs you to sign in, you see that in the list of AI connections, and
choosing it opens the right page. OpenCode also tells you once when there is another machine to
set up. Its sessions always work in your own sandbox on the machine. To start one in a new
sandbox, use the web page.

If you work in a Git repository, `/swarm-new` offers its address and branch as the starting
point. For a private one, [connect GitHub](#private-repositories-at-github) first. An SSH address
becomes the `https://` one. Before
you start, OpenCode shows what the agent won't get, such as changes you haven't committed or
pushed. It goes by what your computer last knew about the repository, and doesn't ask the Git
host. Press Ctrl+R to choose another repository or branch, or an empty folder. Nothing about
your repository leaves your computer until you start the session. If cloning fails, Ctrl+R on
the session's page tries again.

When a remote agent needs your answer, a line at the bottom of OpenCode says so, also while
you work locally. Click it, press Ctrl+Y or run `/swarm-answer` to open the agent's session, where the question shows
exactly what it wants to do. You can also answer in your browser. The first answer counts.

On a session's page, Ctrl+S stops the agent and Ctrl+G shows what it changed. If you
disconnected its AI connection, Ctrl+O chooses another one. Send another prompt at any time to
correct the agent.

Remote agents can use MCP servers of your laptop, such as Playwright with its browser. Run
`/swarm-share` and choose one. OpenCode shows the exact command first, and nothing is shared
before you agree. The tools work outside the sandbox, so each session asks before it uses an MCP
server for the first time. Playwright gets an empty profile for each session, unless you choose
your own. This only works while OpenCode is open on the laptop. Run `/swarm-share` again to stop,
which also ends what agents do with it right now. In the web interface, "Tools you share" in the
menu of your account shows what your agents did. Sharing doesn't work on Windows yet.

MCP servers at a web address work too, such as an issue tracker. Agents can then do what you can do there, and that
service can't tell them from you. OpenCode shows the whole address first, and each session's question names its host. If the
service wants you to sign in, its page opens in your browser. Only go on if you know its address. Over SSH, open the link on any
device, then copy the address of the last page and paste it into OpenCode. This sign-in is apart from the one in OpenCode. It
stays on the laptop, and ends when you stop sharing or sign out of the swarm. If it ends earlier, OpenCode says so, and
`/swarm-share` offers to sign in again.

- **The address has to start with `https://`**, unless the MCP server runs on the same computer.
- **Some services don't let programs register themselves.** OpenCode then says what to register there, and what to add
  under `oauth` in its settings.
- **Agents see `[secret]` instead of anything that looks like a key in the address.** That can also be an ID, such as a project's.
  If a tool wants that ID as an input, write it in your prompt.

To use a development server or a database of your sandbox on your own computer, run `/swarm-ports`. In
a remote session it shows that sandbox's ports, and otherwise it asks for the machine first. Choose a
program, or enter another port. OpenCode then shows an address such as `127.0.0.1:3000`. It works
for every program and every person on your computer while OpenCode is open, but not for others in your
network. Run `/swarm-ports` again to copy an address or close a port. On the swarm's own computer, use
another browser for these ports, or open the swarm by its network address, because a hostile page could
otherwise replace your sign-in to the swarm.

The agent in a local chat can work with your remote sessions too. Write, for example, "ask an agent
on the Linux machine to run the tests, and tell me what fails". It asks before it starts something on a
machine with one of your AI connections, and before it reads a session that you started. Your answer counts for that
chat until OpenCode restarts. The AI service of the local chat sees whatever the agent reads there. The remote
agent gets only the prompt, which says that a local agent wrote it. Questions of remote agents still come to
you alone. One chat can start 5 sessions, and have 3 at work at once. To forbid all of this, add a rule to
`opencode.json`: `"permissions": [{ "action": "remote_sessions*", "resource": "*", "effect": "deny" }]`.

For work that several agents can do side by side, ask for that: "have one agent fix the parser on the Linux machine, and
another one test it on Windows". The local agent then proposes a plan, and nothing starts yet. Run `/swarm-plan` to read it, or
open the link that the agent gives you, for example on your phone. You see what each agent is told, word for word, and where it works. Read
it to the end, then press `a` to approve it or `r` to refuse it. If the plan changes, read it again. The server starts the agents by
itself, also if you close the laptop right after. They can write to each other, up to the number of messages in the plan. They
still ask you before they run commands. If one of them needs something that you share, such as a browser, the plan says which one and
from which computer. It can't use anything else that you share, and asks you before it uses this one. All of them stop after the hours in the plan, or once you or the local agent ends it. To
approve other hours or another number of messages, use the web page.

While a plan runs, a line above the prompt of that chat says how its agents are doing. `/swarm-plan` then opens them next to
the chat, with what each one wrote or did last. Press `enter` to open the session of one agent and correct it, while the
others go on, `v` to read the whole plan again, or `e` to end it. If you stop an agent yourself, no other agent can continue it.

The chat hears by itself when an agent is done or can't go on, or when a question has waited for you for half a minute. This
includes the end of what the agent wrote, which goes to the AI service of that chat. Once all agents are done, your local
agent starts by itself and sums up what came of it. If you closed OpenCode, the chat catches up when you open it there again.
If you write to an agent yourself, the chat only hears that you did. Your local agent has to ask you before it reads that session.

If someone in the swarm shares models with you, `/models` has them under "Shared local models", for your
sessions on this computer. Choose one as you would any other. What you write then goes through the swarm to
that model, and so do the files that the agent reads and the output of its commands. Whoever runs the swarm's
server or the model's server could technically read all of that. If others use the model too, your request
waits for its turn. OpenCode shows its place in line above the prompt, or that you reached your limit for this
model. Esc twice takes it out of there. That doesn't stop subagents, which OpenCode lets go on, so the model
may stay busy until you stop them too. If the model or the swarm can't be reached, the session says so and
keeps its work. Write "go on" later, or choose another model. Nothing changes the model for you.

On your phone, OpenCode Mobile does the same. Ask your local agent there which remote agents you have, and what
to tell them.

You can close the laptop or change networks at any time, and a short restart of the server
does no harm either. Agents keep working. OpenCode says when the connection is lost, tries again by itself, and then shows
everything that happened, once. If it breaks while you send a prompt or an answer, OpenCode
finds out whether that arrived. If it didn't, your text is still there for you to send. If it
breaks while your files are sent, they go on by themselves, followed by their prompt. Ctrl+t
stops that. After more than two minutes, nothing goes by itself any more, and your prompt and
files are still there for you to send.

To continue on another computer, connect OpenCode there in the same way. Both can stay open,
next to your browser, and all of them show the same session.

OpenCode can also show a system notification while you use another window. Turn that on for
OpenCode and the swarm together, in `~/.config/opencode/cli.json`:

```json
"attention": { "notifications": true }
```

`/swarm-sign-out` disconnects. After an update of the server, you may have to approve
OpenCode again, because it can do more than before.

Update the plugin along with the server: get the new version of this repository, then restart
OpenCode. Small differences do no harm. For example, with an older server the plugin doesn't
say in the session why a command ended. If the two are too different to work together,
OpenCode says which one to update.

You can also end it in the server's web pages, under **Where you're signed in**. The
plugin keeps its token in `~/.local/share/oc-swarm`, or in `oc-swarm` under `XDG_DATA_HOME`
if you set that. Sign-ins to MCP servers that you share are there too. Only your account on the computer can read them.

### Remove the plugin

1. Run `/swarm-sign-out`. That ends the token and deletes it from this computer.
2. Delete the plugin's line from `opencode.json`. OpenCode and your local sessions are then as they
   were before, and your remote sessions stay in the server's web pages.
   Those that you opened in OpenCode stay in its list to read. Don't go on with them there, because
   without the plugin a local agent would answer, and read what the remote one wrote.

If you deleted the line first, the token is still in `~/.local/share/oc-swarm`. Delete that
folder, and end the device in the web pages under **Where you're signed in**.

## Work on the code

You need Rust with `rustup`, Node 24 or newer and Docker. Run `./check` for formatting, linting
and tests. Tests of virtual machines only run on Linux with QEMU and `/dev/kvm`. Elsewhere,
`./check` ends by saying that it skipped them. The tests of sandboxes, sessions and the plugin
use containers, and there run a second time with virtual machines. To do that yourself for one
of them, set `SWARM_TEST_BACKEND=qemu`.

The web pages are in `web/`. To see changes as you make them, start the server
with `./deploy/start`, then run `npm install` and `npm run dev` there, and use Chrome or Firefox.

## Explore the design

- [Interactive walkthroughs](docs/concepts.html) — open `docs/concepts.html`
  locally in a browser to try access rules, sandbox sharing, and task setup.
- [Server architecture](docs/architecture.md) — the parts, where they run, and
  the order we plan to build them
- [Launch requirements](docs/requirements.md) — workflows, security boundaries,
  and open decisions.
- [OpenCode feasibility tests](docs/research/opencode-feasibility.md) — what
  worked with stock OpenCode and where the plugin APIs have limits.
- [Glossary](GLOSSARY.md) and [architecture decisions](docs/adr/) — project
  terminology and the reasoning behind the design.

OpenCode Swarm is an independent project. The existing
[`opencode-swarm` npm package](https://www.npmjs.com/package/opencode-swarm)
belongs to a different project.

## License

OpenCode Swarm has the [MIT license](LICENSE).
