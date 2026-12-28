# The program for accounts

Sandboxes directly on a host run in accounts of that computer, one for each sandbox. Only root can
make and delete accounts, and the worker doesn't have those rights. So it asks this program, which is
small enough to read before you install it. **It isn't used yet, and can't make any accounts so far.**

systemd listens on a Unix socket and starts the program for each connection. It answers one request
and ends.

## What it can do

| Request | What happens |
| --- | --- |
| `list` | Says which sandboxes there are, and whether they are complete |

## What it never does, and where to check that

| Rule | Where |
| --- | --- |
| Only answers the worker. Linux says who is connected | `work` in `lib.rs` |
| Takes nothing but these words: no path, command, name or setting | `Request::parse` in `request.rs` |
| Reads at most 64 bytes, for at most 5 seconds in total | `read_line` in `request.rs` |
| Only follows settings that nobody but root can change | `Settings::read` in `settings.rs` |
| Only gives out numbers from 70000 to 99999, never one twice, and none that something else has | `Records::add` in `records.rs` |
| Makes no more accounts than the administrator allows | `Records::add` in `records.rs` |

It contains no `unsafe` code. Its only dependency is `nix`, for calls to Linux.

## Settings

`/etc/swarm-accounts.conf` has to belong to root. Each line has to be there:

```
# The number of the user that runs the worker.
worker = 1000
# Where the sandboxes' folders are. Has to be short, because of the sockets in there.
folder = /var/lib/swarm-sandboxes
most-accounts = 20
```
