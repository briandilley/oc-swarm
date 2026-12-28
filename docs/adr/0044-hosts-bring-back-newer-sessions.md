# Hosts bring back sessions that are newer than a backup

A backup is a day old, and Riley worked since. After a restore, the server knows nothing of that.
But the agent daemon on the host still has the sessions with their history, and the sandboxes are
still there too, see [ADR 0030](0030-back-up-restore-and-upgrade.md). So daemons bring them back.

## When

Only once an administrator has opened the server. Until then, no daemon runs and nobody asks one,
because it may be the wrong backup.

After that, each daemon from before the restore runs once for this, also if nobody works there. The
server first has it delete what was deleted here and settle its logins. Then it asks which sessions
it has, before the daemon gets any key. The daemon stays until the server has all of the history.

`agents.after_restore` remembers what is still missing, so a restart of the server or an offline
host only delays this.

## What

- **A session that the server doesn't know** comes back to the owner of the daemon, with its
  history and in its sandbox. That one may be back under another name.
- **A session from the backup** gets the history that is missing. Each entry has a number from the
  daemon, so none is there twice. The restore takes back prompts that no agent had read. If the
  agent did read one after the backup, the daemon's entry replaces that.
- **What the database has counts** wherever both know something, such as the owner, the machine, the
  sandbox or the AI connection of a session. A daemon can only add to its history.

Nothing goes on by itself. Every session that comes back still has to stop, the way it does if its
owner stops it, and so does any other that works although nobody here asked for it. That matters if
the server was open before the host was back. The history that arrives doesn't count as activity, or
the daemon would get its keys. Riley sends a prompt to go on.

A prompt that waited for a [place](0036-give-each-person-a-share-of-a-machine.md) at the time of the
backup still does, and its agent may have read it since. So it only gets its turn once its daemon has
said all that it knows. If the agent did read it, nothing waits any more, and the session is idle.

If the AI connection isn't here any more, Riley chooses another one first, as after disconnecting it.

## What a host can't do

A host may lie, or someone else may have taken it over. So the server believes little of the list:

- The owner comes from the server's own row of the daemon. The list can't name anyone.
- An ID that is here already, or was deleted here, is left alone, whoever has it.
- A sandbox counts only if it belongs to the same person, on a machine of the same host. Otherwise
  the session can only be read.
- A folder in a sandbox has to have the session's own ID as its name. A session without a folder has
  the sandbox for itself, and deleting it deletes that. So that counts only if no other session uses
  the sandbox and it isn't the personal one.
- An AI connection counts only if it is the same person's.
- Times and names of models are limited. Titles and history don't come with the list, but as the
  usual entries, which are cleaned of keys.
- One daemon can have at most 1000 sessions back that their owner hasn't continued. The newest ones
  come first, and the server's log says if there are more.

A host can still lie about the sessions of the people who work on it. It could always do that.

## What was deleted since

A daemon forgets a session once it is deleted there. So one that Riley deleted after the backup stays
away, with two exceptions, and Riley deletes those again:

- **The host was offline when Riley deleted it.** Then only the lost database knew that. The session
  comes back, because losing work would be worse.
- **The backup has it.** Then it is back like everything in there. Its agent's files are gone, so it
  can only be read.

## Older workers

Older workers bring a daemon that can't say which sessions it has. They stay
connected, and people can work there. The page "Sessions" says that some may be missing until
someone updates the host. Nothing is deleted meanwhile, because the server never deletes a daemon
from before a restore. It asks once the update is there.

The page says the same of a host that is offline. It names only machines that the person can use.

## Daemons that can't answer

A daemon may not start, or fail each time that it lists its sessions. The server keeps asking. After
a minute, the page "Sessions" says so. Until there is an answer, prompts that waited at the time of
the backup don't run, because nobody knows whether they did already. Their sessions say that too.
After a day they are taken back, like any prompt that waits for so long.

Without an answer, no agent hears that the server lost its call to a shared tool either. It would go
on, and its session may be one that has to stop.

## Why not something else

- **Copying each entry to a second place** would make a restore complete without the hosts. But it is
  a second database to look after, and the hosts have the same already.
- **Letting an administrator choose what comes back** would show them what others work on.
- **Asking all the time** isn't needed. Outside of a restore, the server knows every session first.
