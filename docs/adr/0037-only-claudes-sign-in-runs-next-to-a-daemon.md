# Only Claude's sign-in runs next to a daemon

People sign in to Claude Code on a web page. Claude Code asks them itself, unchanged, in a
[terminal](0027-terminals-stay-in-the-sandbox-helper.md) that the page shows. That terminal can't
be in a sandbox, because the login belongs in the container of the person's agent daemon, as
[ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md) says. Their login, AI keys and history
are there too, and agents and sandboxes must never get near them.

**So nobody ever gets a shell there.** The terminal runs one program and ends with it. The server
can only say which kind of account it is for: a plan, the single sign-on of an organization, or a
Console account. The worker makes the command, from a fixed list. It passes on requests to start,
show, list and end this terminal, and nothing else. So a server that someone took over can't use
this way to run anything there or to read a file. `claude setup-token`, which prints a login, can't
be run at all.

*Changed since:* the server can give hosts the program that the daemon runs. Someone who took over the
server could use that way, unless the host refuses it. See
[ADR 0055](0055-hosts-fetch-the-agent-daemon-from-the-server.md).

We could have asked people for the code in a form of ours and passed it to Claude Code. Then we
would answer its questions for them, and an update of Claude Code could break that at any time.

## Consequences

- Only the owner of a plan can use its terminal, and only in a browser. Server and worker both
  check whose it is. Administrators and devices can't.
- No agent, remote or local, gets a tool to start, finish or end a sign-in to a plan, but a program that runs as the person and reads their
  device's token could ask the server's API to, as [ADR 0034](0034-devices-can-add-ai-keys.md) and
  [ADR 0074](0074-the-server-answers-for-agents-that-work-without-asking.md) accept for other things, and still couldn't approve at Anthropic.
- Each login of a plan has one such terminal at most, which has the ID of the login. Whoever comes back, also
  in another browser, finds the same one, and nothing about it is in the database.
- It ends when Claude Code is done, when its owner cancels, signs out of the browser that used it
  last, gets a new password or loses access, after 15 minutes without them, and when the daemon or
  the worker ends.
- Whenever it has to end, that happens at once and by force, with everything in it. Shells are asked
  first, but an approval that arrives late must not count. Before a login is deleted, the terminal
  has ended.
- The link and the one-time code pass through the server, which doesn't log or store them. The
  finished login never does. Whoever runs the server could still read along or show another link,
  and the page says so. Before it opens a link, it shows the whole address, and warns if that isn't
  at Anthropic.
- A Console account pays for each use, so agents here can't use it. The page says that before
  someone signs in with one, and after that. It changes nothing about a login that is there. Claude
  Code offers this way, and Anthropic's rules for hosting it don't let us take it away.
