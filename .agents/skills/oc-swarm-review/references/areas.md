# What to read and ask, by path

Search for the touched paths, and use only those rows. ADR numbers are files in `docs/adr/`. "CI leaves out" means that `.github/workflows/quick-check.yml` doesn't run
it. That list changes, so look there before you say it. Without that
file, as in old commits, name every suite that fits. In commands, `server`, `worker` and so on are `cargo test --locked -p swarm-<name> --test …`.
Most need Docker, PostgreSQL and built programs, which `./check` prepares. It shows each full command.

| Path | Read | Ask | CI leaves out |
| --- | --- | --- | --- |
| `crates/protocol` | `src/lib.rs` (comments of the two numbers), ADR 0030 "Workers that are older", 0055, `oldest/27/README.md` | deep.md, "Versions" | worker (all of `crates/worker/tests`), server `sessions` |
| `crates/server/migrations` | ADR 0030, 0008 | deep.md, "Database" | server `backup`, `sandboxes` |
| `crates/server/src/web*`, a new route | ADR 0010, 0012, 0017, 0030 "Closed" | deep.md, "Routes" | server `sessions` (has the test of all routes) |
| `crates/server/src/web/devices.rs`, `plugin/src/server.ts` | ADR 0017, architecture "Which versions work together" | deep.md, "Versions" and "Routes". Does the approval page still say all that a device can do? | plugin `plugin` (compares the two numbers) |
| `sessions.rs`, `session.rs`, `next_model.rs`, `live.rs`, `commands.rs`, `stops.rs`, `agents.rs`, `follower.rs`, `history.rs`, `background.rs` | ADR 0005, 0021, 0041, 0050, architecture "How work ends early" | Can anything but its owner's prompt make an agent go on? Is a stop kept until it is confirmed? | server `sessions`, `outages` |
| `sandboxes.rs`, `resets.rs`, `folders.rs`, `sleep.rs`, `line.rs`, `limits.rs`, `hosts.rs` | ADR 0024, 0036, 0045 | Is the host's row held while a slot is counted? Can an old report of a host win over a newer change? Does something that never fits hold up everyone behind it? | server `sandboxes`, `sessions` |
| `access.rs`, `people.rs`, `audit.rs` | ADR 0010, `docs/requirements.md` "Security and access" | Does someone who loses access through one group keep it through another? Does all work stop in the same change? Can strangers fill the audit log? | server `sessions`, `sandboxes` |
| `crates/server/src/worker.rs` | ADR 0013, 0021, 0030 | Is a report older than the server's last change ignored? Is it saved whole or not at all? Can one odd message end the connection for everyone on that host? | server `sandboxes`, `sessions`, `outages` |
| `certificate.rs`, `listen.rs`, `settings.rs`, `token.rs` | ADR 0022, 0061 | Does the fingerprint stay the same? Is anything but the redirect answered without encryption? | server `phones` |
| `delegations.rs`, `team.rs`, `plugin/src/plan*` | ADR 0051 | Does an approval name its version? Is the plan locked right after the person? | server `sessions`, plugin `plans` |
| `ai.rs`, `providers.rs`, `vault.rs`, `redact.rs`, `agent/src/cleaning.ts` | ADR 0009, 0034 | deep.md, "Secrets" | server `sessions` |
| `claude*`, `chatgpt*`, `plans.rs` in all parts | ADR 0023, 0033, 0037, 0049, 0075, 0028 | Does nothing change the plan or account by itself, or suggest it at a limit? Does the login stay in the daemon? Is Claude Code unmodified? Does "Stop" end the request at the service at once? Can an older answer hide a newer limit or problem? Does the text at `/privacy/chatgpt` still fit? | server `claude_plans`, `chatgpt_plans` |
| `identity*`, `password.rs`, passkeys, `sign_in_provider*` | ADR 0040, 0053 | Can someone lose their last way in, or the last administrator with a password or passkey? Does each change need a recent proof? Is anything of a provider's own words shown? | web `passkeys`, `provider` |
| `git*.rs`, `repositories.rs`, `clone.sh`, `logins.*` | ADR 0001, 0020, 0031 | Does the login end when access does? Can code of a repository run while it is cloned? | server `git_connections`, worker `logins` |
| `files.rs`, `zip.rs`, `prompt_files.rs`, `picture.rs`, helper `browse*` | ADR 0029, 0032 | Can the browser ever open a file as a page? Is something missing said? Does anything follow a link out? | server `files`, `prompt_files`, worker `browse` |
| `terminals.rs` | ADR 0027, 0037 | Nothing logged? Ends with the sign-in? Never a shell next to a daemon? | server and worker `terminals`, web `terminals` |
| `previews.rs`, `opened.rs`, `ports.rs`, `forwards.rs`, `own_cookies.rs`, `site.rs` | ADR 0038, 0046, 0047 | Can the program in a sandbox get or set a cookie of the swarm? | server `previews`, `ports`, `forwards`, web `previews`, `preview-*` |
| `model*.rs`, `turns.rs`, `agent_requests.rs`, `sandbox_models.rs`, worker `models.rs` | ADR 0039, `docs/research/shared-models.md` | Only known fields? Address checked at each connection, no redirect? Address and key hidden, also in errors? A route for sandboxes has no sign-in: are the worker's word, the owner and "closed" checked each time? | server `sandbox_models`, `sessions`, worker `models`, plugin `shared-models` |
| `sharing.rs`, `shared_calls.rs`, plugin `share*`, `mcp.ts`, `oauth.ts` | ADR 0035, 0048 | Is a call never sent twice? Does the server ask, and not the daemon? | server `sessions` |
| `phones*`, `crates/phones` | ADR 0056, 0057, 0060, 0061 | Is each new route of OpenCode decided? Does nothing name another person? | server `phones`, `cargo test -p swarm-phones`, plugin `phones`, web `phones*` |
| `usage.rs`, `totals.rs`, `own_usage.rs` | ADR 0028 | Does it limit anyone by these numbers? Do administrators learn more than finished days, or more than the person sees? | server `sessions` |
| `backup.rs`, `comeback.rs`, `deploy/backup`, `restore`, `upgrade` | ADR 0030, 0044, 0064 | deep.md, "Restore" | server `backup`, `sessions` |
| `builder*`, `packages*`, `versions*`, `programs.rs`, `updates.rs` | ADR 0055, 0059, 0062 | Can a version give the server or a host something after it ran? Can people go back? | server `versions`, `programs`, `./check-update` |
| `crates/worker` | ADR 0007, 0013, 0014, 0015, 0026, 0052 | deep.md, "Trust". Does it work on every backend, without the server knowing which one? | worker (all of `crates/worker/tests`), and again with `SWARM_TEST_BACKEND=qemu` |
| worker `qemu*` | ADR 0019 | Is time to save work bounded by progress and not by a fixed number? Is what can't be closed said on the page? | worker `qemu`, `confinement`, server `virtual_machines` |
| `crates/helper` | ADR 0007, 0013, 0027, 0052 | It runs beside hostile code, so nothing may rely on it. Does it listen on a new port? Then that goes into `own_port` in `crates/protocol/src/lib.rs`. `unsafe` only in `device.rs` and `libproc.rs` | worker `helper`, `virtual_network` |
| `crates/accounts`, worker `accounts*`, `direct.rs` | ADR 0054, `crates/accounts/README.md` | It is root. Does every row of its table still hold? Does it take anything but words, an ID and numbers? Any new dependency? | `cargo test -p swarm-accounts`, worker `directly_on_the_host`, server `directly_on_a_real_host` |
| `agent/` | ADR 0002, 0003, 0015, 0016, 0018, 0020, 0059 | Does it need something new from its worker (`OLDEST_WORKER` in `label.mjs`)? Can older programs still read its files? Is every OpenCode setting of a project still off? | `npm run test:older`, server `sessions`, worker `agent_*` |
| `plugin/`, always | | "Plugin" below | plugin `npm`, `plugin`, `phones`, `plans`, `remote`, `shared-models`, and all again with `npm run test:newer` |
| its `signin*`, `account.ts`, `certificate.ts`, `swarm.ts` for connecting | ADR 0017, 0022, deep.md "Trust" and "Secrets" | Does the server prove its key before anything is sent? | |
| its `native*`, `remote.ts`, `answer.ts`, `turn.tsx`, `tools.ts` | ADR 0042, `docs/research/local-agents.md` | Can a local agent get what a remote one wrote, or the other way round, without its person? | |
| its `apart.ts` | ADR 0042 | Can an agent of this computer reach a remote session with a new tool or route of OpenCode? | plugin `local-agents` |
| its `keys.ts`, `accounts.ts`, `careful.ts`, `drop.ts`, `attached.ts` | ADR 0032, 0034 | Is anything read or sent that the person didn't choose? | |
| `web/` | ADR 0010, 0012 | Does the server check the same thing itself? Mantine first. Does it work on a phone? Is it only for administration, setup and looking after agents? Does it or a test in it import a new file from outside `web/`? Then `deploy/Dockerfile` needs a `COPY` for that, or the image can't be built | `npm test` in `web/` (all of it), `./check-images` |
| `deploy/`, `update`, `version`, `release`, workflows | ADR 0022, 0064, 0065, 0066, `docs/releasing.md` | "Publishing" below | `./check-images`, `./check-ready-made`, `./check-update`, server `backup`, `new_host` |
| `AGENTS.md`, `CONTRIBUTING.md`, `docs/agents/` | The newest version on the base | Does the new rule fit all the others there, and what the repository really does? | |
| A new package in any `package.json` or `Cargo.toml` | | Is it needed? Is its version in the lock file? Does it get into what people install, or into the plugin? | |
| `site/`, `docs/`, `README.md` | words.md | words.md | nothing. Nobody looked at the page unless the description says so |

## Plugin

- Slots, dialogs and hooks are OpenCode's. Their types are in the package `@opencode/plugin`, in the version of `plugin/package.json`. Reading
  them doesn't need the change to run.
- OpenCode installs it from npm or straight from Git. It can't use a file outside `plugin/`, and `package.json` can't have `build`, `prepare` or
  similar scripts. **What is merged runs on people's computers** within a day, on `develop` and `main`, whatever CI says later.
- Whatever someone needs while coding has to work here, and not only on the web page.
- An exception in a hook makes OpenCode drop the whole plugin with its protections. Do changes to agents, models and tools catch everything?
- It shows text of others, so control characters go out and commands stay exact. It opens nothing because of an answer, except the
  checked link to OpenAI, and listens only on `127.0.0.1`.
- Nothing that may have an effect is sent twice by itself. A question that isn't only yes or no needs a `kind`.
- Losing the server never blocks OpenCode. "Can't read it right now" isn't "signed out": `isMissing` in `account.ts` knows the difference.
- `web/` and `agent/` use some of its files. Then the `COPY` lines in `deploy/Dockerfile` have to have them.

## Publishing

- A push to `develop` publishes a beta, and one to `main` may publish a stable version. Everything counts as code except `docs/`, `site/`,
  `*.md`, the license and the scripts for pictures.
- Is each action of others pinned to a commit? Does a job that builds or runs packages have no right to write? Does nothing from a commit,
  ticket or pull request get into a command?
- No file has the version. Downloads are checked against the tag, and never replaced by a build without being asked.
- A failed upgrade has to leave the old server running. `./deploy/upgrade --without-update <folder>` always has to work.
