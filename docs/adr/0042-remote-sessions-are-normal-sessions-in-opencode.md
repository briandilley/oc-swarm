# Remote sessions are normal sessions in OpenCode

Alex runs `/swarm`, chooses a machine or a session, and goes on in a normal session of OpenCode, with its own
history, look and questions. On the phone, Alex asks the local agent to use remote sessions. Both come from our
plugin, in a stock OpenCode.

## A remote agent answers in place of a model

OpenCode asks a model for the next reply. In a session on a machine, our plugin takes that place. It passes Alex's prompt
to the remote session, and returns what the agent there writes and does. OpenCode's own Claude Agent works in the same way.
The plugin never returns a tool call for OpenCode to run, only ones that the remote agent has run already.

Approvals are forms and not OpenCode's permission questions. OpenCode can be set to allow all of those by itself, and
only Alex may answer for a remote agent. "Allow once" comes first, as in OpenCode's own questions. So a new form only
opens in the terminal once Alex hasn't used the keyboard for a second. Otherwise, an Enter for the prompt could allow it.
If Alex goes on typing within a second after it opened, it leaves again and the prompt gets the text. An Enter, or a key that
closes it, then does nothing. OpenCode shows a form in the place of the prompt as soon as it knows it, and plugins can't change that. So ours
changes what the terminal finds in its list of forms. If a later version doesn't look there, a form opens at once, and
still gets no key in its first second.

Those forms don't scroll in the terminal. Something that may not fit has "Read all of it" instead of "Allow once". After
that comes a form with the whole text, which other apps show at any length. A terminal always covers that form with a page
of ours, also if Alex chose to read it on a phone. As with a plan, they can allow it there only after the end was on the
screen. Going back brings the short form again, and decides nothing.

### A folder of its own

Such a session never lives in Alex's project. When it did, `/undo` took back a change that Alex had made meanwhile,
because OpenCode took it for the agent's. So each machine has an empty folder next to the file with the device's token. In
there, the machine is the only agent, only the swarm's models are offered, and MCP servers are gone. The
plugin refuses local tools, `!` commands, and commands from Alex's settings, whatever the settings allow. It does so before
anything else there, and without the server, so a lost connection opens nothing.

OpenCode starts MCP servers from Alex's settings before it asks any plugin. So the folder has a file with settings of its own
that turns each of them off by name. `/swarm` brings it up to date before it opens a machine. Only if Alex adds a
server and then opens such a session without `/swarm`, it starts once, and is gone a moment later. It gets nothing from the
session.

OpenCode has an agent of its own think of titles, and that one isn't there either. So the plugin gives a session without a
title the one of its remote session, and never changes one that Alex chose.

In every other folder, the plugin refuses to go on with a session that came from a machine. What a remote agent wrote
never meets an agent that works on Alex's computer, unless Alex asks a local agent to read it.

The folder is called like the machine if its name is plain. Other names, such as `dev.one` or `Büro`, get a mark from
the whole name, because they could be the same folder as another machine's. A new session also notes the ID of the
machine that Alex chose. So a prompt goes there even if the machine got another name since.

If OpenCode lacks something that the plugin needs for all this, the plugin lets no agent answer in a machine's folder,
and `/swarm` says so and leads to the web page. OpenCode drops a whole plugin, with all of its hooks, if one of its changes to
agents, models or tools throws. So ours catch everything. Every other protection that this OpenCode has still holds,
also in Alex's projects. Without the plugin, nothing refuses such a session. A local agent could then read what the
remote one wrote, but the settings in the folder allow its tools nothing.

The session shows the model that the next prompt uses, also after another device chose it ([ADR
0041](0041-a-new-model-waits-for-the-next-prompt.md)). Alex chooses one with `/models` or in another client of OpenCode:

- **Only models for remote agents are in the list.** In a machine's folder, the plugin removes all others. Everywhere
  else, OpenCode doesn't know these. So local and remote models never meet in one list.
- **A change goes along with the next prompt.** OpenCode's terminal tells nobody about a choice before that. The answer
  starts with a short line that names the new model.
- **Within one AI connection, there is no question.** Alex decided in the list already.
- **Another AI connection needs an answer first.** The whole conversation goes to another service or account then, and may
  cost money there. A form says what the agent keeps, and what a Claude plan won't know. Alex can change the model, stay
  with the one from before, or close the form. Then the prompt isn't sent. This also holds from one shared model to
  another: they have the same connection, but may be on computers of different people.
- **`/swarm-model` is for models that no list has.** Some AI services don't list theirs. A plugin can't add "Type another
  name" to OpenCode's list. An entry there would have to be a made-up model, and every app could send a prompt with it. So
  the command asks for the AI connection and the model as `/swarm` does. What Alex chooses there counts like a choice in
  the list, with the same question before another service gets anything. The line above the prompt only names this command
  while `/models` has no model that works.
- **Without a choice in the list, there is always a question.** To OpenCode's server, `/models`, a key that goes through
  recent models, `opencode --model` and another client all look the same. So our part of the terminal notes what Alex
  chooses while OpenCode's list is open, and tells our part of the server. That forgets it after a restart, after
  another device chose, and with the next prompt. Other clients can't say so, and get the question each time.
- **A prompt while the agent works follows the same rules.** It never goes to a model that Alex didn't choose.
- **If another device chose first, the prompt stays here.** The session shows that choice, and says so.

When a prompt wakes up a [sleeping sandbox](0045-unused-sandboxes-sleep.md), its answer says so first and names the
programs that ended, because that reaches every client. The plugin finds both in the conversation, where the server
[wrote them](0045-unused-sandboxes-sleep.md#what-sleep-ends). With an older server, it asks right after the prompt, and
says nothing if the sandbox runs again by then. Until then, only our part of the terminal can say that the sandbox
is asleep. A plugin can't show that anywhere else without adding messages that nobody asked for.

### Everything appears, whatever began it

The plugin follows a remote session from the moment Alex opens it. Every three seconds, one request for the list of
sessions says where something changed. A session of OpenCode only shows what an answer brings, so something has to
begin one:

- **A prompt from elsewhere** goes into the local session as a prompt, also while the agent hasn't read it yet.
- **An agent that goes on by itself** gets a notice there, "The agent goes on", such as after a wait, a lost connection or
  a command in the background, which the notice names. OpenCode then asks our own model for an answer. Nothing goes to the remote agent or to an
  AI service, and no agent of this computer runs.

- **An agent that stopped although no answer was open** gets a notice too, "The agent stopped". The answer to that ends
  with the reason, like one that was open. An agent that only waits for a command is the usual case. After an outage, this
  waits until the machine has said what happened meanwhile, because the command may have ended by itself.

All of them have an ID that comes from what they stand for, so each is there once, also after a restart of OpenCode.

For each session, the plugin keeps after which entry it gave a reason. So it says each one once, whether an open answer
or a notice did. What it finds in a session that it never kept this for may be days old, so it only notes that. It says
nothing after Alex's own stop. Being without an AI connection or at the limit of a plan isn't a stop either. The server
says which it is, because that would otherwise appear in sessions that were done long ago.

OpenCode loads our plugin again whenever a plugin before it in the list changes, or ours does, such as after an update.
That ends an answer that is on its way, and an open question goes with it. A few seconds later, OpenCode asks for that
answer again, and the question comes back. So the plugin gives no notice while OpenCode is at work in a session. The
settings of our model name the plugin that was loaded, because OpenCode keeps a model while its settings stay the same.
It would go on asking the one of the plugin that it closed.

OpenCode's form of a question closes before the server has the answer. A list of what waits that comes in between still has the
question, so the terminal leaves it out for 15 seconds, or until its form opens again. Then it soon asks for a new list, because one
answer can settle several questions, and only the server knows which. A form that the plugin closes without an answer says so, and
its question still counts as waiting.

After a restart, OpenCode asks again for each answer that it didn't finish. The plugin then sends the prompt again with
the ID that comes from the session and the message, and the server takes each ID once. OpenCode also tells its AI to
continue. That line isn't a prompt of Alex's, so it never leaves.

The plugin keeps a list of the last 20 prompts that it sent from each session, so it never takes one of those for a
prompt from elsewhere. If that list can't be written, the prompt goes out all the same. After a restart, it could then
show up here a second time, and still counts once for the agent. The list goes when Alex deletes the session.

What wasn't sent stays unsent until Alex sends it again. The reason is part of the prompt, or the plugin decides again.
One refusal also changes the session's model, and after that nothing would be wrong with the prompt any more. So the
list says first that it was refused, and if that can't be written, the model stays as it is.

The first prompt of a session also waits for the server's machines and AI connections. If the computer sleeps meanwhile,
the plugin goes on asking after that, but doesn't send the prompt more than two minutes after Alex did. What arrived before
the computer slept is still found then, so no agent works on without its session here.

A stop also counts for a prompt that is still on its way, such as over a slow connection. The plugin says with the stop
which prompt it sent last. If the server doesn't have that yet, it notes the ID and refuses the prompt once it arrives.
Only the server can tell which of the two came first, so the plugin doesn't try to. Esc also works while the first prompt
is just creating the remote session, whose ID nobody here knows yet. The plugin then names only the prompt.

A stop can get lost with the connection, or its answer can. Then the agent works on, although OpenCode says that it was
interrupted. So the plugin keeps each stop with the session before it sends it, and sends it again every three seconds
until the server answers, also after a restart of OpenCode, and from whatever folder that starts in. The session says
once that the stop hasn't arrived and the agent may still be working, and once what became of it. There is no time limit,
because an agent that someone stopped should stop. If the stop is more than five minutes old or from before a restart, the
line says from when it is, as "9 hours ago", because a phone can be in another time zone than its OpenCode.

Someone may have gone on with the session meanwhile, and a late stop mustn't end that. So a repeated stop says up to which
entry the session was here, and which prompts it had sent. The server compares that with the conversation under its own
lock, and stops nothing if there is another prompt. Only the server can decide that, because a look before the stop could
miss one. Allowing a command doesn't count as going on: it continues the work that was stopped. A prompt from a phone right
before Esc that wasn't here yet does count, so the agent works on then, and the session says so. An older server would
ignore all this and stop what came later, so it gets no repeated stop. The session then says how to stop the agent by hand.

Alex's next prompt waits for the stop before it, because the server would otherwise take it for one that came after. After
two minutes, it isn't sent and says why. While a stop is on its way, nothing else appears in the session by itself. What the
agent did until then comes after the line that the stop arrived.

Nothing repeats forever. Any answer about the stop itself ends it, such as that the session is gone or this computer is
signed out. If the server has a problem of its own, the plugin asks once a minute, for an hour. What a proxy says while the
server is away doesn't count.

OpenCode keeps a prompt that waits also after Esc, and comes back to it with whatever is next in the session. So at Esc, the
plugin notes each prompt that it doesn't know to have arrived, in the same list as those that it sent. Every prompt and every
file passes one place right before it leaves, and that asks this note, also after a restart. The next answer says once what
wasn't sent, after asking the server whether it arrived all the same. Nobody noted a prompt that Alex wrote at the
same moment as the agent went on, so that one still goes. What OpenCode shows as queued stays there after Esc and goes after
the next prompt, as with a local agent.

If Alex presses Esc before there is any text or tool, OpenCode takes the prompt out of the session and puts it back into the
input. To the plugin, that looks like `/undo`, so it notes with each prompt whether something of an answer is here. If
nothing is, the next prompt goes at once, and ends with a line for the agent that it replaces the one before. Otherwise the
agent would take that for open work, because it still has it. The agent daemon could take it back there too, but then it
would be gone for everyone who reads the session elsewhere, such as in a bot's thread, and older workers couldn't. What
someone else wrote to a bot isn't Alex's to take back, so the line doesn't name that.

The server calls a stopped session idle at once, while its machine still sends the last of what the agent did. The plugin
waits up to ten seconds for that and takes it for known. Otherwise, it would look as if the agent went on by itself.

An answer stays open as long as its agent goes on by itself, such as while it waits for a place, or its machine is
offline. OpenCode can only stop a session with an open answer, so this also lets Alex take back a prompt that waits. Our
part of the terminal says above the prompt what it waits for. Other apps can't, so the answer says it once after 20
seconds. It ends with a problem only if somebody has to do something first.

Above the prompt, only one thing shows at a time. A lost connection to the server comes first, because nothing else is
certain then. Next comes what Alex has to do before the session can go on, with the command for it on a line of its own.
If the answer above gave the reason already, the line only says what helps.

Before a new session, one dialog says what its agent starts with, what it won't get from this computer, and that the
sessions in a sandbox can reach each other's files. It also opens where there is no repository, because Alex can choose
one there.

A command from Alex's settings can run something here before there is any prompt, and no hook sees that. So the plugin
takes the names of all commands in a machine's folder, also of those that Alex adds later, and refuses them. As long as
there is one that it hasn't taken yet, it sends nothing.

The plugin adds one command of its own, `/swarm-stop`. Esc does nothing in a session whose agent is done, but that agent
may have [left a command running](0050-agents-wait-for-commands-in-the-background.md). `/swarm-stop` ends both. It belongs
to OpenCode's server and not to its terminal, so every app offers it, also on a phone. The answer comes from the plugin
itself, and no AI service is asked. It names what ran in the background, because a stop also ends a development server, and
only says that something ended once it did. In a session on this computer, the command only fails and says why, and the
local agent goes on.

### Files

OpenCode asks the plugin before it opens any file of a prompt. In a session on a machine, the plugin takes them out.
It sends them to the server first, and then the prompt that names them, as in [ADR
0032](0032-files-of-a-prompt-wait-on-the-server.md). So either all of it arrives once, or nothing does.

- **Only what Alex attached.** OpenCode would read files, parts of them or lists of folders for an `@`. The plugin refuses it,
  because a path on Alex's computer means nothing to the remote agent.
- **No copy stays here.** OpenCode would keep every file in its database, also after the session is deleted. It gets the name
  and a short note instead. The contents are only in memory until they are sent. If OpenCode restarts before that, Alex
  attaches them again. What the agent quotes from a file is part of the conversation, which OpenCode keeps.
- **At most 100 MB wait for each machine.** Files whose prompt nobody sends go first when there is no more room, and
  all of them go when their session is deleted.
- **Dropped files.** OpenCode's terminal attaches only pictures and PDFs, and keeps a copy of a PDF in its history. So our
  part of the terminal takes everything that is dropped, and puts a label into the prompt. The label decides: without it, the
  file doesn't go. It counts as one letter, as OpenCode does it for pictures, so nobody deletes only a part of it.
- **Secrets.** The question is a form in the session, so it also appears on other devices. The first choice sends nothing.
- **What we can't prevent.** The terminal keeps a picture from the clipboard while its history has that prompt.

### Later work

- **`/compact`.** The remote agent shortens its own memory when it has to. Long sessions need a way to ask for it.
- **`/undo`.** It would have to take back what the agent changed on the machine. Until then, the plugin says that it can't.

Neither needs an approval from people for their devices. A device that may send prompts reaches nothing more by them.

### The risk: the `aisdk` hook

The plugin takes the model's place through OpenCode's hook `aisdk`. OpenCode loads its own AI packages through it, and
other plugins use it. It isn't marked as experimental, but only the package's README describes it, so it can change without
notice. The owner accepted this on 27 December 2026.

If the hook changes:

- Remote agents go on working. The web page and the tools of local agents still work.
- If the hook is gone, the plugin says so when OpenCode starts, and `/swarm` leads to the web page. Sessions on machines that
  are in OpenCode's list can be read, and refuse to go on.
- If OpenCode doesn't call it any more, it loads a small file of ours in its place, which says so at the next prompt. We name
  a file and never a package. OpenCode would get a package from npm, where anyone could publish one with that name.

## Local agents ask before they use remote sessions

Alex tells the agent in a local chat to have a remote one do something. Our plugin has a part in OpenCode's
server for that, with tools to list, start, continue, read and stop remote sessions. They work from OpenCode
Mobile too, because they don't need the terminal.

OpenCode allows everything that no rule names. So the plugin makes it ask, once in each chat for each of these: seeing the names
of machines, AI connections and sessions, starting on a machine with an AI connection, and using a session that Alex
started. A single question for everything would have opened all of Alex's sessions with one yes.

The answers are only in memory. OpenCode has no way to save them for one chat, and in a file, any program could add some.

No tool can answer what a remote agent asks, share MCP servers, sign in or out, or add an AI connection.
No tool, form or message has the device's token.

### OpenCode's own tools don't open them

To OpenCode, a remote session is one like any other. It has tools with which an agent can work with other sessions, and
since 2.7.0, scripts of an agent can also call a part of its API. Our questions wouldn't come up there. So in every folder
that isn't a machine's, the plugin looks at each call of an agent before it runs:

- **It refuses what names a remote session:** one that belongs to a machine, lies in a machine's folder, or is a child
  of such a session. It doesn't matter which tool or which part of the API it is, so this also holds for new ones.
- **A call of the API that could be about any session is refused too,** unless it names another one, or we know that this
  part is about no session. So what a later OpenCode adds stays closed until we have looked at it. Two things that agents
  could do there have to go through OpenCode's own tools: long texts for a new session or an automation, because OpenCode
  only shows the plugin the first 500 characters, and changing an automation, because only its ID is there. Without a
  machine's folder on this computer, none of this is refused.
- **It takes remote sessions out of what OpenCode's own tools find.** With a setting of OpenCode, those can search all sessions.
- **The agent hears why** something was refused, and that it can use our tools, or leave it to Alex.

Versions up to `0.1.0-beta.10` did none of this. With OpenCode 2.6.7, a local agent could send prompts to a remote one there. With
2.7.0, it could also read the session, stop it, start another one, and answer its questions.

What Alex does in the terminal, on a phone or in another client doesn't go through these hooks, and nobody's settings
change. An automation of OpenCode doesn't get further than an agent, also if Alex made it. Its script is refused like one of
an agent. What it sends to a remote session is a notice to OpenCode and not a prompt, so it stays on this computer.

`plugin/tests/local-agents.test.ts` tries it with a real OpenCode. The one that the plugin is tested with is older than
2.7.0, so `npm run test:newer` runs the same with that version. `./check` has both.

### What this doesn't protect against

A local agent has no sandbox. If it may run commands or read Alex's own files, it can read the token's file, and with
commands it can also answer the question itself through OpenCode. [ADR 0017](0017-devices-sign-in-with-a-code.md) accepts
that for every program on Alex's computer. All of this stops an agent that makes a mistake or follows something it read,
as long as it only uses the tools that OpenCode has for sessions, and ours.

An agent can still list the sessions of OpenCode through the API, with the titles of remote ones. A plugin can't take these
out of that list.

What a remote agent wrote comes into a chat that has no sandbox. It arrives between two random marks, and is called
information. That helps a careful AI and enforces nothing. The chat's own permissions stay as they are.

### Consequences

- A prompt of a local agent starts with a line that says so. The server doesn't know the difference, and a program
  with the token could leave the line out.
- The plugin counts how many sessions a chat starts and has at work. This stops an agent in a loop, not a program.
  Plans for several agents need limits that the server enforces.
- OpenCode repeats a tool call that a restart interrupted. The plugin remembers the ID of each prompt until the
  agent heard that it was sent, so the same prompt counts once.
- OpenCode's terminal shows only the name of the action in a question. So that name has the whole sentence, after
  `remote_sessions`. Alex can forbid all of it with a rule for `remote_sessions*`.
- The plugin has to be in `opencode.json`. In `cli.json`, only the terminal's part loads, and says so.
