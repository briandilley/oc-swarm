# A session keeps what its agent was told

Agents didn't know where they work. They asked for things that they could install, or looked for files of the person's own computer. So
each new agent now gets a text from the administrators, with facts about its sandbox filled in.

**The server writes the text once, right before a session's first prompt, and it never changes for that session.** AI services keep
what they have read and charge less for it, as long as it stays the same from the start. This text is at the start, so a change would
have them read the whole conversation anew. It would also restart Claude Code for sessions with a Claude plan.

- **What changes later comes as a line of its own** with the next prompt. For now, that is only what the sandbox can reach.
- **The server writes it, not the daemon.** Only the server knows the settings of the machine, and people can read there what their
  agent got, also while the host is offline.
- **What only the sandbox knows, the server asks the sandbox.** Someone who works in it can change the answer. So the server takes only a
  short name for the system and yes or no for the rest, and never other words.
- **The repository's `AGENTS.md` comes after it and counts more.** A line above the text says so, and administrators can't remove that.
- **It is only text.** Approvals and what a sandbox may do never depend on it.
- **A machine's own text replaces that of the swarm.** Two texts together would be harder to read and could say different things.
- **A changed text stays when a new version brings another standard one.** The server saves a checksum of the standard one beside it, to say
  on the page that there is something newer.
