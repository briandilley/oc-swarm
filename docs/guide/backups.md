# Back up and restore

## Back up

This makes a backup while the server runs, best on another disk or computer:

```sh
oc-swarm backup /path/to/folder
```

It checks each backup and keeps the newest 14. One is a single file with people, hosts, access,
conversations, AI accounts and [settings](server.md#settings). **Keep it as safe as the server.** Only the AI keys
and the key of the server's certificate are encrypted. Everyone's conversations and hashes of their passwords aren't. While it works, it
needs about twice the space of the finished file.

**The encryption key isn't in there, and you need it to restore.** Show it once, and keep it
apart from the backups, such as in a password manager. It never changes:

```sh
oc-swarm backup --show-key
```

The server also seals each backup with that key. Without the key, nobody can change a backup
unnoticed, for example to add an administrator.

Files in sandboxes aren't in a backup either, and neither are people's logins for Claude and ChatGPT.
They are on the hosts. A certificate of your own isn't in there either, and neither are files of prompts
that still wait for their agent. After a restore, sessions say which prompts have to be sent again.

**Without a folder,** backups go to `backups` beside the server's keys, and only the newest three stay. That helps against a mistake, but not
if the disk breaks. This chooses another folder for all of them, also for those that updates make:

```sh
oc-swarm settings SWARM_BACKUP_FOLDER=/path/to/folder
```

To make one every night, add this line with `crontab -e`, as the user whom the server belongs to. `which oc-swarm` says where the
program is:

```
30 3 * * * PATH=/usr/local/bin:/usr/bin:/bin oc-swarm backup > "$HOME/swarm-backup.log" 2>&1
```

Look at the folder now and then. If a backup fails, the older ones stay, and the log says why.

## Restore

On a new computer, [install the program](setup.md#1-install-the-server), and copy the backup there. If something failed on this
computer, and its server still has people, add `--replace`. It then makes a backup of that server
first.

1. Turn the old server off, if it still runs somewhere. Both have the same certificate, so hosts
   would go back and forth between them, and stop and start work each time. [Bots](bots.md) would also run on both, and
   each server would only hear a part of the messages.
2. Run this, and paste the encryption key when it asks:

   ```sh
   oc-swarm restore /path/to/file.backup
   ```

3. If you once chose the server's address with `SWARM_ADDRESS`, the backup brought the old one along. Choose the new one with
   `oc-swarm settings SWARM_ADDRESS=192.168.1.21`, and run `oc-swarm server` again.
4. If the server has another address now, run this on each host. It only accepts your own server:

   ```sh
   sudo /usr/local/lib/swarm-worker/swarm-worker move https://the-new-address:8080
   ```

5. Sign in as an administrator. What was removed after the backup is back, such as people,
   administrators, hosts, access and AI keys, and so are passwords that changed, passkeys that
   people removed, and accounts at your sign-in provider that they unlinked. Look through "People"
   first, and remove whoever shouldn't be there or be an administrator any more. Then look under
   "Hosts" how the sandboxes of each machine connect, because one may have the
   [normal network](hosts.md#choose-how-sandboxes-connect) again although you took it away. Agents may also
   [install system packages](hosts.md#let-agents-install-system-packages) or [work without asking](hosts.md#whether-agents-may-work-without-asking) again where you turned that off. Each host's page
   also shows which [model servers it reaches](shared-models.md#share-models-that-run-on-a-host), and an address that
   you removed is back too.
6. Whoever changed their password, removed a passkey or unlinked an account since the backup should get
   a new sign-in link, under "People". The old ones work until they use it, and the link already works
   while the server is closed.
7. Press "Open the server".

Passkeys only work if the server still has the same name. Otherwise, people sign in with their
password or need a new link. If you can't sign in yourself, run `oc-swarm sign-in-link <username>`.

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

Update Docker on that computer to 29.10.1 or newer before you copy. With an older one, files in a sandbox could be made so that `docker cp`
writes outside of `copy`.

The disks of virtual machines are in `/var/lib/swarm-worker/qemu/sandboxes/the-earlier-id`. Nothing
deletes any of this by itself. Once nobody needs it, use `sudo docker rm` and delete that folder.

If something ends this, such as a power cut, run the same command again.

If you lost the encryption key, `oc-swarm restore --without-key /path/to/file.backup` brings back
everything else. People enter their AI keys again, you enter the client secret of your sign-in
provider, owners enter the tokens of their [bots](bots.md), which also need new apps at GitHub, and every host has to join again. The settings in the backup aren't used, and are in
`.env.from-backup`, beside [the server's keys](server.md#start-it).

**Only do this if nobody else could write to the place where the backup was kept.** Without the key,
nothing can tell whether it was changed. A changed backup can add an administrator, and loading it
can also run programs in the database's container, which has the data of the server that is there
now. In a terminal, `restore` asks you to confirm this. Elsewhere, `--without-key` is your answer.

## If you lose the encryption key

A running server goes on until it restarts, and won't start with another key. This deletes all
saved AI and Git connections, the keys of model servers, the sign-in provider's client secret and the
tokens and GitHub keys of bots, and drops prompts that still wait with files, so that it can use a new one. People then enter their keys
again and connect Git again. Nothing else is lost:

```sh
oc-swarm server --replace-encryption-key
```

It asks first. If you find the old key later, it is of no use any more.

Hosts and OpenCode recognize the server by the file `secrets/certificate-key`, beside its settings. Whoever has it can
pretend to be your server. Backups have it, encrypted with the encryption key. If it is lost, they
all have to join or connect again.
