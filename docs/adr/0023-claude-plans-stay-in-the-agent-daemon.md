# Claude plans stay in the agent daemon

People can use their own Claude plan, such as Pro or Max, for agents on a host. Anthropic
only allows that through Claude Code itself: unmodified, with its own sign-in, by the
person who pays for the plan. So each person signs in to Claude Code in their agent daemon
on that host. The login stays in a folder there. It never gets to the server, a sandbox,
the history or a log, and nothing of ours reads it.

OpenCode still runs every agent, as [ADR 0002](0002-opencode-agent-runtime.md) says. Claude
Code only answers. Its own tools are off, and the tools it asks for are OpenCode's, which
work in the sandbox and [ask first](0016-agents-ask-before-they-run-commands.md). OpenCode
already does this for local sessions, but not for those in sandboxes. A plugin in our
daemon puts the same parts of OpenCode together for them, without a patch or a fork.

Two other ways were no option. A private terminal with Claude Code, as we first planned,
would have its own sessions, tools and approvals next to ours. Passing the login or requests
through the server would break Anthropic's rules.

## Consequences

- Plans are off until an administrator allows them on a host. The page says that offering
  them to others may need Anthropic's approval, and that everything an agent reads goes to
  Anthropic. Whether they may offer it is for the administrator to clarify with Anthropic.
- Neither Claude Code nor Anthropic's package for it is in our repository, releases or
  images, because their licenses don't let others pass them on. The worker downloads fixed
  versions from Anthropic and npm once plans are allowed, and checks their checksums.
- The parts of OpenCode that the plugin uses aren't documented, so an update may change
  them. The version is fixed. Tests run them with Anthropic's real package and a stand-in for
  the program, and fail if something we use changes. Change the versions of OpenCode, Claude
  Code and the package together.
- OpenCode cancels an answer only once its next part arrives. Our plugin ends it as soon as
  the agent is stopped, so that Claude Code doesn't work on.
- A login belongs to one person on one host. Someone who works on two hosts signs in twice.
  The daemon's container and its files stay as long as the login does, also without sessions.
- Nothing switches to another connection, another account or paid use by itself. At a limit,
  or without a login, the session says so and waits. Extra usage that someone turned on at
  Anthropic is their own choice there. We can't see it.
- Someone who signs in to Claude Code with an account that pays for each use can't use it
  here, because they chose a plan.
- Signing out, or losing the last machine on a host, deletes the folder with everything that
  Claude Code wrote. If the host is offline, that happens once it is back. Turning plans off
  for a host only ends their use, and keeps logins for when they are allowed again.
- Claude Code keeps its own copy of each conversation, in that folder. The daemon deletes it
  with the session.
- Anyone with root on a host could read the logins there, as with
  [keys](0009-send-ai-credentials-to-the-agent-daemon.md).
- Each session that uses a plan runs a Claude Code of its own while it works, which needs
  about 115 MB of the daemon's memory. The program takes 260 MB on the host's disk, and as
  much again for each person who uses a plan there.
