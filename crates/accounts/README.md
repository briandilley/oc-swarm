# The program for accounts

Sandboxes directly on a host run in accounts of that computer, one for each sandbox. Only root can
make and delete accounts, and the worker doesn't have those rights. So it asks this program, which is
small enough to read before you install it.

systemd listens on a Unix socket and starts the program for each connection. It answers one request
and ends. Only after `start`, it stays until the sandbox ends.

## What it can do

| Request | What happens |
| --- | --- |
| `check` | Says whether `make` and `start` could work now, and what all sandboxes may use together. For that, it runs itself for a moment in a unit with these limits |
| `check each` | The same, but with an answer for sandboxes and one for agents. Only a worker on a Mac asks this |
| `list` | Says which sandboxes there are, where their folders are, whether they are complete, and whether somebody's containers may use their number by now |
| `measure` | Says how much each sandbox takes on disk |
| `make` and an ID | Makes an account, its group, and three folders. Nothing runs in it |
| `start`, an ID, three limits, and the helper with two more files | Runs the worker's helper in the account. The connection is then the helper's input and output, and when it ends, so does everything in the sandbox |
| `stop` and an ID | Ends everything that runs in its account, and keeps its files |
| `delete` and an ID | Stops it, then deletes these folders with everything in them, the account and its group |

## What it never does, and where to check that

| Rule | Where |
| --- | --- |
| Only answers the worker. Linux says who is connected | `work` in `lib.rs` |
| Takes nothing but these words, a sandbox's ID and numbers: no path, command, name or setting. The files for `start` have fixed names | `Request::parse` and `Id::parse` in `request.rs` |
| Reads a line of at most 128 bytes, for at most 5 seconds in total. The files for `start` have at most 64 MB, for 30 seconds | `read_line`, `Upload` and `MOST_UPLOAD` in `request.rs` |
| Only follows settings that nobody but root can change | `Settings::read` in `settings.rs` |
| Runs no shell, and only the tools at the top of the files in `accounts` and of `unit.rs`, with an empty environment. On a Mac also those in `programs/macos.rs` and `unit/macos.rs` | `command` in `tools.rs` |
| Never runs what the worker sends as root, only as the sandbox's account, which can't change it | `fill` in `folders.rs`, and `start` in `unit.rs` |
| Gives every sandbox the same settings for systemd: no more rights than its account, and little to see of the computer | `SETTINGS` in `unit.rs` |
| Starts nothing unless the limits for all sandboxes really apply | `limits.rs` |
| While a sandbox runs, only waits: with an empty environment, no open records or locks, and nothing read from the worker or the sandbox. It needs root only for the end, to stop the unit and send the signal | `become_waiting` and `wait` in `unit.rs` |
| Leaves nothing running that nobody watches. If the waiting program is ended, systemd ends the sandbox | `BindsTo` in `unit.rs` |
| Starts nothing unless there is room for requests such as `stop` besides all sandboxes | `check_room` in `unit.rs` |
| Touches no account or folder without its own record of it | `delete` in `accounts.rs` |
| Only gives out numbers from 70000 to 99998, never one twice, and none that something else has | `Records::add` in `records.rs`, and `make` in `accounts.rs` |
| Leaves out numbers that somebody's containers may use, by `/etc/subuid` and `/etc/subgid`. Makes nothing if it can't read or understand these files | `Ranges` in `ranges.rs`, and `Records::add` in `records.rs` |
| Makes no more accounts than the administrator allows | `Records::add` in `records.rs` |
| Gives accounts no password, no shell to sign in, no other group, and no `cron` or `at` | `add` in `accounts/linux.rs` and `accounts/macos.rs` |
| Never removes an account that has our name but another number | `remove` in `accounts/linux.rs` |
| Only ends programs of that sandbox. The process that sends the signal gives up root's rights first. Then it checks its three user numbers, that the number is one of ours, and that no capability is left | `end` in `programs.rs`, and `may_end` in `programs/linux.rs` |
| Can't be hindered by the sandbox while it ends it, and never says that it has stopped without having sent that signal | `programs/linux.rs`, with the reasons at its top |
| Makes nothing if somebody has the number 99999, because that signal reaches it too | `make` in `accounts.rs` |
| Follows no link while it deletes or measures, and never goes into something that is mounted there | `open_within` and `empty` in `folders/linux.rs`, and `measure` in `folders.rs` |
| Takes at most 5 minutes to measure, and holds up no other request meanwhile | `measure` in `accounts.rs` |
| Only uses a folder for sandboxes that nobody but root can change, all the way up | `open_parent` in `folders.rs` |

It contains no `unsafe` code. Its only dependencies are `nix`, and `rustix` on a Mac, for calls to the system.

## What gets deleted

Everything in the sandbox's own folder, **whoever it belongs to**. If you put a file of yours in there,
it goes too. A file that also has a name somewhere else stays there. If something is mounted in the
folder, nothing gets deleted, and the answer says where it is.

Outside of that folder, only files of the account's number in the folders of `cron`, `at` and mail.

## Accounts that stay

**On a Mac, only sandboxes can run directly, and agents can't yet.** So `check each` says no to agents there, and `make` and `start` refuse them
too. `check` says no as well, because a worker that only knows that one would offer both. A copy with other paths and two fixed accounts
made, started, stopped and emptied them on one with root rights, also for our worker. Nobody in the
background can delete an account on a Mac, not even root. So there, they are emptied and used again.
[ADR 0067](../../docs/adr/0067-accounts-on-a-mac-stay-with-one-person.md) has the reasons.

| Rule | Where |
| --- | --- |
| `make` also needs the ID of the person whose sandbox it is. With the word `agent` after that, the account is for the daemon of this person's agent | `Request::parse` in `request.rs` |
| The record of an account keeps both for good. Nobody else ever gets the account, and neither does the same person for the other purpose | `Records::reuse` in `records.rs` |
| `start` tells the helper that it is for an agent because the record says so, and not the worker. The helper then has macOS close the network, see [ADR 0068](../../docs/adr/0068-an-agent-on-a-mac-runs-under-a-profile-of-macos.md) | `start` in `unit/macos.rs` |
| An account with anything in it that we don't know is never used again | `delete` in `accounts.rs`, `find_unknown` in `folders.rs` and `accounts/macos.rs`, and the lists in `leftovers.rs` |
| Never uses a path to delete on a Mac, only folders that it has open, and never follows a link | `clear` in `folders/macos.rs` |
| Unlocks only files of the account, and only once it has them open. So nobody can put another one there first | `unlock` in `folders/macos.rs` |
| Only deletes in the sandbox's own folder, in the one that macOS made for its account in `/private/var/folders`, and what belongs to its number in `/tmp`, `/var/tmp` and `/Users/Shared`. If somebody else has put a file into a folder of the sandbox there, that file and the folder stay | `empty` in `accounts/macos.rs`, and `clear_of` in `folders/macos.rs` |
| Unmounts what the account mounted, but only with that account's own rights, because the sandbox chose the names | `unmount_all_of` and `become_unmounting` in `accounts/macos.rs` |
| Only ends programs of that account. The process that sends the signal becomes the account for good first, without root's groups, and checks that it can't become root again. So do the one that turns into the helper and the one that unmounts | `become_account` in `programs/macos.rs`, and `ourselves` in `tools.rs` |
| Says that a sandbox has stopped only once nothing of it was left twice in a row | `stop` in `programs.rs`, with the reasons in `programs/macos.rs` |
| Empty accounts count towards the most that the administrator allows | `Records::add` in `records.rs` |

The worker says whose sandbox it is, so whoever takes over the worker can also get at accounts that wait for somebody. They could
open that person's sandboxes anyway.

**An account can be used up on purpose.** Its own sandbox can do that, for example with a link that it locks. Somebody else can do it too, but
only if the sandbox has opened a folder in `/tmp`, `/var/tmp` or `/Users/Shared` for everybody: whatever they put in there stays. We chose
that, because deleting files of others as root would be worse. The log says what stayed.

In the sandbox's own folder and in the temporary one of its account, everything goes, whoever it belongs to.

The record of an account without a sandbox is `account-` and its number, and says `empty`, or `spent` if nobody may get it. After that, it has the ID of its person, and `agent` if it is for that. `check` says how
many are spent, so that the page can tell an administrator before the limit is reached. Once somebody has removed such an account from
macOS, `check` and `make` delete its record. Its number isn't given out again.

On a Mac, launchd listens instead of systemd, with [`launchd/swarm-accounts.plist`](launchd/swarm-accounts.plist). While a sandbox runs,
the program stays its parent and waits. Each connection gets a security session of its own there, because `codesign` finds no keys of an account
in the session of root.

## If it's interrupted

Each step is on disk before the next one begins, in `/var/lib/swarm-accounts`:

- **`make`:** the number is used up, then there is a record that says `making`, then come the account
  and the folders, and last the record says `ready`.
- **`delete`:** the record says `deleting`, then all programs end, the files go, the account, and last the record.

So whatever is left has a record, and asking for `delete` again goes on with it. A test ends the
program at each of its calls that change something.

## If something is restarted

| What | What happens to sandboxes that run |
| --- | --- |
| The worker | They end, because their connections do. Virtual machines do the same, containers go on |
| `swarm-accounts.socket`, or systemd itself | They go on, and each still has its waiting program |
| This program is replaced by a new version | They go on. The waiting programs stay the old version until their sandboxes end |
| `systemctl stop 'swarm-accounts@*.service'` | They all end. Do this before you remove the program |
| On a Mac, `launchctl bootout system/swarm-accounts` | They go on, and each still has its waiting program. Stop the worker before you remove the program |
| On a Mac, root ends a waiting program | That sandbox goes on, and the worker notices nothing. Once its connection ends, the helper ends too, but other programs in there may go on. A worker sees that at its next look. Then it asks to stop the sandbox, or to start it again if it should run, which first ends everything in there |

## Numbers for containers

Rootless Docker and Podman give people ranges of numbers for their containers. Whoever has a range
with a sandbox's number could open its files. New sandboxes get other numbers. If somebody gets such a
range later, or one with 99999, `list` says `number-shared` for that sandbox. If it can't read the
ranges, it says `number-unchecked`.

Some computers get these ranges from a directory service instead, with a line for `subid` in
`/etc/nsswitch.conf`. **The program doesn't see those.** Don't give out numbers from 70000 to 99999
there.

## Settings

`/etc/swarm-accounts.conf` has to belong to root. Each line has to be there:

```
# The number of the user that runs the worker.
worker = 1000
# Where the sandboxes' folders are. Has to be short, because of the sockets in there.
folder = /var/lib/swarm-sandboxes
most-accounts = 20
# What all sandboxes may use together: memory in MB, processes, and processors in percent of one.
all-memory = 4096
all-processes = 4000
all-processors = 200
```

## Installing

1. Put the program at `/usr/local/libexec/swarm-accounts`, owned by root, with the rights 755.
2. Write the settings above.
3. Copy the three files in [`systemd`](systemd) to `/etc/systemd/system`. In `swarm-accounts.socket`,
   `SocketUser` is the user that runs the worker, and `MaxConnections` is at least 10 more than
   `most-accounts`.
4. Run `systemctl daemon-reload` and `systemctl enable --now swarm-accounts.socket`.

It needs systemd and the second version of cgroups, as current systems have.

**On a Mac,** `oc-swarm host --macos-sandboxes` does all of that. The program is at `/Library/PrivilegedHelperTools/swarm-accounts` there, and
the settings are half of what the Mac has.

## Limits for all sandboxes together

systemd limits them, with [`swarm-sandboxes.slice`](systemd/swarm-sandboxes.slice). It belongs into
`/etc/systemd/system` and needs the same numbers as the settings. Leave enough for the computer's owner:
at most half of its memory and processors is a careful choice.

**If that file is missing, systemd sets no limits and doesn't say so.** That's why the numbers are in
both places, and why `limits.rs` compares the settings with what Linux really limits. If they differ, it
names the line to change, also if you made the slice stricter on purpose. After a change of the slice,
run `systemctl daemon-reload`.
