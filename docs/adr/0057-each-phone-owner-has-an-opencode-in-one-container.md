# Each phone owner has an OpenCode in one container

People can use their remote sessions in OpenCode Mobile. The server decides what a phone may ask
([ADR 0056](0056-phones-only-reach-a-list-of-an-opencodes-routes.md)). Something still has to answer like
OpenCode does, and that is a stock OpenCode with our plugin, one for each person with a phone.

**All of them run in one container, `phones`, and each as a Linux user of its own.** A container for each
person would need someone who starts containers, and whoever can do that with Docker is root on the host.
The server has never had that right, and phones are no reason to give it to anything.

`deploy/phones.yaml` adds the container. Without that file, an installation has none of this.

## Assume that someone controls their OpenCode

It reads what agents wrote, and it is a large program. So we don't ask whether it behaves. The question is what
Riley gets if Riley's OpenCode does whatever Riley wants:

- **Nothing to run.** The image has OpenCode, five libraries, our plugin and our keeper. There is no shell, no
  Git and no package manager. Everything in it is read-only, and a program that someone puts into their own folder
  doesn't start.
- **No way out.** The container has no network. All that leads anywhere is one socket to the server.
- **No sign-ins.** There is no token, no key and no login of any service in it. An OpenCode can only ask the server
  for what belongs to its own person.

## Keeping people apart

| What | Why Riley can't get at Alex's |
| --- | --- |
| Files | They belong to Alex's Linux user. `/tmp` and `/dev/shm` can't be written to. |
| Processes | Linux only lets a user end or read their own. Landlock also hides that others exist. |
| The socket to the server | Each person has one that only their user can open. |
| OpenCode's port | See below. |
| Shared memory, message queues | Turned off for the whole container. |
| Memory, threads, open files | Each person has limits. |

**OpenCode only listens at an address with a port, and Linux lets every user of a computer connect to those.** The
password alone would stand between Riley and Alex's sessions. So each person has an address of their own, such
as `127.1.0.3`, and rules for routes say that only their user and the keeper get there. If Linux doesn't
take these rules, the keeper doesn't start.

After an OpenCode has ended, another program could take its port and wait for the password. So before the keeper
says anything, it checks in Linux's own list that the socket belongs to the right user, and that it is
still the same one after connecting.

`crates/phones/tests/container.rs` runs code inside of Riley's OpenCode that tries each of these, with exactly the
settings of `deploy/phones.yaml`. Without the rules for routes or without Landlock, that test fails.

## The keeper

A small program of ours, `crates/phones`, is the only thing in there that is root. It gives people their users,
starts and ends each OpenCode, passes connections on without looking into them, and deletes what is
left of a person. It has three of root's rights: becoming another user, becoming another group, and giving files
away. It can't read other people's files, and it can't end their programs. For both, it starts itself
again as that person's user. A fourth right, for the routes, is given up before anyone connects.
`no-new-privileges` is what keeps it from coming back, so the container needs that setting.

**Whose request it is comes from the socket that it arrived at,** and never from what it says. The server hears it
from the keeper.

The keeper's log only has numbers and what happened. What OpenCode itself logs is thrown away, because it can quote
sessions.

## When they run

An OpenCode starts with the first request of a phone, and gets a new password each time. It ends after ten minutes
without connections. The start value for how many run at once follows from the container's memory: six with
2 GB. If all places are taken, the one that nobody has used for longest ends. If all are in use, the app
hears that it should try again. One that needs more than 1 GB ends, and nobody else notices.

What a person has here is only a copy of what the server knows. It stays over restarts, so that the app
recognizes its sessions. Once someone has no phone any more, or no access, their OpenCode ends
and all of it is deleted. The keeper says that it's done only after that.

## Sessions are there before someone opens them

On a computer, a remote session comes to OpenCode when someone picks it from a list. A phone has no such list. So the
plugin copies the 50 newest sessions into this OpenCode before the first answer, and all others whose agent
works or waits. After that, it looks every few seconds for new ones. Once a session is there, the same code
follows it as on a computer ([ADR 0042](0042-remote-sessions-are-normal-sessions-in-opencode.md)).

- An OpenCode that starts again compares first. A session with something new is copied again under the same ID, so
  the app still knows it.
- If a session can't be copied, the others come anyway, and it is tried again.
- An answer waits for the first copies for 15 seconds at most.

## Considered

- **A container for each person.** Stronger, but something would need Docker's socket for it.
- **Linux namespaces for each person inside this container.** The keeper would need `SYS_ADMIN` for that, which
  is close to being root on the host. It would get more power than people lose.
- **One OpenCode for everyone.** It knows no users, so one mistake in our list would show Alex's sessions to Riley.
- **OpenCode's source changed to listen at a socket.** We only use the stock version.

## Consequences

- Everyone in there shares one Linux kernel, as sandboxes in containers do. A mistake in that is a way
  to others.
- Landlock needs Linux 5.13. Without it, all of the above still holds, except that people can see that
  others use a phone at the same time, and can start programs of their own. The log says so.
- Two OpenCodes that both want to can talk to each other. Neither can make the other do it.
- Linux counts someone's threads by the number of their user, on the whole host. If the host has a user of its own with
  a number from 20001 to 21000, what that one runs counts towards the limit of 256 too.
- Processor time isn't divided. One busy OpenCode makes the others slower.
- **Disk space isn't limited.** One file can have 512 MB, but there can be any number of them, so one person's
  OpenCode can fill the disk that `phones-people` is on, for everything on the host that uses it. The
  keeper could measure each home, but whoever controls an OpenCode can hide files from that, such as deleted
  ones that are still open. To be safe from it, put that volume on a disk or partition of its own.
- A new version of OpenCode comes with a new image, and the same version as in the plugin's tests. It never
  updates itself.
