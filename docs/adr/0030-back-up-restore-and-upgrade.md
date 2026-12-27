# Back up the database, and keep one key apart

`deploy/backup` makes one file with the whole database, `deploy/.env` and the key of the
server's certificate. PostgreSQL's own `pg_dump` reads the database at one moment while the
server runs. The file gets its name only after all of it was read again, because a list of its
contents looks good even if half of the file is missing.

The encryption key is never in there. Without it, the AI keys in a backup can't be read. The
certificate's key is encrypted with it too, because whoever has that can pretend to be the
server. So there is one secret to keep apart, and it never changes. Each backup says by a short
number which key it needs.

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

## When the power goes

Restoring changes the database, two keys and the server's image, and nothing can change all of
them at once. Before it starts with that, `deploy/restore` writes down the old and the new keys.
Whichever script runs next looks at which database the server has, and gives it the matching keys
and version. Ctrl+C is ignored from there on, but it can still end one of Docker's commands. Then
`deploy/restore` undoes everything in the same way, or says that the backup is restored.
An upgrade that goes back writes that down in the same way. An upgrade that goes on doesn't need
it, because the new version can use the old database too, and brings it up to date itself.

## Workers that are older than the server

The server accepts workers from `OLDEST_WORKER` to `PROTOCOL_VERSION`, so hosts can be updated
after it. Both numbers are in `crates/protocol/src/lib.rs`, with the rule for raising them. This
is how the server and OpenCode's plugin already work.

One number is enough for the worker, the agent daemon and the helper. The worker brings the other
two. Each time it starts, it ends any daemon that still runs and writes its own one before it
starts that. The server only reaches daemons through the worker. So an old worker always means an
old daemon, and what the server and daemons say to each other falls under the same rule.

We decided against sending workers their update through the connection. A worker has root on its
host. Whoever took over the server would have every host, and we have no signed releases that
could prevent that.

## Consequences

- Files in sandboxes and Claude logins stay on their hosts, and aren't in a backup.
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
