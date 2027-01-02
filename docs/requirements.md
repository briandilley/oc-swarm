# OpenCode Swarm requirements

This is an open-source, multi-user platform. The first deployment is for a family
using OpenCode on personal computers and a shared pool of machines. See the
[glossary](../GLOSSARY.md) for terminology.

## Requirements

### Security and access

- Give each user a separate identity. Keep personal information and configuration
  private from other ordinary users, including in search results, error messages,
  logs, usage reports, and agent discovery.
- Provide built-in accounts with passkeys or passwords that work without internet
  access or another service. Let an administrator optionally connect a single
  sign-on provider through OpenID Connect.
- Prevent ordinary users from reading, changing, or using anyone else's files,
  sessions, agents, credentials, AI connections, or Git connections.
- Limit an administrator's view of another user's work to operational details and
  logs. Audit these reads and redact known secrets. Provide no separate access to
  the user's files or private settings.
- Only a session's owner can read its transcript, or learn that the session exists.
  Administrators can't, not even redacted or audited. Transcripts can contain source
  snippets.
- Show administrators what each person's agents used, as totals by day, AI service and model:
  tokens and an estimated cost. So they learn which AI services someone uses, and how much.
  They never see sessions, how many there are, their titles, repositories, machines, commands or
  times of day, so only show them days that are over. Show a service under a person's own
  address only as "Other service". Show the same for each of their bots, in one line. Everyone sees
  on their own usage page exactly what administrators see about them.
- Never limit anyone by these numbers, because they come from people's own agent daemons.
  Only bots have limits, because nobody controls their daemons.
- Administrators cannot start, resume, or retry work as another user, use another
  user's AI or Git connections, or reveal stored credentials through the application.
  The deployment trusts host administrators with root access.
- Administrators may cancel a running task and suspend a user's ability to
  start new tasks. Audit both actions and show the reason to the affected user.
  Lifting a suspension never restarts work. Only the owner can restart it.
- Limit agents to the workspace, connections, and tools explicitly granted
  for each task. Even an administrator's agent cannot exercise administrative
  permissions, switch connections without authorization, or access unrelated work.
- The user selects an environment whose configuration determines task access,
  including whether shell commands, tests, and install scripts can use the
  task's Git or AI connection. A prompt such as "only run tests" does
  not change those permissions.
- Treat code from the internet as untrusted. Sandbox execution to prevent
  access to the underlying host, other users' environments, and home LAN services.
- Limit each user's CPU and memory consumption across concurrent agents on a
  shared host. Preserve capacity for other workloads, including media and game servers.
- Reject an environment before execution if it violates user isolation,
  requests host filesystem or direct home LAN access, or exceeds the user's
  resource quota. Explain the violation. Apply these checks even to
  administrators and to previously approved plans.

### Credential storage and delivery

- Keep user-managed Git credentials and AI API keys encrypted in a
  server-managed credential vault. Leave provider-managed CLI sign-ins in
  their private folders on each host, such as those for Claude plans.
- Queued tasks using vault credentials can start while the user's device is
  offline. At launch, recheck the user's access, approved task grants, and
  connection validity. Release only the credentials needed for that task
  to the authorized host worker. The server and that worker must be trusted
  to handle those credentials.
- Keep vault secrets out of Git, templates, exported settings, logs, and
  transcripts. Administrative access to the application grants no ability
  to read these secrets.
- When a user disconnects a vault-managed AI connection, immediately
  block new and queued tasks that depend on it and stop running tasks with
  access to its credential. Stop the whole sandbox if its processes share
  that access. Preserve persistent files. Only the user can select a
  replacement connection and restart work. Explain how to revoke the credential
  at the provider, since vault removal cannot invalidate copies already issued.
- When a user disconnects a Git connection, or takes it away from a sandbox, no
  sandbox gets its login any more. Work goes on without it. End the login at the
  Git host, so that copies stop working too. Where that isn't possible, explain how
  the user can do it there.

### Sandbox network access

- **Machine network:** Administrators choose for each machine in web settings how its
  sandboxes connect. There is no default, and nothing can run there until they have chosen.
  Files stay when they switch.
  - **Normal network:** like any program on the host, so that most tools work without extra
    settings. Project code can then also reach devices at home and services on the host.
    Warn about that before it is chosen.
  - **Through the proxy:** never to the host or private networks. Programs that don't know the
    proxy can connect too, by the same rules. If that isn't possible on a host, say so on its page.
- **Machine policy:** With the proxy, choose **Public internet** or **Approved destinations**,
  which restricts every sandbox on that machine to the administrator's list. Until
  environments have their own policy, it starts with **Approved destinations**.
- **Environment policy:** Default to **Approved destinations**. Let the owner
  select services such as Git hosts and package registries from the approved
  catalog or switch to **Public internet** in the environment editor.
- Allow outbound traffic only when **both** policies permit the destination.
  If both use lists, allow only their intersection. Disjoint lists allow no
  outbound destinations. A machine restriction never edits the saved environment.
- Always keep sandboxes apart from each other and from agent daemons, with either network.
  Never let a sandbox reach what only the host itself should reach, or say so where that
  can't be prevented.
- With the proxy, always isolate the host and private networks. Even when
  both policies allow the public internet, those protections still apply.
  Warn that unrestricted public access could let project code upload files
  to any public server.
- Show the effective network policy for the selected machine before launch
  and when reviewing a delegation plan. [Compare example policies](concepts.html#network).

### Machine administration and capacity

- At launch, administrators add the swarm's hosts in web settings and define the
  machines each one offers, such as Linux containers and Windows VMs.
  For each machine, configure the operating system, sandbox backend, CPU, memory and storage
  available to the swarm, how many sandboxes may exist and how many may run, and the maximum
  active agents. Set each host's total capacity for the swarm and reserve the
  rest for its other services. Machines on a host share that total.
- Give each person a share of a machine: how many sandboxes they may have there, running or
  not, and how many they may run at once. A machine has one share for everyone, and exceptions
  for single people. Everyone starts with two sandboxes, of which one may run. Slots are first
  come, first served, and every sandbox takes one until it is deleted. The lowest limit that
  applies wins, and a lower number only blocks new sandboxes. People see their own share, and
  never who has the rest. Prompts wait for a running place in their order, for up to a day, and
  say why.
- Limit how many agents work in one sandbox at once, and how much CPU and memory the agents of
  each person get on a host. A session whose agent ran out of memory says so, and what helps.
  See [ADR 0036](adr/0036-give-each-person-a-share-of-a-machine.md).
- Administrators manage groups and membership, grant or revoke the Runner
  role per machine for users or groups, and drain or take machines offline.
  New members inherit the group's grants.
- Enforce the machine budget across all users and backends on the machine,
  alongside each user's share. Check and reserve capacity together so concurrent
  launches cannot take the last slot twice. Count delegated agents too.
- Administrators set a machine storage budget and per-user storage caps on
  each machine. Count running, stopped, locked, and recoverable workspaces
  against both limits. Warn before either fills and block further growth at
  the cap. Preserve existing files until normal expiry or explicit deletion.
- Three active agents sharing a sandbox use three agent slots and one sandbox
  slot. When the last agent finishes, an idle running sandbox still occupies
  its slot and resource allocation. Stopping it releases compute and its slot.
  Retained files in a stopped persistent sandbox still use storage.
  [Try the capacity example](concepts.html#capacity).
- When the selected machine lacks capacity, show the limiting resource in
  OpenCode. Offer to queue the task on that machine or let the user select
  another compatible machine. Recheck access and capacity before starting
  queued work. Keep queued tasks on the machine the user chose.
- Draining blocks new tasks and lets current tasks finish. Removing a grant
  requires checking remaining direct and group grants. When a user loses the
  last Runner grant, immediately stop their work on that machine, revoke
  active access, and block new launches. Lock persistent sandboxes for an
  administrator-configured period on that machine, defaulting to 30 days
  from loss of access. Notify the user of the deadline and warn again before
  deletion. Restoring access before expiry unlocks the files without restarting
  work. Delete still-locked sandboxes at expiry.
- Owners may delete their own locked workspaces without reopening them.
  Administrators may delete a locked workspace early after explicit confirmation.
  Audit the administrator's action and notify the owner. Deletion authority
  grants no access to the contents.

### Choosing a machine and environment

- Each environment belongs to one user. The owner edits its settings.
  Runner access to a machine grants no access to another user's environments.
- After sign-in, show the user the machines available to them. Let the user
  save an environment once and select any authorized, compatible machine at
  launch. Each sandbox and its files stay on the machine where it was created.
- List “This computer” first, then all authorized machines. Show platform,
  capabilities, available capacity, operator, and readiness. Explain busy,
  offline, draining, or incompatible states. Omit unauthorized machines.
- Show each machine once. Keep sandbox backend selection in operator
  policy. Users see capabilities and compatibility in OpenCode and web
  settings. They do not need to select a runtime or hypervisor.
- From the chosen machine, open “New environment” in web settings. Start with
  a compatible template. Set a name, resources, persistence, tools, and
  permissions, then attach connections and choose repositories to check out.
- Users choose whether an environment creates disposable or persistent
  sandboxes. Persistent sandboxes retain local state across stops and starts.
- Before a user voluntarily stops a disposable sandbox, warn that teardown
  deletes local files. Show detected uncommitted changes, untracked files,
  and unpushed commits. Flag any inconclusive Git checks. Let the owner cancel
  or explicitly discard the workspace. Never push automatically. This prompt
  must not delay a security-related stop.
- A client disconnect only detaches the client. Allow the user to reconnect
  from another device. Keep the sandbox running through completed tasks,
  subject to operator limits, revocation, or machine failure. Count idle
  sandboxes against capacity while they run.
- Put a personal sandbox to sleep once nobody has used it for as long as an
  administrator chose for its host, 30 minutes by default. Its files stay, and the
  next prompt wakes it up. Work in progress and an owner's own choice to keep it
  running prevent that. If a prompt waits only for its owner's own share, put an
  unused sandbox of theirs to sleep after two minutes, whichever kind it is.
  See [ADR 0045](adr/0045-unused-sandboxes-sleep.md).
- If a host worker loses contact with the platform, block new launches
  immediately. Stop work locally once the host's outage limit has passed
  since the last successful authorization check, even if the host still has
  internet access. The default limit is 60 seconds. An administrator can set a
  longer limit per host so restarts and upgrades don't interrupt work. Show
  that revoked access can take that long to apply during an outage. Preserve
  persistent files and recheck access before allowing work to resume.
- After a forced stop due to lost contact, release compute and retain the
  disposable sandbox's locked workspace for a recovery window starting at
  the stop. The environment owner chooses the duration (default 24 hours,
  zero for immediate deletion). Apply the administrator's per-machine maximum.
  Show the effective window before launch and the deletion deadline after
  stopping. After access is rechecked, the owner can recover files or explicitly
  restart. Delete unrecovered workspaces when the window expires.
- Give each user one long-lived personal sandbox on each machine that they set
  up. All of their sessions there use it, so they sign in to tools and install
  them only once. Each session gets a folder of its own with its own copy of the
  code. See [ADR 0024](adr/0024-one-personal-sandbox-per-machine.md).
- Folders in a sandbox keep work apart, but don't protect it. Say so where
  people start a session. File tools ask before they leave the session's folder.
- Let the user start a session in a new sandbox of its own, for code that they
  don't trust.
- Users set up a machine once on the web page. OpenCode only offers machines
  that are set up, and opens the web page if there are none or a new one.
- Before a user resets their personal sandbox, show the sessions that use it and
  their uncommitted and unpushed work. Those sessions stay readable.
- The machine sets the size of its sandboxes. Users of different machines, and
  different users, never share a sandbox.

### Sandbox files

- Git is the usual way to exchange code between the user's computer and a
  remote sandbox.
- The owner of a sandbox can also look through its files on the web page,
  download files and folders, and upload files such as a screenshot or test
  data. See [ADR 0029](adr/0029-files-pass-through-the-server.md).
- They can also add files to a prompt, up to 200 MB on the web page or from a
  phone, and 20 MB in OpenCode. The agent gets them as files in its sandbox, and the AI is shown
  pictures. Only the person can choose which files. See
  [ADR 0032](adr/0032-files-of-a-prompt-wait-on-the-server.md).
- Files from a sandbox never run or open as a page on the server's address.
- Hidden files can contain saved logins. Leave them out until the owner asks
  for them, and say so.
- Say if something is missing from a download, or if it was cut off.
- Changing, renaming, moving and deleting stay with the agent and the
  terminal. Defer user-managed storage volumes.

### Terminals

- Let users open terminals in their own sandboxes from a browser, also on a phone that only
  accepted the server's own certificate in a warning. Nobody else can, including administrators.
- Programs go on when the page closes or the connection breaks, and the next page shows their
  last output. Forget a terminal 24 hours after a person last used it.
- Close terminals as soon as their user signs out, loses access to the machine, or stops, resets
  or deletes the sandbox.
- Never store or log what is typed or shown. Tell users that whoever runs the server, and
  programs in the sandbox, could read along.

### Development servers and port forwarding

- List detected listening ports privately for the sandbox owner in OpenCode
  and on the web page. Allow manual port entry. Detection alone never exposes
  a service. The owner selects one port and explicitly opens a preview or
  starts a forward.
- At launch, let the sandbox owner open a private browser preview from
  OpenCode or web settings, and see it next to a session's conversation on the web page. Require platform authentication and isolate
  preview content from the platform's settings and administrative pages.
- Let the owner share one port with a link. Only people who are signed in to the platform and have it can open a preview, and they get
  nothing else of the sandbox. It ends when the owner stops sharing, and after 7 days.
- Also support explicit TCP forwarding from a sandbox service to a loopback
  port on the owner's device. Keep sandbox services off the LAN.
- Opening a port covers whatever listens on it in that sandbox, so a
  development server can restart. Show which program listens now. While none
  does, say so and keep trying. Close the preview or forward when the owner
  closes it, signs out or loses access, when the sandbox stops, or after 24
  hours without use.

### Shared local models

Agreed on 27 December 2026. See [ADR 0039](adr/0039-model-requests-go-through-the-server.md) and
the [research with the design](research/shared-models.md).

- Administrators add existing self-hosted model servers, such as vLLM, Ollama or llama.cpp, and so
  can people whom an administrator allows to. Giving that right says that they can point the swarm at
  addresses in the private network. They manage what they added, and administrators everything.
- A model server has an address, an optional key, and where it is reached from: the swarm's server
  or one of the hosts. From a host, one that only listens on that computer works too, without opening
  a port. It can also run on a computer that never joins the swarm.
- The model server is somebody else's work. The swarm doesn't install it, or download or load models.
- Support OpenAI Chat Completions, Anthropic Messages, OpenAI Responses and Ollama's own API. Each
  published model uses one of them. Requests and answers pass through unchanged, also while they
  stream. The swarm never translates.
- List the models of a server, and let people enter one by hand. New models stay hidden until
  somebody publishes them, for everyone, certain people or groups. Neither the Runner role nor being
  an administrator gives access to a model.
- Where a server doesn't say how much context a model has, or whether it handles tools and
  pictures, whoever publishes it enters that. Warn if the context is too small for coding.
- Requests always go through the swarm's server, from OpenCode, agents and sandboxes. It checks
  access and limits, and never shows the address or key to anyone who uses the model. Only the known
  paths of the four protocols pass, and redirects aren't followed.
- Show models that a person may use under “Shared local models” in OpenCode's own `/models`, for
  local and remote sessions. Selecting one leaves the agent, its files and its machine in place.
  They need no key and no setup.
  [Try the model picker and simulate an outage](concepts.html#ai).
- Agents can use their model even if their sandbox has no internet access. Neither agents nor
  sandboxes get any other way into the private network.
- Every sandbox has a local address for the models that its owner may use, without a key. It is on
  from the start, for all programs there. Their requests count for the owner.
- Whoever adds a server sets how many requests it handles at once, and can set a lower number for a
  model. This is separate from the limits for sandboxes.
- Waiting people take turns, however many requests each has waiting. Someone new comes next, and
  running requests finish. One person may use every free place while nobody else waits.
- Allow limits for one person and model, for requests at once and per minute. They are empty at
  first. Leave daily and monthly token budgets out of scope.
- When access ends, a model is hidden or a server is removed, running requests end and new ones are
  refused, everywhere.
- If a model isn't available, the session pauses and keeps its work. Its owner tries again or picks
  another model. Nothing switches by itself, and nothing suggests a paid service.

### AI connections

- Let users add and name private AI connections in personal web settings.
  Support multiple accounts per provider and separate connections for
  subscriptions and API keys, even on the same account.
- Support OpenCode access to Codex models with a ChatGPT plan where permitted
  or an OpenAI API key, Claude models with an Anthropic API key, OpenRouter
  API keys, Claude models with their own Claude plan, and additional API
  providers. Show the connection name, provider, billing method and whether
  the connection is eligible for delegation.
- Let people copy an API key that they saved in OpenCode to the server, after
  they confirm what goes where. Only for Anthropic, OpenAI and OpenRouter, and
  never a sign-in or a plan. Show which device added a connection.
- Let people use all of their AI connections on every machine they may use.
  Administrators don't choose which AI services or models are used where.
- Show the owner's saved connections automatically in OpenCode on authorized
  machines. Reuse configuration without per-machine setup. Show when an
  official client requires a sign-in on the selected machine.
- Let users attach AI connections to each environment by reference. Allow
  one optional default across personal AI connections and shared local models.
  In OpenCode, choose one compatible, allowed connection or model per task.
  Grant the task access only to that choice. Keep credentials out of
  templates and exported settings.
- Let the owner change the model or the AI connection of a running session from
  OpenCode. It counts from the next prompt, and the history shows where. Say
  before the change what the agent won't know afterwards. The web page only
  shows the model.
- When a connection reaches its limit, show the status without prompting
  the user to switch to API billing. Let the user initiate a swap to another
  compatible, allowed AI connection or shared local model. Replace the task's
  previous grant. Never switch automatically.
- Honor each provider's client restrictions. A subscription restricted to
  Claude Code is only used through the official, unmodified program.

#### Claude plans

- Let people use their own Claude plan, such as Pro or Max, for agents in the swarm. They
  sign in to the unmodified Claude Code on each host themselves, and pay Anthropic directly.
  Preserve its built-in authentication choices.
- Claude Code runs only in the person's agent daemon on that host, and only answers. OpenCode
  runs the agent, its tools and its approvals.
- Keep each login only in the person's agent daemon on that host. Show whether they are signed in.
  When a login ends, they sign in again.
- Let people have several plans, also on one host, each with a name they choose. A session uses
  exactly the one that its owner chose, and so do its subagents. A limit, an ended login or
  signing out of one changes nothing about the others.
- A plan has one name for all of the person's computers, with a login on each. They sign in on each, can stop at any point
  and go on later. A session only ever uses the login on its own host. Nobody compares Claude accounts, so ask the person.
- Leave the login under Claude Code's control. Never collect, copy, synchronize or proxy it.
  Keep it out of sandboxes, the server, history, logs and agent context. Whatever shows
  Claude Code's sign-in must not record it.
- Let people sign in on a web page, also on a phone, and come back to it later. OpenCode leads them there and says when it worked. Show them Claude
  Code's own questions. Never offer a shell next to an agent daemon.
- Everyone can use their plan on every host where they have a machine, without an
  administrator. Before they sign in, explain that the plan has to be their own, that only
  they may use it, and that what agents read goes to Anthropic.
- Download Claude Code when the first person on a host wants to sign in, and not before. Show
  that this takes a moment, and what to do if it fails.
- Ask Anthropic before this is offered to others in a public release.
- Never fall back to API billing or another account when a login ends or a plan hits its
  limit. The session says so and waits for its owner. At a limit, it can't change to another Claude
  plan, only to an API key or a ChatGPT plan.
- Delete a login when its owner signs out or loses access to the host's machines.

See [ADR 0023](adr/0023-claude-plans-stay-in-the-agent-daemon.md),
[ADR 0037](adr/0037-only-claudes-sign-in-runs-next-to-a-daemon.md),
[ADR 0049](adr/0049-each-claude-plan-has-a-folder-of-its-own.md) and
[ADR 0075](adr/0075-a-plan-has-a-login-on-each-computer.md).

#### ChatGPT plans

- Let people use their own ChatGPT plans for agents on every host where they have a machine,
  without an administrator. They sign in on each host themselves.
- Before they sign in, show OpenAI's own words about "a remote runtime only that user controls"
  and about multiple accounts, with a link to its terms. Say that whoever has root on the host
  could read the login, and that nobody asked OpenAI. Each person decides for themselves.
- Link there to a page that says what happens with their data. It opens without signing in.
- Keep each login only in the person's agent daemon on that host. Keep it out of sandboxes, the
  server, devices, history, logs and agent context.
- Let people have several accounts, also on one host, each with a name they choose. A session
  uses exactly the one that its owner chose, and so do its subagents.
- An account has one name for all of the person's computers, like a Claude plan. Their agent daemons check that it is the same one on
  each, and the server never keeps anything about that. Ask the person if the daemons can't tell.
- Never choose or change an account automatically. At a limit, the session says so and waits,
  without mentioning another account or connection. It never keeps its owner from trying again.
- Let people sign in from OpenCode, also without a browser on the same computer, and on the web page, also on a phone. Check that the
  link leads to OpenAI and nowhere else before it is opened.
- Signing out ends the login at OpenAI and deletes it on the host. If OpenAI doesn't confirm that,
  delete it anyway, say so at once, and say where to end it in ChatGPT.
- Delete a login when its owner loses access to the host's machines.
- Count the tokens of a plan without a cost.

See [ADR 0033](adr/0033-chatgpt-plans-are-each-persons-own-decision.md),
[ADR 0075](adr/0075-a-plan-has-a-login-on-each-computer.md) and
[what a real plan still has to show](research/chatgpt-plan-first-try.md).

Provider references: [OpenAI's terms for signing in with ChatGPT](https://openai.com/policies/sign-in-with-chatgpt-terms),
[hosted Claude Code and credential rules](https://code.claude.com/docs/en/legal-and-compliance),
[remote login and multiple accounts](https://code.claude.com/docs/en/authentication),
[Agent SDK restrictions](https://code.claude.com/docs/en/agent-sdk/overview#get-started),
and [Max monthly API credits and overages](https://support.claude.com/en/articles/17154008).

### OpenCode agent runtime

- At launch, OpenCode runs all managed agents, including local orchestrators,
  interactive remote agents and delegated sub-agents. Reuse OpenCode's model
  calls, tools, session history and permission prompts. The platform enforces
  task grants, isolation, budgets and plan approval across all entry points.
- For cross-machine delegation, start a separate OpenCode session for the
  sub-agent on the selected machine and link it to the originating session.
  Apply the same rules to work requested through MCP.
  See [ADR 0002](adr/0002-opencode-agent-runtime.md).

### OpenCode client

See the [OpenCode integration feasibility review](research/opencode-feasibility.md)
for tested behavior, remaining risks and proposed validation steps.

- Use OpenCode as the primary client. It's the main interface for people who
  write code, and the web page is for administration, setup and checking on
  agents from elsewhere. Let the user select a machine per task
  inside the OpenCode CLI and other OpenCode apps. One client must support
  both local and remote agents. Custom plugins are acceptable.
- Target two installs on the user's device: standard OpenCode and our plugin.
  After connecting to the self-hosted platform and completing setup, the
  user should launch OpenCode normally. Bundle and manage any required
  companion with the plugin. Require no separate service installation,
  manual process startup, port configuration or `--server` flag from the user.
- Prefer a standard, unmodified OpenCode installation. Use supported
  configuration, plugins and public APIs wherever possible. If a required
  workflow appears to need a fork or custom build, document the gap and
  discuss alternatives with the user before committing to that approach.
- A plugin or launcher may start a local companion service on demand to
  present local and remote sessions through one endpoint. Keep local work
  on the user's device. Remote tasks must continue when the client or
  companion disconnects. Running the companion does not enroll the device
  as a swarm host.
- Start setup in OpenCode. Its machine picker and setup commands open
  self-hosted web settings for sign-in, accounts, permissions, and environment
  editing. Return to OpenCode to launch work.
- Launch with both interactive remote sessions and delegation. Users must be
  able to switch between local and remote sessions in one running OpenCode
  client. Opening a second client in another terminal tab or window does
  not satisfy this requirement. A remote session stays on
  its selected machine and supports chat, approvals, diffs, and follow-ups.
  A delegated task reports progress and results to the originating conversation.
- In the originating session, show a live panel with each sub-agent's task,
  machine, status, and latest update. Let the user open the sub-agent's session
  for details. Surface blockers, approval requests, and final results in the
  main chat.
- Let the user correct a sub-agent directly in its session while the other
  agents continue. Send the orchestrator a short task update and keep the
  rest of the side conversation private from it. Changes outside the approved
  scope still require approval.

### Agent communication

- At launch, limit agent discovery, messaging, and task handoff across machines
  to agents belonging to the same user. Neither role assignments nor group
  membership reveal another user's agents.
- By default, the orchestrator and sub-agents in an approved delegation plan
  can discover and message one another directly across machines. Agents
  outside the plan remain invisible unless the owner explicitly connects
  them. Sharing a user, repository, or environment alone grants no visibility.
- Agents can act on peer messages within their own approved task and limits.
  For example, a tester may rerun its assigned suite after a peer reports a
  fix. A message cannot grant tools or credentials, expand the recipient's
  task, or authorize a new task.
- At handoff, give the sub-agent only the task brief: objective, constraints,
  acceptance criteria, and Git references. Show the brief and selected
  AI connection or shared local model during plan approval. Keep the
  originating conversation, tool output, and attachments out of the handoff.

### Model Context Protocol (MCP)

- Let users manage their own work from MCP-capable assistants outside
  OpenCode. Enforce the same user isolation, machine access, environment
  restrictions, and task limits as in OpenCode.
- Before an assistant starts work through MCP, require the user to approve
  a delegation plan in trusted web settings. Show the task briefs, machines,
  pinned environments, connections, and limits. Only the approved tasks
  can launch. Queued tasks can start while the user is offline after the
  usual access and capacity checks. Expanding the plan requires new approval.
- Offer administrative tools only in a separate management context explicitly
  authorized by an administrator. Ordinary coding agents remain limited to
  task grants even when their user is an administrator.
- Require a separate human confirmation for every administrative change
  requested over MCP. Show the exact action, target, and consequences in
  trusted web settings. Only the administrator can approve that specific
  change there. Neither the assistant nor content it reads can approve it.
- Limit administrative MCP reads of other users' work to operational data:
  status, resource use, and sanitized failure categories. Keep raw errors,
  prompts, logs, transcripts, and tool output out of MCP responses. Use the
  audited web interface to inspect redacted logs. Transcripts aren't there either.
- Let users share MCP servers on their own device, such as Playwright and its
  browser, with their remote agents. The plugin runs the calls and the server
  relays them, so the device opens no ports and sandboxes stay offline.
- Nothing is shared by default. The user picks each MCP server to share and
  approves its first use in each session. They can stop sharing at any time.
- Only the user's own agents can use or see these tools. When the device is
  offline, they show as unavailable and the agent can continue without them.
- MCP servers at a web address can be shared too, with a sign-in that is only for
  that and stays on the device. The question names the address. Tokens never reach the
  swarm's server, agents, or logs.
- Shared tools can reach outside the sandbox, so say so before sharing. Start
  shared browsers with an empty profile unless the user chooses their own.
- Treat what these tools return as untrusted.

### Git connections

See [ADR 0001: Git hosts enforce repository access](adr/0001-git-host-authorization.md)
and the [setup walkthrough](concepts.html#setup).

- At launch support tokens, SSH keys, and browser-based OAuth for GitHub
  and GitLab. Support plain Git over SSH. SSH alone provides no provider
  API authorization for issues or pull requests.
- Store named, private Git connections under the user. Users can add a
  connection while editing an environment or select one from personal settings.
  Reuse it by reference across environments. Rotation and revocation apply
  everywhere it is used. Keep credentials out of templates and exported settings.
- The Git host enforces repository, branch, and API permissions. Users configure
  those permissions at GitHub, GitLab, or their Git server. Use a separate
  connection for a different permission scope.
- Show verified connection scope where available and “Scope unknown” otherwise.
  Warn before enabling a broad or unverifiable credential. Anything allowed
  to use the connection may exercise its full provider-authorized scope.
- Start each environment with an empty checkout list. Search connected hosts
  and select individual repositories, or enter an exact remote URL for plain
  Git. Selection controls which repositories to fetch. Omitting a repository
  does not restrict access to it.
- Distinguish Git read/write access from provider API access for issues,
  comments, and pull or merge requests. Offer guidance on provider settings
  where available. Do not present local workflow preferences as security controls.

### Delegating work through Git

- A local agent can act as the orchestrator. The user commits and pushes
  the branch containing the work they want the remote sub-agent to see.
- Let the user approve a delegation plan once, including permitted machines,
  repository, AI connection or shared local model, tools, and limits. The
  orchestrator may launch the approved tasks without repeated prompts.
  Enforce the plan across all sub-agents and require user approval to expand
  its scope.
- Show the exact environment configuration and its permissions for each task
  when approving the plan. Pin that version. Edits to the environment do not
  change an approved plan. If a pinned version is unavailable, pause for
  approval before substituting another version.
- The sub-agent fetches that branch from the Git remote. Local uncommitted
  changes and unpushed commits stay local. The platform does not synchronize
  working directories or automatically commit or push the user's work.
- Direct each code-changing task to push to its own task branch. Report
  the commit and test results to the orchestrator. Leave merging to the user.
  Enforcing branch restrictions requires rules on the Git host. When read-only
  access is required, use a connection the provider restricts to reads.

### Operations

- Support multiple sandbox backends through one generic interface, so a new
  backend can be added without changing the server, agent daemon or clients.
  Target ordinary Docker containers, containers using gVisor, and VMs through
  QEMU, VirtualBox and VMware Fusion. These can
  overlap: Docker can use gVisor, and a VM backend can use QEMU. A long-lived
  VM or container registered as a host can itself host sandboxes when
  it meets the isolation and resource requirements.
- Check the machine's backend against the approved environment and mandatory
  security rules. Reject an incompatible launch. Never relax a required protection to
  work around a missing or failed backend.
- At launch, one Linux host must be able to run the client, platform
  services, storage, and isolated agents for multiple users. After installation,
  an external AI provider may be the only required online service. This setup
  must work without a second host, VPN, hosted identity service, or cloud relay.
- Self-host the control plane. Use the existing VPN for remote access in the
  first deployment.
- Support self-hosted inference at launch. Aim for fully disconnected operation
  as well, including local access to dependencies needed by offline workflows.
- Manage machines, users, access rules, and environment templates in web settings,
  stored in the database. Record each change in the audit log. Document and test
  backup and restore.
- Support concurrent agents up to each machine's available capacity.

## Candidate infrastructure for the first deployment

The pool can use a subset of these hosts. The home and office networks share
a site-to-site VPN.

| Site | Available hosts |
| --- | --- |
| Home | Linux server (64 cores, 125 GB RAM, media and game servers, container and Windows VM hosting), Linux blade, Mac Studio, two Mac minis, Windows gaming PC |
| Office | Linux machine, Mac Pro |

## Deferred: user-contributed hardware

Only administrator-managed hosts join the swarm at launch. Local work
on a user's own computer does not enroll it in the swarm. If contributions
return to scope, revisit owner grants, administrator approval, explicit
user trust, aggregate-only owner visibility, and trust after ownership changes.

## Open questions

- How should an approved plan respond if a Git host expands an attached
  credential's scope after approval?
- Which workflows must work without internet access?
- How should the public project, private deployment configuration, and individual user settings be separated?
- Which machines, clients, and agents must be trusted with which data?
- How should sandboxing apply to local work?
- Which hosts have suitable GPUs, and what capacity can they spare?
- Does our own daemon built on the OpenCode SDK hold up as the runtime host?
  This is the working assumption after the [embedded daemon test](research/opencode-feasibility.md#embedded-daemon-test),
  not a final decision. Concurrent users, the client API and full repository
  settings import remain untested. The fallback is a stock OpenCode server in
  each sandbox.
- Can a [plugin view alongside the existing service](research/opencode-feasibility.md#working-alongside-the-local-service)
  provide the full remote workflow inside plain `opencode`, or do we need
  native remote tabs? The [relay test](research/opencode-feasibility.md#independent-server-test)
  supported native tabs but [plugin setup ran too late](research/opencode-feasibility.md#plugin-only-startup)
  to select the relay at startup.
- Can Desktop and web clients match the [terminal's independent server test](research/opencode-feasibility.md#independent-server-test)?
  How should a companion securely discover new sessions and recover from
  interrupted VPN connections?
- Can we enforce sandbox placement and agent budgets for delegated work, and
  which provider sign-in methods are permitted on shared remote workers?
