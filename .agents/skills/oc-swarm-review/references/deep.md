# Deep questions

Only the parts that fit the change. Each rule names where it is written. Read that place before you quote it.

## Trust

| Who | Believes | Never believes or does |
| --- | --- | --- |
| Server | Its own database | What a daemon, host, phone container or model server says about owners, access or size. Usage numbers limit nobody but the bot in Slack |
| Worker | The server, for what should run | The helper and everything in a sandbox. It doesn't rely on the server for which addresses of a host are safe |
| Daemon | Its worker | Files and settings of a repository, except as text |
| Plugin | The server's fingerprint | Anything in an answer that asks to run or open something |
| `crates/accounts` | Files that only root can change | The worker, beyond a word, an ID and numbers |

Administrators never learn that a session exists. That goes for pages, errors, logs, the audit log, names, counts, and how long something takes.
Look at each new log line and error for titles, names of files, addresses, commands and quotes of someone's work.

**Addresses:** who can choose this one, or a part of it? A path of our own has one slash at its start, no second one and no backslash. Joining a
path from someone else to our address can lead to another site. Browsers leave out `Origin` with some requests, and then only `Host` shows
which site asks. What is checked has to be exactly what is connected to.

**Numbers of processes, open files and ports** are used again. Can this one belong to something else by now?

## Versions

There are four numbers. Take all values from the code.

| Number | Where | Raise it when |
| --- | --- | --- |
| `PROTOCOL_VERSION` | `crates/protocol/src/lib.rs` | Any change to `proto/` for the worker, or to what server and daemons say, also in JSON |
| `OLDEST_WORKER` | the same | An older worker would get something wrong, above all when a new field restricts something. Then rename `oldest/<n>` too |
| `OLDEST_WORKER` | `agent/label.mjs` | The daemon needs something new of its worker or helper. Then rename `agent/oldest/<n>` too |
| `VERSION` | `crates/server/src/web/devices.rs` and `plugin/src/server.ts`, always equal | The other side would get something wrong. Not for new routes or fields that it can ignore |

- **New field, new setting, new meaning:** an older worker skips what it doesn't know and says nothing. So the server has to refuse with
  "needs an update", as the `*_SINCE` constants in `hosts.rs` and `programs.rs` do, or show that it doesn't count there. This is so even if no
  `.proto` file changed, such as when a value that was fixed becomes a setting.
- **Ask the right one:** the daemon can be newer or older than its worker. `daemon_protocol` in the database is about daemons,
  `hosts.protocol` about workers. Claude plans need both.
- **Files of the daemon:** older programs with the same OpenCode have to read them, or people can't go back (ADR 0059).
- **The device number:** compare the two files yourself. The only test for it is in `plugin.test.ts`, which CI leaves out.
- A missing field or list means "doesn't say", and an empty one "there are none". Does the receiver tell them apart?
- Files in `oldest/` change only together with their number.

## Database

- **Lock order:** person, plans for agents, hosts, AI connections, sandboxes, sessions, and several of a kind by ID
  (`docs/architecture.md`, "How work ends early"). Write down the order of each transaction that the change touches, with what the functions it
  calls lock. An `INSERT` or `UPDATE` with a foreign key locks the other row too, so rows are held with `FOR NO KEY UPDATE`.
- While a transaction is open, everything goes through it. One that asks the pool for a second connection can wait forever.
- Is what decides read after the lock? Is the owner checked before anything is locked?
- **IDs that a client chooses** may exist already, also at another person. What happens then, and what do they learn from the answer?
  And after the row was deleted, also in tables that keep the old ID?
- **A migration** that is on `develop` may have run on people's servers, and `sqlx` doesn't start a server whose old file changed. So a change adds a new
  one, with a number that is still free on the base. If one was edited in place, look whether it already is on `origin/develop` before you say so. Does it work with rows from before, also from a restored backup, and what do people get who had the old behavior?
- If an index or rule changes, does each `ON CONFLICT` that relies on it still name the new one? Search all queries, because it only fails
  when it runs.
- If a migration adds rows or a stricter check, which queries and tests change or count the whole table?
- A check on a column with fixed words, such as why an agent stopped, has to keep the words that other migrations added.
- A character that PostgreSQL can't store (`\0`) from a host or daemon mustn't stop the rest of a report.

## Routes

- **Whose:** add it to `crates/server/tests/sessions/isolation/routes.rs`. That test isn't in CI, so a green pull request can lack this.
- **Someone else's ID** gets the same answer as one that doesn't exist, in status, words and locks.
- **Devices** only reach `/api/device/`. A new ability there needs the approval page's text and a migration that has devices approved again, unless
  it only repeats what they could do (ADR 0017).
- **Closed after a restore:** a change is refused until `works_while_closed` in `web.rs` allows it. A `GET` is allowed, so one that asks a
  host or changes something has to be listed there.
- Who asks is checked before the body arrives. If someone signs out meanwhile, is that noticed before something is saved?
- What goes on for long, such as a download or a stream, ends with the sign-in or access through `lasting.rs`.
- Is it only for administrators, and does the audit log get it? Does the audit log stay silent about sessions, AI and Git connections?

## Secrets

- Which text leaves this process, and who cleans it? A new field or type that a daemon sends goes into **both** tables: `cleaning.ts` and
  `redact.rs`. A test compares the types but not the fields. A missing field is cleaned whole, so it shows as damaged text.
- Cleaning also hits what we made ourselves. For each new answer, follow it to where it is cleaned (`toText` in `agent/src/main.ts`, `redact.rs`): would
  a link, an ID or random letters in it come out whole? A key can be an ordinary word, and random letters can look like a key.
- A secret that still works has to stay on the list of what is removed. If that list has a limit, what falls out first?
- A new encrypted column or table goes into `start_over` in `vault.rs`, or a lost key breaks everything of that person. What does a backup do with it?
- Never in a URL, a log, `Debug` output, an error, the arguments of a program or a sandbox. A daemon keeps AI keys only in memory.
- Whoever disconnects something: does the work stop, does the daemon confirm, and does the person hear what still has a copy?

## Restore

- The server is closed until an administrator opens it, and until then nothing runs and hosts delete nothing.
- For each new table, flag or consent: what if it is back from yesterday? Does it give access, start work or send something?
- Hosts delete only what the server says was removed. "Not on the list" never means "delete".
- Both keys, the database and the image can't change at once. What does the next script find if power goes between them?
