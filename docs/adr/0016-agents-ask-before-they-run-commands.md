# Agents ask before they run commands

Agents read and change files in their session's folder without asking, because the sandbox keeps
that apart and the owner can review it later. Commands ask first, because they can also
send files elsewhere or use what the sandbox may reach. Everything else is refused.

OpenCode's own permission system does the asking. "Allow for this session" adds the rules
that OpenCode suggests to that session. We don't use OpenCode's "always", which is saved
for a project: all sessions with a sandbox of their own use the folder `/workspace`, so
OpenCode sees one project, and an answer in one session would count in all others.

The owner of a session can also let its agent work without asking. Then the server answers for them, and all of this stays the same for
the agent ([ADR 0074](0074-the-server-answers-for-agents-that-work-without-asking.md)).

## Consequences

- Only the session's owner can answer, in a browser or on a device they approved.
  Administrators can't, and can't tell that the session exists, as in
  [ADR 0005](0005-copy-session-history-to-the-server.md).
- The web page and OpenCode show the whole command as the agent wrote it, with hidden
  characters made visible. One that is too long to show is refused, never cut.
- Subagents ask too, in the session that the owner sees.
- OpenCode looks for programs in a command to decide what to ask. One without any, such as
  `> file`, runs without asking. It can only change files, which agents may do anyway.
- OpenCode forgets open questions when its daemon stops, so the daemon stays while one is
  open.

Tools that people share from their own devices are an exception, because they reach outside the
sandbox. The server asks about those
([ADR 0035](0035-devices-share-tools-with-agents.md)).
