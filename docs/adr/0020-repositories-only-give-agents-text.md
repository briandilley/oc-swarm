# Repositories only give agents text

A session can start from a Git repository, which may come from anyone. OpenCode normally
reads settings from it: instructions and skills, but also permissions, plugins, commands,
agents and MCP servers. Several of those run programs or change what an agent may do. In
the agent daemon they would run next to the user's AI key, outside of any sandbox.

So the daemon keeps OpenCode's support for project settings turned off. It takes only the
root `AGENTS.md` and the skills from the repository, and hands them to OpenCode as text
through a plugin of its own.

It reads them from its copy of how the workspace started, as in
[ADR 0018](0018-compare-changes-with-a-copy-in-the-daemon.md). An agent, or a command it
ran, can't change what later prompts and subagents are told. Links only work if they lead
to another file in that copy, so none leads out of the workspace.

## Consequences

- Skills come from `.agents/skills`, `.opencode/skills` and `.opencode/skill`. Other files
  of a skill stay in the sandbox, where the agent reads or runs them like any file.
- Up to 50 skills are used, and 100,000 characters of each file. The rest stays readable in
  the sandbox. Files over 512 KB aren't in the copy, so they are left out.
- We read the start of a skill ourselves. OpenCode's own reader can run JavaScript from it.
- A changed `AGENTS.md` or skill only counts for new sessions. Those in subfolders are
  different: OpenCode adds them when the agent reads a file there.
- Whoever writes the repository can still tell an agent to do something harmful. Approvals,
  the sandbox and its network rules limit that, not this.
- Repositories that rely on their own agents, commands or MCP servers work without them.
  Supporting those needs a way for the user to review them first.
