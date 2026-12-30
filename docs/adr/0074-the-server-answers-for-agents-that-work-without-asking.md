# The server answers for agents that work without asking

Agents ask before each command ([ADR 0016](0016-agents-ask-before-they-run-commands.md)). That protects people from mistakes, but someone
who has to answer fifty times stops reading. So the owner of a session can choose that its agent works without asking, and that all their new
sessions begin like that. The sandbox stays what it is: it decides what an agent can reach, and no question ever did.

**The agent's daemon knows nothing of this.** It asks before each command as always. The server saves the question together with the answer
"once", and the daemon hears that at once, like an answer of the owner.

The daemon could have stopped asking instead, which saves a round trip for each command. We didn't do that, because:

- **There is one place that decides.** The setting is in the server's database, like the answers. A daemon would need its own copy, and
  that could be old after a restart, a restore, or while the host was away. An agent could then go on without asking after someone turned it off.
- **Turning it back counts from the next command,** also for an agent at work, because each one still passes the server.
- **The conversation says what ran.** Commands of subagents are only in the session because they ask. Without questions, they would leave no trace.
- **It works with every host.** Neither the worker nor the daemon needs an update.

This makes each command a little slower. And if a host loses the server, its agent waits before its next command, as one does that asks.

## What still asks

- **Tools that people share from their own devices.** They reach outside the sandbox
  ([ADR 0035](0035-devices-share-tools-with-agents.md)).
- **Kinds of questions that the server doesn't know.** A newer daemon may ask about more than running something.
- **What isn't a question of a remote agent:** plans, a local agent that wants to use remote sessions, files with secrets, another model.

An agent that is being stopped gets no answers. A command that is too long to show is refused, as before.

## Who can turn it on

Only the owner of the session, in a browser or on a device. No tool of an agent has a field for it, and nothing that a sandbox or a daemon
can reach changes it. A session that a local agent starts gets what the person wants for new ones, and the question before that says so. If
that says the agent asks first, the device sends that along, so that a change in between can only make it more careful.

- **An older device can change single sessions,** because it can allow each command already ([ADR 0017](0017-devices-sign-in-with-a-code.md)).
  The default for new sessions outlives a device, and counts for sessions that start elsewhere. So a device needs an approval that names it.
- **An older plugin's question before a local agent starts a session doesn't say how it works.** The session still follows the default, which
  its owner chose after they read what it means. Only an updated plugin says it there.
- **OpenCode Mobile can't turn it on.** It has no button to turn it off again. The conversation there says that it's on, with a link to the
  web page.
- **Administrators can turn it off for a machine.** Then all agents there ask, also those at work. If they allow it again, nothing
  goes on without asking by itself. They can't turn it on for anyone.

## What people read first

What this means depends on the machine, so the text has three parts: in general, for the normal network, and for sandboxes directly on a host. **The
server has the texts, and remembers for each person which version of each part they read.** So they read a part once, wherever they are, and only
again after its version went up. After that, a choice counts at once, and one line says what the agent can reach.

- **Nothing changes before all parts that fit are read.** The server answers with the missing ones instead, and takes only versions that it has.
- **The default doesn't count where a part is unread.** Such as on a machine of a kind that is new to that person, also if a phone or a local
  agent starts the session. The session then asks first and says why.
- **If a machine gets the normal network,** sessions of people who haven't read that part ask again.
- **A new version of a text changes nothing for sessions that work already.** Their owner decided about those.
- **A plan shows the text each time,** because it's part of what someone approves there
  ([ADR 0051](0051-the-server-starts-the-agents-of-a-plan.md)). An approval that names no agents means that all of them ask. So an older plugin
  can't start one that does something else than it says.

## Consequences

- **An agent that asks is only as safe as its neighbors.** All sessions in a personal sandbox share its files, so one that doesn't ask can change
  what another one runs. In a plan, one that asks can also send messages to one that doesn't. The guides and the plan say so.
- **Subagents could fill a session.** The server keeps 5 MB of what they run in full, and after that the first 500 characters of each and its length. For
  the agent's own commands, it only marks the tool, because the conversation has the command already.
- **The audit log has the default of a person and the switch of a machine,** but no sessions, because it never says that one exists.
- After a restore, a session works without asking only if its machine still allows that.
- A program that has a device's token can turn this on, as it can answer every question. This protects people from agents, not from other programs on
  their computer.
