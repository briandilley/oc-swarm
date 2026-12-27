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
and their models, and starting, reading and continuing Alex's own sessions. So a program that
reads the token can read everything in those sessions, and can start agents that spend Alex's
money. It can't take the AI keys, and an agent it starts still works in a sandbox and asks
Alex before it runs a command. A device can't answer that yet.

## Consequences

- Administrators manage the swarm in a browser. Their devices can't, whatever they run.
- A device can't see or end sign-ins, change a password, change AI connections or approve another device.
- The approval page says what a device can do. When a later version adds something, that
  text changes too, and devices approved before must be approved again.
  A migration ends them, as it did when sessions were added.
- Codes last ten minutes and work once. A person can enter ten wrong ones in ten minutes.
  The server keeps only hashes of codes and tokens.
- A new password ends all of a person's devices. Otherwise they stay signed in until they
  aren't used for 30 days, so people set them up once.
- The plugin keeps its token in a file that only the person's own account can read. A
  system keychain would protect it better, but needs a different one for each system and
  often doesn't work over SSH.
- Someone can still be talked into entering a stranger's code. The page warns about that,
  and has no link that fills in the code.
