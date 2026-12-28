# The server starts the agents of a plan, after one approval

Alex's agent in OpenCode can split work between several remote agents. It proposes a plan that says
what each of them does and with what: the machine, sandbox, AI connection and model, repository, and
shared tools. Alex reads it and approves all of it at once. **Then the server starts a session for
each task, from its own copy of what Alex read.**

The local agent could have started the sessions itself, each with an approval. But then Alex would
approve what OpenCode shows on that computer, and the server would start whatever the computer sends.
Now nothing can start that wasn't in the plan, and the computer can be off by then.

People see "Plan for 2 agents". In the code it is a delegation, because Claude and ChatGPT have plans
too.

## What an approval covers

- **A version never changes.** The local agent can change a plan until Alex approves it, and each
  change is a new version. An approval names its version, and only the newest counts. So a change
  that arrives while Alex reads makes the server refuse, and the page waits three seconds with a new
  version before it can be approved.
- **The page shows every brief in full, as plain text.** Characters that nobody sees, or that change
  the order of others, show as their number. The brief is the first prompt, exactly like that.
- **Only what is Alex's gets in.** The server checks each machine, sandbox, AI connection and shared
  tool when the plan is proposed, when it is approved, and when a task starts.
- **It has limits:** 8 agents, 4 hours and 30 messages, unless the plan says otherwise. Alex can change
  the hours and messages before the approval, up to 24 and 200. The number of agents is what the plan
  shows, so fewer of them need a new version.
- **It allows no commands.** Agents of a plan ask before they run something, like all others.
- **A shared tool that isn't in the plan is refused** while the plan runs. One that is still asks.
- **The model stays** while the plan runs, because Alex approved it. If its AI connection is
  disconnected or signed out, Alex can choose another, and the plan shows both. A limit that is used
  up is no reason: end the plan first.

Approving is possible wherever Alex can start sessions, so also on a connected device. A program that
has a device's token can start agents anyway, one by one. The approval protects Alex from what an
agent proposes, not from whoever controls their computer.

## Starting

The server looks for tasks to start when a plan is approved, when something changes on a host, and every
ten seconds, but at most once a second. If someone's rows are locked for more than two seconds, it goes
on with the plans of others and tries again later. A task and its session are saved in one change, so a crash in between starts nothing twice.

If a host is offline or a machine is full, the task waits, and the plan says why. If the machine, AI
connection, shared model or sandbox is gone, the task fails for good. It doesn't start if Alex gets access back
later, since nobody would expect that any more.

## Sleeping

A personal sandbox where all agents are done can fall asleep in the middle of a plan, see
[ADR 0045](0045-unused-sandboxes-sleep.md). A task that starts there, or a message to its agent, wakes it
up. Ending the plan doesn't.

## Ending

A plan ends when Alex or the local agent ends it, when its time is over, or after a restore. The time
counts from the approval, also for a task that waits for its machine. If nobody approves a plan for a
day, it is over too.

Then all of its agents stop, and tasks that wait never start. What they did stays. Each session says
why its agent stopped, and Alex can go on with it like with any other.

Losing one machine only stops the agents there. The others go on.

**Whatever starts or ends something in a plan locks the plan first**, right after the person and before
hosts, sandboxes and sessions. So a task either has its session when the plan ends, and stops with it,
or finds that the plan has ended.

After a restore, all plans have ended, also those that waited for an approval. Alex may have ended or
refused them after the backup.

## Consequences

- A plan is gone 30 days after it ended. Its sessions stay.
- The server counts messages that the device says come from the local agent. Nothing stops another
  program on that computer from leaving that out, so this limit is against agents that go on and on,
  and not against attacks.
- A person can have ten plans that wait for approval, and a plan can have fifty versions.
- OpenCode doesn't propose plans yet. The routes for that are there.
