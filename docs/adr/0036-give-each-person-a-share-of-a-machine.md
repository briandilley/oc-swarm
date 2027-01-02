# Give each person a share of a machine

An administrator decides for each machine how many sandboxes may exist there and how many may
run, for everybody together and for each person. A person has the same share as everyone else,
or an exception of their own.

Everyone starts with two sandboxes, of which one may run. That leaves room for a separate
sandbox next to the personal one, for code that they don't trust. With only one slot, such code
would end up next to their sign-ins.

A sandbox takes a slot from the moment it is created until it is deleted. That includes stopped
ones, separate ones for code that isn't trusted, and those of people who lost access. An agent
daemon takes no slot, but its CPU and memory count toward the limits of the host.

A sandbox has to fit into its owner's share, then into the machine's limits and then into the
host's. The lowest one wins. The person hears of their own limit first, because they can do
something about that.

## Slots aren't reserved

Slots are first come, first served, and the shares of all people may add up to more than there
are. Reserving them would leave most of a host unused, because people rarely all work at once.

Someone with a free slot can also use it for another personal sandbox with a name of its own,
for example to keep the tools of two kinds of work apart. They choose between them when a session
starts, on the page and in OpenCode. If it takes their last slot, the page says that there is no
room for a separate sandbox then. That is their choice, so nothing keeps them from it.

## Prompts wait for a place

If the sandbox of a session or the agent daemon beside it can't run yet, the prompt is saved and
the session says why it waits. It goes on by itself once there is a place. Without this, people
would have to try again and again, and whoever tries most often would win.

- Whoever has waited longest comes first. On one machine nobody goes ahead, because all of its
  sandboxes have the same size. On another machine of the same host, a smaller sandbox may start
  while a larger one waits. After half an hour that ends too, so that the larger one gets its
  turn.
- Someone who waits for their own share holds up nobody else. An unused sandbox of theirs
  [goes to sleep](0045-unused-sandboxes-sleep.md#sooner-if-their-owner-needs-the-place) for them.
- A prompt waits for a day at most. Then it is taken back, stays readable, and the session says
  so. An agent that starts days later would spend its owner's money when nobody expects it.
- Nothing goes on that someone stopped. Stopping the session or its sandbox, losing access and
  disconnecting the host end the wait. An outage, a draining machine or a restore doesn't. After a
  restore, nothing goes on before an administrator opens the server.
- A session that lost its AI connection with the server's encryption key takes no place. It keeps
  its turn, and goes on once its owner chose another connection.
- A new sandbox gets its slot at once, even if it can't run yet. The button that starts one is
  refused instead of waiting, because someone is there to press it again.
- The server works out who is next each time, from what runs and who waits. It keeps no list
  that could be wrong after a restart.

## Only some agents work in a sandbox at once

All sessions in a personal sandbox share its CPU and memory. So a machine also limits how many of
them may have an agent at work in one sandbox. Further prompts wait until one is done. A subagent
belongs to the agent that started it and doesn't count. Neither does an agent that waits for its
owner's answer, because it could wait for days. After the answer it goes on at once, so for a
while there may be more agents at work than the limit says. New machines start with four. Those
from before this limit have none, so that an update doesn't slow anyone down.

## Agent daemons have a size of their own

A person's agent daemon has one CPU and 1 GB of memory, and an administrator can change that for
each host. We measured how much it needs, with short conversations:

| What runs in the container | Memory |
| --- | --- |
| The daemon, with nothing to do | 190 MB |
| 16 sessions at work with an API key | 300 MB |
| Each Claude Code at work with a plan | 105 MB more |

Longer conversations need more, and we haven't measured how much. So the page only gives a rough
guide to how many sessions with a Claude plan fit, and says that it may be fewer. It counts 200 MB
for the daemon and 130 MB for each of them.

- A new size never ends anyone's work. More memory and any change of the CPU count at once. Less
  memory waits until the daemon has slept, because Linux would end one that already uses more.
- Node decides when it starts how much it uses for itself, about half of the container. So the
  daemon only makes full use of more memory after it has slept. Claude Code does at once.
- A daemon needs at least 1 GB. A single large picture in a prompt takes about 450 MB for a moment.
- If the memory runs out, Linux ends a single Claude Code before the daemon, because every
  session of that person needs the daemon. Its session says what happened and what helps.
- If the daemon itself ends that way, the worker notices and starts it again. Then all sessions
  that were at work say so. Nothing goes on by itself, or it would run out of memory again.

## Consequences

- With one running place, the personal sandbox and a separate one take turns.
- A lower number never stops or deletes anything. It only blocks new sandboxes, and starting
  more than the number. Whoever has more slots than their share can still stop and start what
  they have.
- A reset always works, also for someone above their share, on a machine with too many sandboxes
  or with full storage, where a reset may be just what helps. The new sandbox takes the slot and
  the storage of the one before it, and only waits for a place to run. The worker knows that too.
- People see their own share. When a machine is full, they only learn that it is.
- An exception belongs to a person and a machine, not to how they got access. It stays when
  they lose access or change groups.
- The server decides while it holds the row of the host in the database, so two requests can't
  both take the last slot. It tells the worker everyone's share, and the worker checks again
  before it makes or starts a sandbox, in case the server is wrong about what is there.
- The worker counts what is on the host. So a sandbox that never ran can't start after the
  number of slots went below what its owner has. One that has run always can.
- A worker from before this change ignores shares and only keeps to the limits of the machine and
  the host. The server's own check is enough then, with one small gap: a person's next sandbox may
  start while their last one is still stopping. A newer worker waits until it has stopped.
- Such a worker also can't change the size of a daemon, and doesn't know that a sandbox replaces
  another one. So until it is updated, a new size is refused, and so is a reset while the storage of
  the machine or the host is full.
- After a restore, sandboxes that only their host still knows can bring someone above their share.
  They stay and count, and their owner can use and delete them.
- An update gives an exception to everyone who has more than one sandbox on a machine, so that
  they can still run all of them.
