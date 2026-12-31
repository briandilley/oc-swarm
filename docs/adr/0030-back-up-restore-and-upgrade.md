# Back up the database, and keep one key apart

`deploy/backup` makes one file with the whole database, `deploy/.env` and the key of the
server's certificate. PostgreSQL's own `pg_dump` reads the database at one moment while the
server runs. The file gets its name only after all of it was read again, because a list of its
contents looks good even if half of the file is missing.

The encryption key is never in there. Without it, nobody can read the AI keys in a backup. The
certificate's key is encrypted with it too, because whoever has that can pretend to be the server.
So there is one secret to keep apart, and it never changes. Each backup says by a short number which
key it needs.

Files of prompts that still wait for their agent aren't in there either. They can be large, are only
on the server for a short time, and [have a volume of their own](0032-files-of-a-prompt-wait-on-the-server.md).

The rest of a backup can be read without the key: conversations, hashes of passwords and `.env`.
We could have encrypted all of it. Then losing the key would lose everything, instead of only the
AI keys and the certificate.

Checksums find a damaged file, but anyone who can write to the place where backups are kept could
change the database and the checksums, for example to become an administrator. So the server also
seals the checksums with the encryption key, and `deploy/restore` refuses a backup whose seal
doesn't fit.

Without the key it can't tell, and a changed backup can do more than add an administrator.
`pg_restore` runs whatever SQL is in the file, as the database's superuser, so it can run programs
in the database's container and read the old database there. So `--without-key` is only for a backup
that nobody else could write to. `deploy/restore` says that before it loads anything, and asks for a
yes in a terminal. Elsewhere, the option is the answer. It never uses the settings in such a backup.

## Upgrading

`deploy/upgrade` makes a backup, stops the server, copies the database and lets the new version
change the copy. Then the two trade places. Changing the database itself would be simpler, but if
the third of five changes fails, the first two stay and the old version can't use them. Now the
old version just goes on with the old database.

The new version makes the backup, because servers from before this decision can't describe
themselves. So what describes a backup has to work with databases from older versions.

*Changed since:* `deploy/upgrade` also gets the newest source, and takes it back if the new version fails. See
[ADR 0064](0064-versions-are-tags-and-channels-are-branches.md).

## When the power goes

Restoring changes the database, two keys and the server's image, and nothing can change all of
them at once. Before it starts with that, `deploy/restore` writes down the old and the new keys.
Whichever script runs next looks at which database the server has, and gives it the matching keys
and version. Ctrl+C is ignored from there on, but it can still end one of Docker's commands. Then
`deploy/restore` undoes everything in the same way, or says that the backup is restored.
An upgrade that goes back writes that down in the same way. An upgrade that goes on doesn't need
it, because the new version can use the old database too, and brings it up to date itself.

Usage is added up for days of one time zone, which `deploy/start` saves in `deploy/.env`. A restored
server goes on with its own, if it has counted anything, and not with that of the new computer.

## Work that is newer than the backup

Hosts used to delete every sandbox that the server didn't name. After a restore, that would be
everything since the backup. Now they delete only what the server says was removed. They stop
anything else that they don't know from the list, keep it and report it.

The server remembers the IDs of removed sandboxes and agent daemons for good, like those of removed
hosts. That is little, and a host can come back after a long time.

People get back what a host kept for them, if its machine and the person still exist here. A host
can only do that for its own machines, and for people who had a sandbox there, because it can't
guess their ID. The sandbox is stopped, and has a general name, because hosts don't know its real
one. It is never the personal sandbox, even if it was before. They may have a new one by then, and
there can be only one. A host can have at most 1000 of these, so that one that lies can't add them
without end. It keeps any others, and the server doesn't show them.

The rest belongs to nobody: its owner or its machine isn't here any more. Administrators see how many
those are and how much space they take, and can delete them. They don't learn whose they were. What
still waits to be given back doesn't count, and deleting is refused if it isn't exactly what they saw.

The restored server doesn't know hosts that joined after the backup. They join again as new hosts,
with new machines, so nothing from before can be given back there. It stays on the host, stopped,
until someone deletes it by hand. The README says how.

Hosts still delete a sandbox by themselves if creating it was interrupted before it ever ran. So a
virtual machine is marked on the disk before its first start. Docker remembers by itself whether a
container ever started.

A daemon from before a restore may have sessions that the server doesn't know. So it stays, even
without any that the server does know, until its host or its owner is removed. If its owner already
has another daemon on that host, the old one belongs to nobody. The others bring their sessions back,
see [ADR 0044](0044-hosts-bring-back-newer-sessions.md).

Older workers would still delete what isn't on the list, so `OLDEST_WORKER` starts with this.

## Logins of AI plans

Logins for Claude and ChatGPT are only in the agent daemons, so they don't go back with the
database. What the daemon has counts, and the page shows it once the server is open:

- **A login that is newer than the backup** keeps working. OpenAI replaces a login each time it is
  renewed, so the one in use is almost always newer.
- **An account whose login is gone** comes back, because its owner may have signed out after the
  backup. The page says that they aren't signed in to it. They sign in again or remove it.
- **A login whose account isn't in the backup** ends. Nobody could see it or sign out of it any
  more. After a restore, each daemon says once which logins it has. For those that the server
  doesn't know, it adds an account that is already signing out, so all goes as if its owner had
  done that. If a daemon can't say it yet, the server keeps asking. If OpenAI doesn't confirm the
  end, they hear that too, with the name "From before the restore", because nobody knows the real
  one.

Each daemon starts once for that after an administrator opens the server, also if nobody works
there. It waits for room like any other, and no agent goes on. Until then, such a login stays on its
host, and nothing uses it. A daemon belongs to one person and has only their logins, so nobody gets
another person's. One that is given back goes to the owner that its host names. One without an owner
stays stopped, and its logins go with it once an administrator deletes it. Nobody ends those at
OpenAI, which does that itself after 30 days without use.

The reminder that OpenAI didn't confirm a sign-out is only in the database. So a restore can bring
back one that its owner has settled, and lose one that is newer than the backup.

## Closed until an administrator opens it

A backup also brings back what was taken away since: people who left, administrators who aren't any
more, access, old passwords and passkeys, unlinked accounts at the
[sign-in provider](0053-a-sign-in-provider-only-says-who-someone-is.md), disconnected AI keys and the
normal network of machines. Only a person can tell what of that is wrong. So a restored server is
closed. It remembers that in its database, with the date of the backup, until an administrator opens
it on the page.

Until then:

- Only administrators can sign in, and only in a browser. Everything that let someone in ended with
  the restore: sign-ins, devices, personal links and codes for hosts.
- Nothing works. All sandboxes and agents were stopped, and prompts that no agent had read were taken
  back, together with files that still waited here. The history says so, because people have to send
  them again. Administrators can't start anything either.
- Prompts that [wait for a place](0036-give-each-person-a-share-of-a-machine.md) are the exception.
  They stay with their files, and keep their turn. Nobody had started on them, and their owners were
  told that they go on by themselves. The day that they wait at most goes on too, so an old backup
  starts nothing. After a restore with `--without-key` they are taken back like the others, because
  nobody has an AI connection then.
- No device gets a call for a tool that it shares, and its results are refused. What people had
  allowed for a whole session went with the sign-ins of their devices, because they may have taken
  it back since. So agents ask again.
- Hosts connect and report, but delete nothing. It may be the wrong backup, and the next one could
  know what this one doesn't. A host that was removed before the backup hears only that the server
  doesn't know it, because after "removed" it would delete everything.
- Administrators can change people, groups, access and machines, and have hosts join again. Everything
  else is refused. A new kind of request is refused too, until someone allows it in `web.rs`.
- The server doesn't get or end logins at GitHub. The ones from the backup are deleted, because each
  one works only until the next, and trying an old one could end the login that works now. So
  everyone who connected GitHub signs in there again. Connections that people had already ended are
  ended at GitHub once the server is open.

Reading is always allowed, except for what changes something on the way. `web.rs` lists that, and
the way back from GitHub looks by itself, because it isn't under `/api`.

Someone who was an administrator at the time of the backup can sign in and open the server too. We
can't prevent that, because the server knows no more than the backup. So `deploy/restore` names all
administrators at the end, before anyone else hears that the server is back.

Opening it lets everyone in, and hosts then delete what was removed here. Nothing starts by itself,
except prompts that wait for a place. First those are taken back that have waited for more than a day.
Some of the others may have run since the backup. The agent daemon knows a prompt by its ID, and
doesn't start on one again that it has read. Only if its owner deleted the session after the backup
does it run once more, because the daemon doesn't know that session any more either.

Another backup shouldn't be restored after that, because what hosts deleted could be missing.

## Workers that are older than the server

The server accepts workers from `OLDEST_WORKER` to `PROTOCOL_VERSION`, so hosts can be updated
after it. Both numbers are in `crates/protocol/src/lib.rs`, with the rule for raising them. This
is how the server and OpenCode's plugin already work. What the oldest version says and understands
is saved next to them. Tests compare it with the messages of today, and have the server work with a
stand-in for that version's agent daemon.

One number is enough for the worker, the agent daemon and the helper. The worker brings the other
two. Each time it starts, it ends any daemon that still runs and writes its own one before it
starts that. The server only reaches daemons through the worker. So an old worker always means an
old daemon, and what the server and daemons say to each other falls under the same rule.

*Changed since:* hosts can fetch the agent daemon from the server, so it has a number of its own. See
[ADR 0055](0055-hosts-fetch-the-agent-daemon-from-the-server.md). What follows still holds for the
worker and the helper.

We decided against sending workers their update through the connection. A worker has root on its
host. Whoever took over the server would have every host, and we have no signed releases that
could prevent that.

## Consequences

- Files in sandboxes and logins of AI plans stay on their hosts, and aren't in a backup.
- Losing the encryption key costs the saved AI keys. If only a backup is left, every host also has
  to join again, because the certificate's key can't be read either.
- After a restore, everyone signs in again. A browser or device that was signed out after the
  backup would otherwise be signed in once more.
- An upgrade needs room for a copy of the database. It checks that before it stops anything.
- A backup loads into the PostgreSQL that we use then, or a newer one. `pg_dump` files work that
  way, but the files of a running database don't: PostgreSQL 18 can't open those of 17. So when we
  move to a newer version, `deploy/upgrade` has to load the backup into a new, empty volume, which
  is what `deploy/restore` does today. Until that is built, the version stays the same.
- Two servers with one certificate look the same to a host. After restoring on another computer,
  the old one has to be turned off.
