# OpenCode integration feasibility

26 December 2026 · [OpenCode v2.6.7](https://github.com/anomalyco/opencode/tree/v2.6.7)
· [Launch requirements](../requirements.md) · [Glossary](../../GLOSSARY.md)

**Verified on 2.6.7:** One unmodified OpenCode terminal switched between
[two independent servers through a temporary local relay](#independent-server-test).
Native chat, approvals, Git diffs and recovery after an interrupted connection
worked when the terminal started with `--server`. [Plugin-only startup](#plugin-only-startup)
left the terminal on its usual background service in all eight launches.
An [alternative using a plugin on that existing service](#working-alongside-the-local-service)
handled a remote prompt, reply, diff excerpt and approval through plugin
dialogs in a single plain `opencode` launch. Only the relay test demonstrated
native tabs across servers.

**Subsequent decision:** [ADR 0002](../adr/0002-opencode-agent-runtime.md)
standardizes on OpenCode for all managed agents. Its working assumption is our
own daemon built on the OpenCode SDK, supported by the
[embedded daemon test](#embedded-daemon-test).

## What to reuse

| Workflow | Evidence and fit | Work the platform still owns |
| --- | --- | --- |
| Chat, history, approvals, diffs, follow-ups | [Session API](https://opencode.ai/docs/build/api/) and [local checks below](#local-checks) cover the main operations. | Authorize attachment, reconnect to the right sandbox and revoke access. |
| Machine picker and live task panel | The [terminal plugin API](https://opencode.ai/docs/build/plugins/cli/) has commands, dialogs, panels and session navigation. [Desktop](https://opencode.ai/docs/build/plugins/gui/) has server sources, panels and events. | Filter by Runner grants, show compatibility and capacity, link tasks to sessions and restore current state after a disconnect. |
| Delegation and messaging | [Native sub-agents](https://opencode.ai/docs/agents/#modes) get fresh conversations and report back. [Server tools](https://opencode.ai/docs/build/plugins/server/) can launch approved work and post updates through an integration. | Enforce the approved plan, allocate sandboxes, count all agents, restrict peer discovery and send only the task brief. |
| Git and tests | Use Git and existing [file and shell tools](https://opencode.ai/docs/tools/). | Prepare checkouts, restrict credential delivery and report task branches. [Git hosts enforce scope](../adr/0001-git-host-authorization.md). |
| Browser automation | [OpenCode Desktop](https://opencode.ai/docs/tools/#browser) can control an attached browser. Projects can run their own tests in the sandbox. | Keep personal browser state out of remote tasks. Prefer project tests such as Playwright; defer a platform browser or takeover UI pending a demonstrated need. |
| Previews and forwarding | Experimental [machine tools](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/tool/plugin/machine.ts) support loopback forwards between paired machines. | Authenticate previews on an isolated origin, detect services, require explicit approval and close access on listener exit. |
| External assistants | OpenCode is an [MCP client](https://opencode.ai/docs/mcp-servers/). A server plugin or MCP tool can expose a bounded delegation action. | Provide the platform's MCP server, separate admin authorization, web confirmations and filtered responses. |
| Accounts and inference | [Provider findings below](#provider-authentication-and-inference) cover accounts, subscriptions and local models. | Enforce a single approved selection, vault and profile isolation, publication, limits and fair scheduling. |
| Shared infrastructure | [OpenCode permissions](https://opencode.ai/docs/permissions/) leave shell execution with the OS user's authority. | Enforce platform identity, host and LAN isolation, quotas, queueing, shutdown, retention and audited admin operations outside the agent. |

## Local checks

I ran two stock `opencode serve` processes on separate loopback ports on one
Mac. Each had a temporary home, configuration, state, data directory, working
directory and random password. The client used a third home. These were
functional checks on separate processes under the same OS user. They establish
neither security isolation nor behavior across a VPN.

| Check | Observed on 2.6.7 |
| --- | --- |
| Create independent sessions on A and B, then fetch A → B → A with separate `opencode --server` CLI invocations. | Each returned the expected session. B returned 404 for A's session ID. |
| Start the TUI with `--server` and `--session` for B, detach and start a fresh TUI for the same session. | Both displayed a unique marker from B's shell history. `pwd` ran in B's working directory. This tested reconnect across processes. |
| Create a linked child on A with another directory, then pass A's parent ID to B. | A kept the parent's directory. B returned 404. An independent session on B succeeded. |
| Request a test permission, reconnect, reply `once` through the API and list pending requests. | The request remained pending across detachment and cleared after the reply. The API also returned the expected working-copy patch for a staged test file. |
| Queue a follow-up on B with `resume: false`. Submit the same synthetic report twice to A using one message ID and `resume: false`. Restart A with its data directory. | The follow-up was queued. A had one matching inbox entry, no active generation, and the same session and single entry after restart. No automatic transfer between servers occurred. |
| Inspect the running server's `/openapi.json` and call the experimental machine list with default settings. | Session creation exposed a directory, with no public machine selector. The machine list returned 403. No machine was paired. |

To repeat, use [standalone server authentication](https://opencode.ai/docs/cli/web/#standalone)
with isolated state and loopback addresses. Wait for `/api/info` to return 200.
Use the [API contract](https://opencode.ai/docs/openapi.json) for `POST /api/session`
and its `/{sessionID}/shell`, `/permission`, `/prompt` and `/synthetic` actions.
Check `GET /api/session/{sessionID}/inbox` and `GET /api/vcs/diff?mode=working`.
Use `resume: false` on both message submissions to avoid invoking a provider.
The tests used no real credentials, provider sign-ins or model calls. They
did not exercise Desktop, web UI, Linux sandbox backends or model-driven turns.

## Where the integration can fail

### One running client

**Follow-up check on 2.6.7:** One stock terminal connected to one standalone
server switched A → B → A → B between sessions in two temporary Git repositories.
With [global tabs](https://opencode.ai/docs/cli/config/#tabs) enabled, I opened
B from the session list, used the native [tab shortcuts](https://opencode.ai/docs/cli/keybinds/)
and verified the active title and distinct shell history on each switch. B's
diff viewer showed only B's staged fixture. A test permission requested for B
appeared in the terminal; choosing “Allow once” cleared B's pending request.
No permission was pending on A. Both repositories were on one Mac under the
same OS user. This verifies the client experience for two local directories.
The independent server test below extends this check across server processes.

- **Terminal:** `--server` selects a server at startup. The [TUI routes and tabs](https://opencode.ai/docs/build/plugins/cli/#routes-and-tabs)
  and [2.6.7 types](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/plugin/src/tui/context.ts)
  navigate by session ID. The [tab model](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/cli-rs/crates/tui/src/tabs/model.rs#L12-L23)
  stores a session ID and title. I found no documented way to retarget a native tab
  to a second server. The relay kept one client endpoint throughout the test.
- **Desktop:** the [experimental GUI API](https://opencode.ai/docs/build/plugins/gui/)
  and `ServerSource`, `ServerService` and `ServersService` declarations in
  [the 2.6.7 plugin package](https://registry.npmjs.org/@opencode/plugin/-/plugin-2.6.7.tgz)
  support listing servers, sending targeted requests and receiving events from
  multiple servers. Test navigation, authentication and reconnect on Desktop.
- **Web:** the [stock web UI](https://opencode.ai/docs/cli/web/) pairs with a
  server. The [plugin guide](https://opencode.ai/docs/build/plugins/) documents
  terminal and Desktop UI extensions. Equivalent web customization is unverified.
  Opening self-hosted settings in a browser remains useful across clients.

### Independent server test

**Passed in both configurations:** two separate Linux containers, then a
native macOS server plus a Linux container. All ran on one Mac. Each run
used one stock `opencode` terminal process with global tabs, two independent
`opencode serve` processes, and a temporary authenticated relay on loopback.
The servers had separate databases, passwords and Git working copies.
Each returned 404 for the other server's session. No fork or custom client
plugin was needed for these checks.

The Linux tests used `ghcr.io/anomalyco/opencode:2.6.7` with Git and Python
added. Containers ran with networking disabled. The fixture carried HTTP
through `docker exec` to container loopback. Each server used a local
[OpenAI-compatible test provider](https://opencode.ai/docs/providers/#custom)
that returned a distinct, deterministic reply. The terminal, server session
logic and event streams were real. No external model or paid account was used.

| Exercise | Observation |
| --- | --- |
| Open A, find B in the native session list, switch A → B → A → B. | The same terminal process stayed alive and showed the expected shell history on each switch. |
| Use two copies of the same Git project. In the two-container run both paths were `/workspace/fixture.txt`. | Both servers reported the same project ID. Each native diff showed only its own staged file contents. |
| Type a distinct prompt containing `/workspace` in each tab. | Each prompt and mock reply appeared only in the intended server's message history. The literal path in the prompt survived routing. |
| Request approval on B and select “Allow once” in the terminal. | B received the reply and cleared its pending request. |
| Submit a delayed prompt on B, disable the relay's B route and disconnect its event stream. | B finished its turn while disconnected. A still accepted a prompt and displayed its reply. B's route returned 503. |
| Create a pending approval on B during the interruption. Reconnect B, reopen the combined event stream and switch tabs. | B's missed reply appeared once and its pending approval resurfaced. The second approval went only to B. Switching away and back still showed one copy. |
| Send deliberately ambiguous requests to the test relay. | Missing or unqualified diff locations returned 400; conflicting session and location returned 409; unknown session returned 404. These were checks in the relay. |

**Why it worked:** The terminal connected to a single address with `--server`.
The test relay combined session listings and event streams and knew the two
session IDs in advance. For requests such as `GET /api/vcs/diff` that identify
a directory instead of a session, it gave each workspace a distinct path in
client-visible location metadata and translated it back on the request.
Neither a raw path nor the Git project ID uniquely identifies a sandbox.

**Remaining work:** The fixture covered two pre-created sessions and small
result sets. A real companion needs authorized session discovery and creation,
collision handling, pagination, policy enforcement, and safe handling of
plugins and credentials. The trace included experimental job, flag, migration
and terminal routes as well as plugin RPC. Check compatibility on upgrades.
Recovery involved deliberately reopening the combined event stream; automatic
failure detection and recovery across a real VPN remain untested. This test
simulated loss of the client link, separate from losing worker authorization.
It does not establish multi-user security, Desktop or web compatibility.

### Plugin-only startup

**The plugin could start a helper, but the terminal kept its original
connection.** On macOS, I used `opencode plugin add` to install a temporary
Git package in four isolated profiles. I tested a terminal-only plugin and
a combined server and terminal plugin, each with a stopped service and an
already running service containing a local session. Each profile used a
distinct loopback port to avoid interfering with the host's normal service.

I ran plain `opencode` twice per profile. During setup the terminal plugin
read the connected server's process ID, launched a separate authenticated
`opencode serve` as a stand-in for the companion, created a uniquely titled
session there and checked the connection again.

- On all eight launches the original server ID stayed the same. Neither the
  plugin's client nor the native session picker across all projects showed
  the second server's session. Existing local sessions remained visible.
- In a separate control, `opencode --server <url>` showed the second
  server's test session in the same picker.
- After `opencode plugin remove`, plain launches used the same local service
  without running the terminal plugin. Existing test sessions survived.

In 2.6.7 the [CLI resolves the server before starting the terminal](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/cli/src/commands/handlers/default.ts#L49-L127).
The [connection code](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/cli/src/services/server-connection.ts#L27-L65)
chooses an explicit endpoint, a private server or the managed service.
The [terminal plugin API](https://opencode.ai/docs/build/plugins/cli/#client)
exposes the connected client. I found no supported hook to select the
initial endpoint or redirect the running terminal to the companion.

**If we require native remote tabs:** A launcher bundled with the plugin could start the relay
and pass `--server` internally. Preserving the `opencode` command this way
would require an opt-in shell integration. An upstream hook could preserve
ordinary startup without shell changes. Neither approach has been tested.
Verify offline local use and clean removal with any proposed solution.

### Working alongside the local service

**Verified with plain `opencode` on macOS, version 2.6.7.** I installed one
temporary package with server and terminal components using
`opencode plugin add`. The terminal stayed connected to the same managed service
throughout. The second OpenCode server ran on loopback with a separate home,
database, password, repository and mock provider. No launcher, relay or
`--server` flag was used for the terminal.

- A separate test process used [`Service.discover()` and `Service.headers()`](https://opencode.ai/docs/build/client/#local-background-service)
  to connect to the running service. It read a pre-existing session and
  created a local session that appeared in the terminal's native picker.
- Independently, the server plugin queried the second server. The terminal
  plugin used [plugin RPC](https://opencode.ai/docs/build/plugins/rpc/) to
  open a prompt dialog titled with the remote session name. The server
  plugin forwarded the entered text to that session, observed its completion
  event, read the reply and sent it back as a custom RPC event. A dialog
  displayed the mock response. The original local session stayed separate.
- The plugin retrieved the remote Git patch and displayed its distinctive
  added line alongside a test permission request. Dismissing the dialog
  left the request pending. Choosing “Allow once” cleared it on the remote
  server. This tested a diff excerpt and a single approval.

**Limits of the server plugin:** The native picker listed both local
sessions and omitted the remote one. The local API returned 404 for the
remote ID. The plugin's [HTTP hooks](https://opencode.ai/docs/build/plugins/server/#native-http)
observed the local model request and response. They did not see incoming
session list, history or diff requests. The public plugin interface offered
no session list transform or native event publisher. Custom events arrived
with the `rpc.alongside.` prefix. The server plugin can provide remote
operations to a plugin view; these checks found no supported way to turn
the existing service into the earlier relay for native tabs.

**Next validation:** Test a persistent [terminal plugin page](https://opencode.ai/docs/build/plugins/cli/#routes-and-tabs)
with remote history, streaming, full diffs, approvals, and switching back
to local work. The fixture used one known remote target, synthetic permissions
and isolated test credentials. Real authorization, reconnect and offline
use still need validation. The remote flow ran entirely through the plugin;
it did not depend on the separate discovery test process.

### Remote execution and delegation

There are three distinct integration options:

1. **Separate OpenCode servers.** The tested path uses an independent remote
   session. A proposed delegation tool would bind the approved task to its
   owner, server and session ID, then send only the task brief. Return a
   labeled result to the originating session with a stable message ID. The
   [API](https://opencode.ai/docs/openapi.json) treats synthetic messages as
   model input. Keep approvals in a trusted interface; a report cannot grant
   permissions. The [event stream](https://opencode.ai/docs/build/client/#stream-events)
   has no replay. Reconcile tasks, messages and pending approvals on reconnect.
   If the originating computer is offline, retain results until delivery.
2. **Experimental paired machines.** The [machine instructions](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/machine/instructions.ts)
   let an agent target file operations and shell working directories on
   paired hosts. The [native sub-agent tool](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/tool/plugin/subagent.ts)
   creates a child by parent ID without a machine argument. Targeting a remote
   command leaves session ownership and execution grants unresolved. Pairing
   a whole host could expose more machines and operations than a task permits.
   The forwarding tool lasts until removal or a peer disconnects. It gives
   no documented guarantee about the identity of a replacement listener.
3. **Embedded OpenCode with remote workspaces.** The [Effect SDK](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/sdk/src/effect/opencode.ts)
   exposes workspace operations. [Upstream tests](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/sdk/test/embedded.test.ts#L474-L516)
   register a custom driver and create a session with a workspace ID. This
   could let one host route tools to isolated workspaces. The [standard SDK](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/sdk/src/opencode.ts)
   omits `workspaceProviders` from its Promise creation options. The
   [embedded host](https://opencode.ai/docs/build/sdk/) opens no HTTP listener.
   The [embedded daemon test](#embedded-daemon-test) confirmed container
   execution and restart recovery. The [worktree plugin interface](https://opencode.ai/docs/build/plugins/server/#worktrees)
   explicitly covers local directories only.

**Important for queued work:** [upstream SDK tests](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/sdk/test/embedded.test.ts#L522-L621)
show generation can begin before workspace provisioning completes. Check
authorization and reserve capacity before admitting a prompt that can start
inference. Count native sub-agents too, or disable their launch in managed
tasks until they can be accounted for.

### Embedded daemon test

A throwaway daemon ran `@opencode/sdk` 2.6.7 on Node 24. Its workspace driver
sent every command through `docker exec` to a container with no network, no
capabilities and a non-root user. A scripted model on loopback chose the tool
calls, and the test allowed every tool. Dummy secrets sat in the daemon's
environment, config and home directory.

| Check | Result |
| --- | --- |
| Shell, read, write, edit, grep and glob | Ran in the container |
| Native sub-agent | Shared the parent's container |
| Reading or writing daemon files through `local:`, absolute, `~` or `../` paths | Failed; paths resolved inside the container |
| Dummy secrets | Absent from the shell environment and model messages |
| MCP server started from config | Ran in the container |
| Killing and restarting the daemon mid-command | Kept the session and files; marked the command aborted without replaying it |
| Destroying the workspace | Removed the container |

The test also found behavior our daemon must handle:

- **Project config comes from the daemon's disk.** OpenCode looks for
  `opencode.json`, `.opencode` and skills at the workspace path on the daemon's
  own filesystem. The container's copies were ignored. When a matching path
  existed beside the daemon, its plugin ran inside the daemon and read a dummy
  secret. Setting `config: { project: false }` prevented this.
- **That setting also skips the container's `AGENTS.md`.** The daemon can import
  approved content instead. A session instruction entry supplied `AGENTS.md`,
  and a daemon-owned plugin supplied a skill, both before the first model call.
  Importing commands, agents and MCP servers remains untested.
- **`webfetch` and Code Mode `fetch` use the daemon's network.** Both reached a
  loopback service despite the container having no network. Denying `webfetch`
  and `execute` removed both tools. Wrapping the SDK's `fetch` option and
  `globalThis.fetch` also blocked them. Web search, remote MCP servers and media
  tools need the same review. Enforce egress outside the process as well.
- **A daemon crash leaves the interrupted command running.** The driver must
  stop leftover processes when it reconnects. It must also signal processes
  inside the container, because stopping `docker exec` does not.
- **The model receives the daemon's platform details.** It was told the platform
  was macOS and that the directory was not a Git repository.

The test used one user, one daemon and one container at a time. It did not cover
concurrent users, resource limits, formatters, language servers, terminals or a
client connected to the daemon. The SDK opens no listener, so stock
`opencode --server` cannot attach directly.

### Custom command runner test

A second throwaway daemon on 2.6.7 sent commands through a runner of our own, to a
container with no network. A scripted model on loopback chose the tool calls.

- **A runner that starts one command is enough.** It needs a folder, environment,
  input, output and exit code. OpenCode built its file tools on that, using `sh` and
  `stat`. Shell, write and read worked in a plain `alpine:3.20` container. Search needs
  `ripgrep` there, which wasn't tested.
- **A session hook can add the AI key.** The `http.request` hook set the header on each
  model request, including the one for the title. The service received the key, and it
  was absent from the daemon's database.
- **The daemon fits in one file.** `esbuild` made an 11 MB file that ran without
  `node_modules`. The optional Claude Agent SDK had to be replaced with an empty module.
- **It used about 500 MB of memory**, including the scripted model in the same process.
- **OpenCode 2.6.7 can drop a title.** `session/title.ts` only saves it if the session's log got no
  other event since it looked, and else ignores its own `TitleChanged`. Only the next prompt asks
  again. With 8 sessions at once, it lost 50 and 74 of 200, and none of 400 without that check. The
  title was answered and counted each time. `agent/src/titles.ts` asks again after the turn, with an
  empty title in `sessions.update`. That costs one more short request, only for lost titles.

### Isolation and trust

The [standalone server](https://opencode.ai/docs/cli/web/#authentication)
uses one password and a fixed username. [Events](https://opencode.ai/docs/openapi.json)
span server locations. A directory or a session ID cannot enforce user isolation.
Do not give mutually untrusted users direct credentials to one shared server.

The [CLI can load plugins advertised by a remote server](https://opencode.ai/docs/cli/plugins/),
and a checkout can contain [project plugins](https://opencode.ai/docs/plugins/).
Require trusted extensions on the client and server. [Managed policies](https://opencode.ai/docs/policies/#precedence)
can deny plugin, provider, MCP and tool use. Validate policy completeness before
launch: malformed statements can be dropped. Keep platform authority, tokens,
profiles and client configuration outside project control. A process that
can access the same private files or privileged service as the agent could
use its authority even when a tool permission denies the action.

### Tests required before promising launch behavior

After agreement on server architecture, test in this order:

1. **Client switching:** Extend the [independent server test](#independent-server-test)
   to fresh session creation, authorized discovery, actual VPN failure and
   automatic recovery. Repeat on Desktop and each required client. Opening
   a second client process fails the requirement.
2. **Isolation:** with two users and dummy credentials on one Linux host,
   show that only the selected task can use its connection. Check files,
   events, project plugins, shell commands, model calls and sign-in profiles.
   Reject unsafe launches. Test the same user with two unrelated tasks too.
3. **Delegation:** run a real bounded task on another sandbox while the local
   client disconnects. Restore one result, verify branch and test evidence,
   handle a direct correction, and enforce agent limits and cancellation.
   Separately interrupt worker contact and verify the outage limit, including the 60-second default.
4. **Providers:** verify account selection, sign-in eligibility, revocation,
   limits and zero automatic fallback with each supported method. Check
   streaming and tool calls on all three model server interfaces.
5. **Previews:** open a private preview and a loopback forward; replace the
   original listener on the same port. Both must stay closed until Riley
   approves again. Verify immediate closure on revocation as well.

## Provider authentication and inference

These findings use provider guidance and tagged source. They apply to
[AI connections](../requirements.md#ai-connections), [credential storage](../requirements.md#credential-storage-and-delivery)
and [shared local models](../requirements.md#shared-local-models).

### Native model picker

On 2.6.7 a test server plugin used a [provider transform](https://opencode.ai/docs/build/plugins/server/#providers)
to add “Shared local models” to the built-in [`/models` picker](https://opencode.ai/docs/models/).
In one plain `opencode` terminal, I selected a model from that group and
verified that the prompt reached its mock inference endpoint. I switched
back to the original provider and verified the next prompt reached that
endpoint. After the test catalog changed, `ctx.provider.reload()` made the
new model visible and the removed model disappeared from search.

This tested model selection with loopback fixtures. Switching inference
kept the session local. Remote agents still need their own session controls.
Enforce authorization at the inference service on every request; hiding a
picker entry cannot revoke an active grant.

### One connection per task

**Partial support.** [OpenCode accounts](https://opencode.ai/docs/cli/providers/)
have labels and credential IDs. Saved keys and OAuth tokens live in server SQLite
and take precedence over server environment keys. New logins normally become
active. [Selection is per integration in the database](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/credential.ts#L133-L145);
[session selection](https://opencode.ai/docs/models/#references) names a provider,
model and optional variant. [Policies](https://opencode.ai/docs/policies/#integrations)
can restrict an integration by account ID, but environment keys use the bare
integration ID. None of these establishes a private task grant or distinguishes
two billing methods on the same account.

**Automatic changes matter.** [Deleting the active credential selects the newest remaining one](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/credential.ts#L323-L345);
[a refused OAuth refresh leaves the selection unusable](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/credential.ts#L36-L46).
An unavailable [default for new work](https://opencode.ai/docs/models/#defaults)
can select another model. This does not establish mid-request failover.
[Web search configured for random selection](https://opencode.ai/docs/websearch/) does retry elsewhere.
Expose only the approved credential and destinations, including for auxiliary
calls. Stop affected work before removing access. Require a user choice to
replace it; cross-client session resumption remains unverified.

### ChatGPT, Codex and external APIs

- [OpenCode documents Plus/Pro and separate API-key access](https://opencode.ai/docs/providers/#chatgpt).
  [OpenAI lists OpenCode](https://learn.chatgpt.com/docs/sign-in-with-chatgpt)
  and distinguishes sign-in from permission to spend the shared plan allowance.
  [Plan usage errors stop inference](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery);
  v2.6.7 [suppresses retries](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/plugin/provider/chatgpt.ts#L282-L291)
  for [specific limit errors](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/plugin/provider/chatgpt.ts#L61-L70).
- [OpenAI's open-source guidance](https://developers.openai.com/siwc/token-sharing-open-source)
  distinguishes local use from a remotely hosted offering. Its [self-hosted VM flow](https://developers.openai.com/siwc/token-sharing-open-source/self-hosted-vms)
  transfers a protected session for the same user and workspace and lacks
  host-specific revocation. Verify applicability to shared workers; assume no
  permission to pool accounts. [Official Codex CLI](https://learn.chatgpt.com/docs/auth)
  supports device login, local credential storage and API keys; OpenAI recommends
  keys for automation. OpenCode model access alone does not launch Codex CLI.
- [OpenRouter keys](https://opencode.ai/docs/providers/#gateways), [Anthropic keys](https://opencode.ai/docs/cli/providers/#environment)
  and [custom providers](https://opencode.ai/docs/providers/#custom) are documented.
  [OpenRouter permits backup upstreams by default](https://openrouter.ai/docs/guides/routing/provider-selection);
  [model fallback](https://openrouter.ai/docs/guides/routing/model-fallbacks) is separate.
  Verify vault ownership: [OpenAI §3.3(g)](https://openai.com/policies/services-agreement/)
  prohibits third-party key transfers; [individual keys must stay private](https://help.openai.com/en/articles/5112595).

### Claude plans on a remote machine

**Conditional.** [Anthropic's hosting rules](https://code.claude.com/docs/en/legal-and-compliance)
require Commercial Terms unless otherwise agreed, an unmodified CLI with all
login choices intact, and direct user authentication and billing. The platform
may neither handle Claude.ai tokens nor route requests on users' plans.
[OpenCode Claude Agent](https://opencode.ai/docs/claude-agent/) uses OpenCode
tools and subagents, excludes remote workspaces and can [rotate subscription
profiles at limits when configured](https://opencode.ai/docs/claude-agent/#rotate-between-accounts).
We build on its parts in our own plugin instead, see
[ADR 0023](../adr/0023-claude-plans-stay-in-the-agent-daemon.md).

[Claude Code](https://code.claude.com/docs/en/authentication) supports browser
URL/code login, separate `CLAUDE_CONFIG_DIR` profiles and [auth status](https://code.claude.com/docs/en/cli-reference).
Other credentials can take priority or take over after expiry, including Console
profiles outside that directory. Before launch, verify each user, connection and
machine has a private profile inaccessible to project code, no other credentials
are available and terminal content stays out of logs, transcripts and agent context.
[Max limits and optional usage credits](https://support.claude.com/en/articles/11145838)
are separate from [monthly API credits](https://support.claude.com/en/articles/17154008),
which may continue into paid Console usage.

### Shared inference

[OpenCode supports OpenAI- and Anthropic-compatible runtimes](https://opencode.ai/docs/providers/#packages),
manual IDs and [gateway discovery](https://opencode.ai/docs/providers/#gateway-model-discovery).
v2.6.7 uses native Ollama [tags and show for discovery](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/plugin/provider/ollama.ts#L44-L69)
and an [OpenAI-compatible runtime for inference](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/core/src/plugin/provider/local.ts#L62-L77).
Native [Ollama `/api/chat`](https://docs.ollama.com/api/chat) therefore needs
an adapter. The platform still needs to filter publication and grants, hide
endpoints and secrets, enforce separate script access, quotas and fair queuing,
and pause on outages without forwarding prompts elsewhere.
