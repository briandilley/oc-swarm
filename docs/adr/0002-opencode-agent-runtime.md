# Use OpenCode for every managed agent at launch

OpenCode runs every managed agent, including local orchestrators and remote
sub-agents. This lets us reuse its model calls, tools, sessions and permission
prompts across providers while the platform enforces task grants, placement,
isolation and resource limits.

## Consequences

- A delegated task on another machine gets its own OpenCode session. The
  platform links it to the originating session and returns progress and results.
  [Native child sessions inherit their parent's location](../research/opencode-feasibility.md#local-checks).
- External assistants may request approved work through MCP. We will not integrate
  additional agent runtimes at launch. For people's own
  [Claude plans](0023-claude-plans-stay-in-the-agent-daemon.md), Claude Code only answers in
  place of an AI service, and OpenCode still runs the agent and its tools.
- Prefer a standard OpenCode installation with plugins and public APIs.
  The working assumption is our own daemon that embeds OpenCode with its SDK
  and runs commands and files in sandboxes. A [test](../research/opencode-feasibility.md#embedded-daemon-test)
  supports it, but it stays open to change as we build. The fallback is a stock
  OpenCode server in each sandbox. Users must still be able to use a stock client.
