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
- **It says for each agent whether it asks before it runs something.** That begins with what Alex wants for new sessions, and Alex can change it
  there. If any of them works without asking, the plan has the text about what that means, each time, and Alex approves that too. The local
  agent can't propose it. An approval that says nothing about it means that all of them ask
  ([ADR 0074](0074-the-server-answers-for-agents-that-work-without-asking.md)).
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

A session of a task has the task's title from the start, because Alex knows the agent by what they read in the plan.
The server decides this and ignores every other title that a daemon reports, so it also holds for hosts with an older worker.
Those still ask the AI once for a title that nobody sees. Newer ones get the title with the first prompt, and don't ask.

## Messages between agents

Agents of a plan can write to each other, for example which commit to use. Each has two tools,
`team_list` and `team_send`. A message arrives as a prompt, so an agent at work reads it at its next
step, and one that is done wakes up for it.

- **Only within the plan.** Agents name each other by their number in the plan. The server knows which
  session asks, and looks up the rest itself. Whatever else an agent names gets the same answer,
  whether it exists or not. Sessions outside of a plan don't have the tools, and the server refuses
  them even if a daemon offers them.
- **A message allows nothing.** What an agent may do belongs to its session, so an agent that obeys
  a message still can't use a shared tool that isn't in the plan, and still asks for the others. An agent that works without asking
  can do what another one asks it for, so the plan says that this is possible. The
  server writes around each message which agent sent it, that no person did, and where it ends. That
  helps a careful AI and enforces nothing.
- **It ends.** Messages count toward the number that Alex approved, together with those of the local
  agent. An agent has 5 at most that it hasn't read. So two agents that keep answering each other stop.
- **Nothing waits for a host that is offline.** The sender hears that, and nothing is kept.
- **It wakes nobody whom Alex stopped**, and nobody who was interrupted.

An agent that believes a message can still do everything that its own sandbox and Git login allow.
Agents that share a personal sandbox can also see each other's files, see
[ADR 0024](0024-one-personal-sandbox-per-machine.md).

Hosts need the newest worker for this. Agents on others get messages, but can't send any.

## Sleeping

A sandbox where all agents are done can fall asleep in the middle of a plan, see
[ADR 0045](0045-unused-sandboxes-sleep.md). One for a single task only does if its owner needs the place, also for another task of that plan. A task that starts there, or a message to its agent, wakes it
up. Ending the plan doesn't.

## Ending

A plan ends when Alex or the local agent ends it, when its time is over, or after a restore. The time
counts from the approval, also for a task that waits for its machine. If nobody approves a plan for a
day, it is over too.

Then all of its agents stop, and tasks that wait never start. What they did stays. Each session says
why its agent stopped, and Alex can go on with it like with any other.

Losing one machine only stops the agents there. The others go on. So they do if Alex stops one agent,
which then waits for Alex, see [ADR 0021](0021-interrupted-work-waits-for-its-owner.md). The local agent
can't continue any agent after the end of its plan, whoever ended that, because its permission came
from the plan. Alex can, or approves a new plan.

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
- In OpenCode, the local agent proposes, reads and ends the plans of its own chat. No tool of it approves one. The
  person does that on a page of the plugin with `/swarm-plan`, or on the web page. On both, the brief is there in full. In the
  terminal they have to see its end first, and Enter does nothing, so that nobody approves by accident.
- The local agent names shared tools by the MCP server, and the device if several have one of that name. For this, a device can ask
  what all devices of its person share. It only gets the names, which agents that it starts could have told it already.
- The local agent may read, stop and write to the agents of its plan without another question, because the person approved those.
  Once the person wrote to one themselves, reading that session needs their answer, because the plan doesn't cover what they
  talk about there.
- The plugin compares a plan with what its chat heard last, and adds what is new. The server keeps no list of news, so a chat that
  was closed for a while hears the newest state. The plugin notes what it told, and gives each update an ID that OpenCode
  takes once.
- Updates don't start the local AI while an agent is at work or waits for the person. It starts once all of them are done, and
  not when the person ended the plan. Two agents that keep it going stop at the plan's messages and hours.
