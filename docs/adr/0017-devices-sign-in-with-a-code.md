# Devices sign in with a code and use only what is listed

Alex signs OpenCode in the way [OAuth's device flow](https://www.rfc-editor.org/rfc/rfc8628)
works. The plugin shows a short code, and Alex enters it on the server's page in a
browser that is already signed in. The device then gets a token of its own, which
appears next to Alex's browsers and ends the same way.

Typing a password into OpenCode would be simpler, but plugins and agents run next to it,
and a password can do everything Alex can. A link that returns to OpenCode by itself
needs an open port, and doesn't work when OpenCode runs on another computer over SSH.

A token in a file can be read by every program that Alex runs, including local agents.
So a device can only use what the server lists for devices, at addresses of their own
under `/api/device/`. Those never read cookies, and all others never read device tokens.
Anything new stays closed to devices until someone adds it to that list.

The list has what remote sessions need: Alex's machines, the names of Alex's AI connections
and their models, and starting, reading, continuing and stopping Alex's own sessions. It also
has what their agents ask, Alex's answers, and the files they changed.

Four more things join it, each with a change of its own: putting files from the device into
a session's sandbox, adding an AI connection with a key from the device, signing in to Alex's
own AI plans on a host or out of them, and sharing MCP servers. Those run on the device, so
agents that use them act there and not in their sandbox. People approve all four at once, so
that they do it only one more time.

Connecting accounts at GitHub came later, see [ADR 0084](0084-githubs-own-gh-connects-accounts.md).

So a program that reads the token can do everything with those sessions that Alex can do in
OpenCode. It can read them, start agents that spend Alex's money, and allow any command that
an agent asks to run. Asking first therefore protects Alex from agents, but not from other
programs on Alex's computer. What such a command can reach is limited by the sandbox and its
network rules, not by the question. The program can't take the AI keys from the server.

It could also add a connection with someone else's key. If Alex chose that later, the owner of
the key might see the work. A connection stays when the device is signed out, because Alex's
agents may use it by then, and the approval page says so.

And it could offer Alex's agents tools of its own that look like Alex's. Someone has to allow
them once in each session. But the program can answer that question too, as any other. So
this also protects Alex from agents only, and not from such a program.

We could have kept answers in the browser. But a remote agent often waits while Alex works in
OpenCode, and people who have to go elsewhere for each question soon allow everything for the
session. The answer is for one exact command, and OpenCode shows all of it first.

## Consequences

- Administrators manage the swarm in a browser. Their devices can't, whatever they run.
- A device can't see or end sign-ins to the swarm, change a password or approve another device.
  It can't rename or disconnect an AI connection that uses a key either.
- The approval page says what a device can do. When a later version adds something, that
  text changes too, and devices approved before must be approved again.
  A migration ends them, as it did when sessions, approvals, the four things above and shared
  models were added. A new version number alone doesn't, so each of the four has its own. Cloning a
  session's repository again didn't need that, because it only repeats what Alex asked for.
  Neither did asking whether one of Alex's prompts arrived.
- **For some things, only the new part needs an approval.** The server notes for each device which version of the approval page its person
  agreed to. A device from before stays signed in, and has its person approve it again once it wants to do something that a later page added. It
  keeps its sign-in and the tools that it shares. The first of these is changing how all new sessions work
  ([ADR 0074](0074-the-server-answers-for-agents-that-work-without-asking.md)). The second is using accounts at GitHub
  ([ADR 0084](0084-githubs-own-gh-connects-accounts.md)). The third is using the sessions of one's bots
  ([ADR 0079](0079-a-bot-belongs-to-a-person.md)), and the fourth is seeing the names of all repositories at GitHub
  ([ADR 0084](0084-githubs-own-gh-connects-accounts.md)). The page marks what is new for that device.
- Devices and the server update at different times, so both say which version they speak and
  refuse one that is too old. An old plugin must never allow a question that it can't fully
  show, so it leaves alone every kind of question it doesn't know.
- While OpenCode is open, the plugin asks every few seconds whether an agent waits for Alex.
  That counts as using the device.
- Codes last ten minutes and work once. A person can enter ten wrong ones in ten minutes.
  The server keeps only hashes of codes and tokens.
- A new sign-in link ends all of a person's devices once they use it. A new password that they choose
  themselves doesn't, see [ADR 0040](0040-passkeys-belong-to-one-address.md). Otherwise they stay signed in until they
  aren't used for 30 days, so people set them up once.
- The plugin keeps its token in a file that only the person's own account can read. A
  system keychain would protect it better, but needs a different one for each system and
  often doesn't work over SSH.
- Someone can still be talked into entering a stranger's code. The page warns about that,
  and has no link that fills in the code.
