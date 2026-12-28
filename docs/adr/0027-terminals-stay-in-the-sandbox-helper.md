# Terminals stay in the sandbox helper

People can open a terminal in their own sandboxes on the web pages, also on a phone. The helper
in the sandbox keeps each terminal and its last output. So programs go on when the page closes,
the phone sleeps or the server restarts, and the next page shows where they are.

**The pages use ordinary requests instead of a WebSocket.** Safari 27.2 on an iPhone opens
WebSockets to a server whose certificate a person only accepted in a warning, but older versions
may refuse, as [ADR 0022](0022-the-server-makes-its-own-certificate.md) says. One long answer shows
the output, and short requests send what is typed. That works everywhere, through the same
connection to the host as commands.

We could have used `tmux` in the sandbox instead. Images would need it, people who use it
themselves would have one in another, and we couldn't say when it forgets something.

## What the server can see

The server passes on everything that is typed and shown, so whoever runs it could read along. It
never logs or stores any of it. Programs in the sandbox could read along too, including agents,
because they all run as the same user. The page says both before someone types a password.

## Consequences

- Only the owner of a sandbox can use its terminals, and only in a browser. Administrators,
  devices and other sites that the person has open can't.
- Opening a terminal isn't audited, like commands that people run. Both only touch what is the
  person's own.
- A terminal belongs to the sign-in that opened it last. Signing out there ends it with everything
  that was started in it, and a new password ends all terminals of that person.
- Losing access to the machine, or stopping, resetting or deleting the sandbox, closes open pages
  at once and says why. The programs end with the sandbox.
- Terminals also end when their host's worker restarts, because the helper ends with it.
- A terminal ends 24 hours after a person last typed in it or opened it. Output doesn't count, and
  neither do pages that connect again by themselves.
- A host that is offline while someone signs out hears nothing of it. The terminal there ends after
  those 24 hours, or when the host locks itself.
- One page shows a terminal at a time. Another one takes it over, and the first offers to take it
  back.
- The helper keeps the last 512 KB of output, in its memory only. When a page shows old output, it
  starts at a place where no character or sequence is cut.
- A sandbox has at most eight terminals, and a person sees at most 16 at once. Those that print a
  lot share 1 MB per second, so that they don't hold up anything else. Each only waits for its own
  output.
- Nothing is typed twice, and nothing is lost without a word. Each page numbers the bytes it
  sends. The helper counts how many arrived, for as long as that page shows the terminal, and says
  so whenever the page connects again. The page then sends only the rest. If the terminal ended,
  another page took it over or more than a minute passed, it drops the rest and says that it may
  be lost.
- Only a visible page has a connection for output. Without HTTPS, browsers allow six at once for
  all their tabs together.
- A program can write anything to a terminal. The page answers only a few harmless questions of
  programs, never while it shows old output. It ignores changes of the title and the clipboard,
  and shows the whole address before it opens a link.
