# Use OpenCode for every managed agent at launch

OpenCode runs every managed agent, including local orchestrators and remote
sub-agents. This lets us reuse its model calls, tools, sessions and permission
prompts across providers while the platform enforces task grants, placement,
isolation and resource limits.

## Consequences

- A delegated task on another machine gets its own OpenCode session. The
  platform links it to the originating session and returns progress and results.
  [Native child sessions inherit their parent's location](../research/opencode-feasibility.md#local-checks).
- External assistants may request approved work through MCP. Provider-required
  interactive CLIs such as Claude Code for Max remain separate from managed
  delegation. We will not integrate additional agent runtimes at launch.
- Prefer a standard OpenCode installation with plugins and public APIs.
  The server architecture discussion will decide whether to control standalone
  OpenCode servers through the client API or embed OpenCode with its SDK.
  Either approach should preserve the user's ability to use a stock client.
