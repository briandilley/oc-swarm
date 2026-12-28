# A new model waits on the server for the next prompt

Alex can change the model of a remote session at any time, or have it go on with another of
their AI connections. The agent keeps its conversation, files and sandbox.

OpenCode picks the model again for every step. If the daemon heard of the change at once, a turn
would go on with another model halfway, and with a key that its subagents may not use. So the
choice waits on the server, in `next_models`. The session keeps its model until the agent and its
subagents have nothing to do and the server hands on the next prompt. Then one transaction
changes the model and adds a line to the history.

A prompt that Alex sends after the choice waits for the same moment, and the session shows that.
Without a new choice, a prompt still reaches the agent while it works, as before.

A subagent that ends has the agent start again, to read its result. The daemon says that the
subagent is done a moment before that. So the server waits half a second then, and after a prompt
arrived, before it changes a model. The turn that starts still belongs to the model from before.

We could have sent the choice to the daemon and let that wait. Then the daemon would need two
connections for a session, older daemons would need an update, and a choice made while the host
is away would have nowhere to go. Now a host only sees a prompt with another model, which every
daemon since protocol 27 understands.

## Once, or not at all

The server counts the choices of each session. A device sends the count that it saw. If that is
still right, the choice counts. If the same choice is already there, the answer got lost, and the
server says yes again. Otherwise another device was first, and Alex hears that and sees what it
chose.

## What the agent still knows

We tried this with the real daemon and stand-ins for Claude Code and the AI services, in both
directions and back:

- OpenCode has the conversation, and gives each service all of it: prompts, replies, tools with
  their results, and pictures.
- Claude Code gets what it hasn't seen as text in front of the next prompt. That leaves out what
  the other service's model thought. The other way round, a Claude model's thoughts go along.
- If the conversation is too long for the new model, OpenCode replaces its older part with a
  summary. If even that fails, the session says so, and Alex can choose again.

## What a client does

People change the model in OpenCode, with whatever fits there. That is up to the client, but it
has to do this:

1. **Read the session** with `GET /api/device/sessions/{id}`. `aiConnectionId` and `model` are what
   the agent uses now. `next` is what the next prompt gets, with the connection's name, or `null`.
   `choices` is how often someone chose. A server without `choices` can't do this, so offer nothing.
2. **Offer** the person's connections from `GET /api/device/ai-connections`, which has their usable
   plans too. Leave out those whose `machines` don't include the session's. The models of each are at
   `/ai-connections/{id}/models`. Offer nothing while the session's ChatGPT plan is `limited` in
   `/chatgpt-plans`, and never suggest a change because of a limit.
3. **Say what gets lost, before the change.** From any other service to a Claude plan: the agent
   won't know what the model before it thought. It keeps prompts, replies, results and pictures. For
   every change: if the conversation is too long for the new model, OpenCode sums up its older part.
4. **Send** `POST /api/device/sessions/{id}/ai-connection` with `aiConnectionId`, `model` and
   `choices`, the number from the session that the person saw. Never leave out `choices`: without it
   the server only replaces a connection that can't be used any more.
5. **Read the answer.** 204: it counts from the next prompt. Say so if the agent still works. 409:
   show the server's words and the session as it is now, and let the person choose again. Never
   send the choice again with a newer number by itself. After a lost connection, the same request
   with the same number is safe, unless the person chose something else since.
6. **Show the entry** `{ "type": "model", "model", "connection" }` in the history, where the change
   counted. `connection` is a name, which people choose, so show it as plain text.

A plugin from before this change leaves the entry out, and the rest of the conversation stays as
it was.

## Consequences

- Only devices can do this. In a browser, people can still only replace a connection that can't
  be used any more. The web page shows the model, what comes next, and where it changed.
- Someone else's AI connection looks like one that doesn't exist.
- Everything that changes a session locks the AI connection before the session. Otherwise a new
  model and a disconnect could wait for each other.
- If Alex disconnects a connection that they chose but didn't use yet, the choice goes with it. The
  same goes for a plan that ends because Alex lost access to its host, and for a lost encryption key.
  Prompts that waited for it are taken back with the reason. They never go to the connection from
  before, because they were meant for another service.
- The daemon forgets the key of the earlier connection with the change, unless another session
  there still needs it.
- At a limit of a ChatGPT plan, the server refuses a change, as
  [ADR 0033](0033-chatgpt-plans-are-each-persons-own-decision.md) says. Someone could still change
  before they reach it. We can't tell why they do that.
- Usage counts each answer for the model and the connection that gave it, because the daemon
  reports both for each answer.
