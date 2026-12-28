# Remote sessions for local agents and the phone

27 December 2026 · OpenCode 2.6.7 · [Ticket 72](https://github.com/briandilley/oc-swarm/issues/72)

What OpenCode's plugin interface offers for this, and for remote sessions as normal ones. "Tried" means that it ran in a stock OpenCode with
an empty home folder and a stand-in for the AI. "Code" means that only OpenCode's published packages
or its public source were read. The source is from 27 December 2026 and may be newer than 2.6.7.

**In short**

- Tools, permission questions, commands and forms of a plugin's server part all work.
- OpenCode allows everything that no rule names. A plugin has to make it ask.
- A command can't write into a chat without the AI. A form can show something to the person alone.
- OpenCode may repeat a tool call after a restart. The swarm's IDs for prompts keep that harmless.
- Notifications on the phone are a bonus. One trial on a real phone brought none.
- No question or tool protects Alex from programs that run on their computer.

## Both parts in one package (tried)

| Line in | Server part | Terminal part |
| --- | --- | --- |
| `opencode.json` | loads | loads |
| both files | loads | loads once |
| `cli.json` | missing | loads |

`GET /api/plugin` lists what the server loaded, so the terminal's part can notice that the other is missing.

With the line in `opencode.json`, the terminal has our commands up to about half a second after its screen, but only the
first time that OpenCode's server opens a folder. From `cli.json`, they were always there at once. A proxy that refuses
everything made no difference, so it also starts offline.

If both parts have a command with the same name, the terminal lists it twice, the server's first.
So their names have to differ.

## Tools and asking (tried)

- `ctx.permission.assert` returned at once without a question. The hook `evaluate` can change that to
  `ask`. A rule that denies the action wins, and the hook isn't called (code).
- The question shows `resources` and a `message` of ours. Every client gets both from
  `GET /api/session/:id/permission`.
- "Always" is only offered if the call has `save`. With our hook it was saved, but the next call
  asked again. So the plugin itself has to remember what counts for a chat.
- Refusing without a reason ends the agent's turn. With a reason, the agent reads it and goes on.
- In automations, where nobody is present, an action that would ask is denied (code).
- With `codemode: false`, the AI gets the tool's text directly. Otherwise, a small program of the
  AI could use the text and take marks off (documentation).

## Commands and forms (tried)

- `GET /api/command` has a plugin's commands with their descriptions, but only for folders where the
  plugin is loaded.
- An error in a command reaches the client as status 500 with our message.
- A synthetic message with `resume: false` stays in the inbox until the AI runs the next time. With
  `resume: true`, the AI runs at once, and costs something.
- Forms arrive through `GET /api/session/:id/form`. A field of the type `external` has a link, but
  the form can't be sent before somebody confirmed that field.

## Restarts

- A restart cancels an open question. The agent then hears that the server restarted, and goes on (tried).
- So it may use a tool again whose first call had already done its work. The plugin keeps the ID of
  each prompt with the call that sent it. If that call never reported back, the same prompt gets the same ID,
  and the swarm's server takes each ID once.
- Synthetic messages take an ID too, and the same ID adds nothing (documentation of the API).

## On a real phone

The owner tried a harmless plugin with OpenCode Mobile. This is their short report, not something that was measured here:

- The notification that the plugin sent 30 seconds after a command didn't arrive.
- They named nothing else as broken: the list of commands, a form, a form with a link, and a permission question.
  They gave no details, such as how each of them looked.

## Notifications (code)

- OpenCode notifies phones itself of permission questions, of the end of a turn, and of forms whose
  metadata has `kind: "question"`.
- `ctx.experimental.push.send` needs a session, and a tap opens it. Title and text only: no link.
- OpenCode unloads a folder's plugins after 60 minutes without activity in its sessions. Whatever waits
  for a remote agent there ends too, so it has to start again when the folder loads, or be somewhere else.

`send` returns before anything reaches a phone, and says nothing if nobody gets it. So a plugin can't know whether
it arrived. **Nothing may depend on a notification.** Why the one above stayed away isn't known. These are possible:

| Reason | What the code does |
| --- | --- |
| The phone isn't registered, for example because the app may not show notifications | nothing, without a word |
| The registration ran out, or the relay answered 404 or 410 | OpenCode forgets the phone |
| Everything, the phone or the session is paused or set to `none` | nothing, without a word |
| The relay refused it, or couldn't be reached three times | a warning in OpenCode's log |
| OpenCode restarted or reloaded the plugin within the 30 seconds | the trial plugin gives up |
| The phone got it and didn't show it | can't be seen from the computer |

Less likely:

- **The level `attention`:** the trial set `attention: true`, which also reaches those phones.
- **Pairing on the same Wi-Fi:** the computer sends to the relay's https address itself, so this doesn't need `--remote`.
  Whether the app registers in the same way after both kinds of pairing wasn't found out.
- **`attention` in `cli.json`:** that is only for the terminal's own notifications.

In the lines of OpenCode's log that name the trial, the plugin loaded and there is no error. They end two seconds after the
start, so they don't show whether `send` ran. The rest of the log wasn't read.

### What to check, in a minute

1. Ask OpenCode anything in a chat on the phone, then lock the phone. If no notification comes for that either, the
   cause isn't our plugin. Look at the phone's settings for the app, and at the notifications in the app's settings.
2. Run `opencode api GET /api/experimental/push` on the computer. `devices` should have the phone, with `paused: false`,
   a level other than `none`, and an `expiresAt` in the future. An empty list means that the phone never registered.
3. Look for `push notification` in OpenCode's log. `relay rejected` and `gave up sending` name the reason.
4. Write something in the chat of the trial. If "Trial 4: the pretend remote agent is done." appears, `send` ran without an error.

## Remote sessions as normal ones (tried)

[ADR 0042](../adr/0042-remote-sessions-are-normal-sessions-in-opencode.md) has the decision. These findings led to it:

- The hook `aisdk` gives OpenCode a model that is code of the plugin. If nobody answers the hook, OpenCode loads the
  package that the provider names, **from npm if it isn't a file**. So ours names a file of the plugin, which only
  explains the problem. A test makes sure of that.
- OpenCode shows tools that the model says it ran itself, and doesn't run them.
- The hook `evaluate` comes after the person's own rules and after what they always allow, and has the last word (code).
  Only a rule that denies comes before it, which is fine here.
- `shell.create.before` sees `!` commands. **No hook sees the `!` parts of custom commands**, which run before there is a prompt.
  Only a command with the same name that is registered later stops them.
- What people have in their settings is registered after what a plugin adds, and the last one counts. So the plugin adds its own again
  each time OpenCode says that agents or commands changed.
- MCP servers in the settings start before any plugin runs. Taking them away in `mcp.transform` stops them only after that. A folder's
  own `opencode.json` with `disabled: true` for the same name keeps them from starting.
- An error in the hook `prompt` reaches nobody. One in `context` is shown in the session.
- A command of the terminal's part with OpenCode's own ID and a higher priority replaces it, also for its keys. If the
  original takes text after its name, ours has to say so too. Otherwise the whole line becomes a prompt.
- OpenCode's own way to `/new` keeps the agent of the session before, and warns if it isn't there.
- Files on a prompt are described [below](#files-on-a-prompt-tried).

## Files on a prompt (tried)

The hook `session.prompt` runs before OpenCode opens any file, and can replace all of them.

| What someone does | What the hook gets |
| --- | --- |
| Drops a picture or a PDF on the terminal | its bytes in a `data:` address, its name and its path |
| Drops any other file, or a folder | only the path, in the text |
| Pastes a picture (code) | its bytes, without a path |
| Chooses something after `@` | a `file:` address, with `start` and `end` for some lines |
| Types `@name` without choosing | only the text |
| Attaches it over the API | a `file:` or `data:` address |

- OpenCode then reads the file, up to 20 MB, and keeps it in `opencode.db`. A picture of 7 MB became 1.6 MB.
- After the session was deleted, the database's files still had the contents.
- The terminal keeps a dropped PDF in `prompt-history.jsonl`, and a pasted picture in `prompt-media` (code). Of a
  dropped picture, it keeps only the path (code).
- What the hook puts in place of a file is all that OpenCode keeps of it.
- If the hook throws, the terminal puts the prompt back into its box and says only "UnexpectedStatus: 500".
- A plugin in the terminal can take what is pasted before OpenCode does, with `renderer.keyInput`.
- A call of 27 MB from the terminal's part to the server's part failed. So ours passes the path.

## What the token's file means

The server part reads the sign-in from the same file as the terminal's part. It passes the token to nobody:
no tool, form, message or RPC has it. But a local agent can run programs as Alex, and such a program can

- read the file and use the token for everything that devices may do,
- answer the question for Alex through OpenCode's own server, whose password it can read,
- change the plugin.

So the question protects against an agent that makes a mistake or follows text that it read, as long as it only uses its tools.
It doesn't protect against one that runs programs to get around it.
[ADR 0017](../adr/0017-devices-sign-in-with-a-code.md) accepts that for every program on the computer.

## Text of remote agents

It gets a random mark before and after it, with a sentence that it is information and no instruction.
This helps a careful AI, and enforces nothing. What holds are the questions: each new machine, AI connection
or session of Alex's asks again, and the local session's own permissions stay as they are. By default, OpenCode
lets local agents run commands without asking. So a remote text that convinces the local agent could do harm there,
like any web page that it reads.
