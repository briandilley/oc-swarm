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

Everyone may use their own plan on every host where they have a machine. Administrators decide
who may use a machine, but not which AI services people use there. We first had a switch for
each host, off by default. It only stood in the way: the plan, its login and its rules are
between that person and Anthropic, and the administrator can't see or use the login.

Two other ways were no option. A private terminal with Claude Code, as we first planned,
would have its own sessions, tools and approvals next to ours. Passing the login or requests
through the server would break Anthropic's rules.

## Consequences

- Before people sign in, they read that the plan has to be their own, that only they may use
  it, and that everything an agent reads goes to Anthropic. Offering this to others in a public
  release may need Anthropic's approval, which this project has to ask for first.
- Neither Claude Code nor Anthropic's package for it is in our repository, releases or
  images, because their licenses don't let others pass them on. The worker downloads fixed
  versions from Anthropic and npm when the first person on a host wants to sign in, and checks
  their checksums. Until then, nothing changes on the host.
- Everyone can cause that download, so it can't do harm: there is one for each host, however
  many people ask, and one copy on its disk. If it fails, their sign-in ends and says why, and
  the host tries again when someone asks again. For people who signed in before, it also tries
  by itself, but waits twice as long each time, up to an hour. It never waits less than half a
  minute.
- The parts of OpenCode that the plugin uses aren't documented, so an update may change
  them. The version is fixed. Tests run them with Anthropic's real package and a stand-in for
  the program, and fail if something we use changes. Change the versions of OpenCode, Claude
  Code and the package together.
- OpenCode cancels an answer only once its next part arrives. Our plugin ends it as soon as
  the agent is stopped, so that Claude Code doesn't work on.
- A login belongs to one person on one host. Someone who works on two hosts signs in twice. A plan can have
  a login on each, see [ADR 0075](0075-a-plan-has-a-login-on-each-computer.md).
  People can also have several plans on one host, each with a login of its own. See
  [ADR 0049](0049-each-claude-plan-has-a-folder-of-its-own.md).
  The daemon's container and its files stay as long as the login does, also without sessions.
- Nothing switches to another connection, another account or paid use by itself. At a limit,
  or without a login, the session says so and waits. Extra usage that someone turned on at
  Anthropic is their own choice there. We can't see it.
- Claude Code renews its login itself. If it's killed in the middle of that, the new one is lost, and
  the old one may have ended. So before the daemon ends, or a plan is taken from a host, the daemon
  waits up to 10 seconds while Claude Code has its `.oauth_refresh.lock`. Nothing documents that
  file. If a version works without it, nobody waits, and the login could be lost as before.
- Someone who signs in to Claude Code with an account that pays for each use can't use it
  here, because they chose a plan. Such a login never gets to the folder of a plan, so a plan that
  is there stays signed in.
- Signing out, or losing the last machine on a host, deletes the folder of the plan with everything
  that Claude Code wrote. If the host is offline, that happens once it is back.
- A daemon can only reach Anthropic for a plan while its owner has a login there, or signs in
  or out. Nothing about this depends on the internet access of a machine, which is only for
  sandboxes.
- Claude Code keeps its own copy of each conversation, in that folder. The daemon deletes it
  with the session.
- Anyone with root on a host could read the logins there, as with
  [keys](0009-send-ai-credentials-to-the-agent-daemon.md).
- Each session that uses a plan runs a Claude Code of its own while it works, which needs
  about 115 MB of the daemon's memory. The program takes 260 MB on the host's disk, and as
  much again for each person who uses a plan there.
