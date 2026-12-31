# The server counts how long agents work

An agent can go on for a night without anyone noticing, and use up a plan or money. Its owner hears of questions and of the end, but not of
an agent that does neither. **So the server counts how long each agent has worked since its owner did something, and tells them after 4
hours, and again after as many.** The agent goes on, because nobody asked for it to stop. People choose from 1 to 24 hours, or never.

## A look every minute

Once a minute, the server adds the time since its last look to every session whose agent is at work, in one change of the database.

We could have noted when work begins and ends instead. But about ten places in the server change that, and one that is forgotten would count
for ever. A look can't get stuck. It is exact to about a minute for each beginning and end, which is enough for hours.

- **A look counts at most two minutes,** so a server whose computer slept adds nothing for the night.
- **While the server is away, nothing counts.** It can't know what agents did then.
- **The time is in a table of its own.** A look only locks rows there, and leaves out those that someone else holds. So daemons never wait
  for it, and a prompt only for the moment that it takes.

## What counts as work

The agent works, or its subagents do, or it waits for its own command in the background. Not: a question to its owner, a prompt that waits
for a place or a sandbox, a place in line for a shared model, the pause before OpenCode tries again at the limit of a key, a stop, a host
that is offline.

After such a pause, the agent counts again once it writes something. The history doesn't say when OpenCode tried again.

A subagent that only waits at the limit of a key counts all the same. Of subagents, the server hears whether they are done, and not what
they do. So its owner hears of it too early, which is better than too late.

So "has worked for 4 hours" isn't the time on the clock. The web page says so where people choose the hours.

## Only the owner starts it anew

Their prompts and answers do, from any of their devices, and turning on work without asking if that answers a question. Nothing else does:
no prompt of a local agent, no message of another agent, no answer that the server gives in their place ([ADR
0074](0074-the-server-answers-for-agents-that-work-without-asking.md)). Otherwise two agents could keep each other going unnoticed.

Older plugins don't say when a prompt is from a local agent. The server takes such a prompt for the owner's.

In a session of a bot ([ADR 0079](0079-a-bot-belongs-to-a-person.md)), whoever may write in its thread starts it anew, because the bot works for
them too. The hours that the bot's owner chose count there.

Agents, daemons and hosts aren't told any of this, and no tool has a field for it. A daemon that someone took over can still hide its own
work, by saying that it is done or waits. It could always do that.

## Where people hear of it

In the ways that they already have, with nothing new to turn on: the line and the system notification of OpenCode, a badge and a line on the
web page, and notifications on phones ([ADR 0060](0060-phones-get-notifications-that-only-they-can-read.md)).

- **What was told is saved together with the time,** so a restart repeats nothing and loses nothing. Which phones still have to hear of it
  is saved too, and goes with the phone's sign-in, with the session, or once its owner writes there. If the server ends right after the
  service took a notification, that phone can get it twice. Noting it before would lose it instead if the
  server ends while it waits for the service. Twice is better than never. Other notifications aren't saved at all, so a restart loses them.
- **Agents that reach their hours in the same look** share one notification on each phone. If the first of them ends or gets a prompt before
  it was sent, the phone hears nothing of the others. OpenCode and the web page still show them.
- **OpenCode remembers which notices the person has seen,** for all of its windows on a computer. A session that is only on the screen of
  one of them doesn't count, because they may work in another. It does once they open it, or come back to that window.
- **OpenCode asks once a minute, at an address of its own.** In the list of questions, older plugins would say that the agent needs an
  answer.
- **Owners also hear of the sessions of their bots,** on the web page and in OpenCode, because bots run commands without asking at first, and their owners
  pay. A device only does if it may use those sessions, and if its plugin asks for them. An older one would open the session without saying who
  reads there. Phones don't, because they couldn't open the session.
- **The setting is only on the web page.** From a device, it would outlive the device's sign-in, and every device would need a new approval
  for that.
