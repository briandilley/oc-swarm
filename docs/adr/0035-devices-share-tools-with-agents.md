# Devices share tools with agents, and the server asks about them

Alex uses MCP servers on their laptop, such as Playwright with its browser, and wants remote
agents to use them too. Alex picks each one in OpenCode. Their agents then get its tools, such as
`shared_playwright_browser_navigate`. Our plugin runs the calls on the laptop. The laptop only
ever asks the swarm's server for work, so it opens no port, and the sandbox gets no new way out.

These tools act outside the sandbox. Someone has to allow the first use of each MCP server in
each session, for one call or for the whole session.

## The way of a call

1. While OpenCode is open, the plugin asks `/api/device/sharing/next` again and again. The server
   answers once there is something to do, or after 20 seconds.
2. An agent uses a tool. Its daemon tells the server on the connection that it has anyway.
3. The server checks that the session may work, and that the device belongs to the same person and
   is signed in. It asks the owner if they haven't allowed these tools for the session yet.
4. The server gives the call to the device once, and the result to the daemon.

What a device shares, and all inputs and results, are only in the server's memory. The session's
history has the call and its text, like that of any other tool, and only the name of a picture.
The logs and the audit log have none of it.

## The server asks, not OpenCode

[ADR 0016](0016-agents-ask-before-they-run-commands.md) has OpenCode ask in the agent daemon. That
is enough for commands, because they can't leave the sandbox. A shared tool can. If somebody took
over a daemon, it could skip its own question. So this is an exception: the server asks, and the
daemon has no part in it.

The question has a `kind`, so older plugins can't allow it. A daemon can't use that kind, and can't
answer or close such a question. It shows the device, the MCP server, the tool and its input. Long
inputs are cut there, and say so.

A browser can allow it, or the device that shares the tool. Any other device can only refuse.
Otherwise a stolen token of one device could use the tools of another. The server tells the device
which answer allowed a call and whether it was given there. The plugin remembers its own answers in a file next to the token, and
refuses a call that names one it doesn't know. So somebody who only has the token, on another
computer, can't have the plugin on Alex's laptop run its tools.

"Allow for this session" is for one MCP server of one device, and for exactly the tools it had
then. If a name, a description or an input changes, the session asks again. Subagents are part of
their session.

The question protects Alex from their agents, but not from other programs on the laptop. A program
that runs there as Alex can read the device's token
([ADR 0017](0017-devices-sign-in-with-a-code.md)). With that it can offer tools of its own that look
like Alex's, and answer the question that allows them. It can also change what the plugin
remembers. An agent then trusts what such a tool returns, and sends it whatever it has. Whoever has
the token can do that from elsewhere too, while no OpenCode shares from that device. Signing out the
device ends it.

If somebody takes over the swarm's server, it can use what is shared without asking. We accept
that, because the server already decides everything else. It can only reach what is shared at that
moment, and nothing else on the laptop.

An input with one of the person's AI keys in it, or with a login at GitHub, goes nowhere. The agent
hears why, and nobody is asked. Taking the key out would have the tool do something else than the
agent wanted, such as type "[key removed]" into a form. The same goes for messages to other agents.

## What the plugin runs

OpenCode 2.6.7 has no way for a plugin to use the MCP servers that it runs. One call is only for MCP
apps, and tools only run as part of a real local session. So the plugin starts copies.
It reads their commands from OpenCode's settings, with the values that OpenCode filled in.

- Before anything is shared, Alex sees the exact command, the file it comes from, the folder where
  it starts and the names of its settings. The plugin keeps a hash of all that. If anything is
  different later, it isn't shared until Alex chooses it again. So a project that has another MCP
  server with the same name doesn't get shared.
- The settings often have secrets. They stay on the laptop. The server and agents only get the
  name and the tools, and the plugin takes all values of the settings out of everything a tool returns.
- A copy also gets the environment that OpenCode has, because many need something of it to start.
  Only variables of OpenCode itself are missing. That environment often has keys and tokens of the
  shell. The plugin takes out the values whose names look like a secret, such as `GITHUB_TOKEN`, and
  passwords in addresses. It can miss a secret with another name.
- It finds secrets by their text, so a tool that encodes one can still give it away. Values with
  fewer than 6 characters stay, because they would match other text by chance.
- Each session has its own copy, which starts with its first call. It ends when it wasn't used for
  10 minutes, when a call is stopped, and with OpenCode. There are up to 4 on a device, and an unused
  one makes room for another. If OpenCode is killed, a copy ends because its input does. One that
  ignores this is ended by a small process that waits for the same.
- If a copy has other tools than Alex saw, such as after an update, it does nothing. The server
  gets the new tools and asks again.
- Signing in again is a new device, so nothing is shared there until Alex chooses it again.

Playwright's copy gets `--isolated`, so it has none of Alex's sign-ins. It also starts in an empty
folder, because agents could upload files from there, unless a project has its own version. An empty
profile is only certain if the plugin knows every option in the command, because some lead to Alex's own
browser. For anything else, it says that it can't tell whether a browser opens, and that agents might
act as Alex. Sharing that, or Playwright with the profile from the settings, needs another
confirmation, where "Don't share" is selected.

With a profile from the settings, only one session can use the browser at a time, because the
browser locks its profile.

Sharing doesn't work on Windows yet, and `/swarm-share` says so before anything else. The process that
ends a copy after a hard end of OpenCode needs `/bin/sh` and process groups, which Windows doesn't
have. It needs something like a job object there.

MCP servers at a web address need a sign-in for the plugin's own connection, a rule for which
addresses are allowed, and a question that names the address.
[ADR 0048](0048-shared-mcp-servers-at-a-web-address-have-their-own-sign-in.md) has all of that.

## No call happens twice

Nobody can know whether a tool did something before the connection broke. So nothing repeats a
call: not the daemon, the server or the plugin. A device says which calls it works on each time
it asks. If it doesn't know one that it was given, or was away for 30 seconds, the agent hears that
nobody knows whether it happened. The same goes for calls that a restarted server doesn't know. A
call that never reached the device certainly didn't happen, and the agent hears that instead.

## Consequences

- Sharing works while OpenCode is open on the device. There is no service in the background, and
  closing OpenCode ends it. If several are open, one of them shares. Agents keep seeing the tools
  for up to an hour, and a call says that the device is away.
- Stopping the session, no longer sharing, signing out the device and losing the machine end a call
  within about a second. What the tool did until then can't be undone.
- A device can share 8 MCP servers with 64 tools each and 256 KB of descriptions, and all devices of
  a person 100 tools, because some AI services refuse requests with more than 128. An input can have
  256 KB. A result can have 100,000 characters and 4 pictures, and 7 MB in all. A call takes up to 2
  minutes, not counting the time until somebody answers. There are at most 4 at once for a
  session and 8 for a device. All results together take up to 64 MB of the server's memory,
  and those of one person 16 MB. The server gives up on a result when nothing of it arrives for 30
  seconds, or when nobody waits for its call any more.
- The daemon makes pictures of these tools smaller in the same queue as all others
  ([ADR 0032](0032-files-of-a-prompt-wait-on-the-server.md)). They aren't files in the sandbox. If the AI
  service refuses one, the agent hears that, and has to use the tool again to get another.
- A question that nobody answers ends after a day. Claude Code would give up on the tool after about
  28 hours. We measured that it has no shorter limit for tools that OpenCode gives it.
- The audit log says that a person started or stopped sharing, but not what. It can't say more,
  because administrators can't know that a session exists. The person has a list of their own, with
  the time, device, MCP server, tool and outcome of each call. It goes back 30 days and ends with the
  person. Administrators can't open it.
- What these tools return is as untrusted as a web page. The agent that reads it still works in its
  sandbox and asks before it runs commands.
