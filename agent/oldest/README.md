# What the oldest worker offers

An agent daemon runs on workers from `OLDEST_WORKER` in `../label.mjs` on. The name of the folder in
here is that version, and the folder has all that the daemon can count on:

- `swarm/v1/*.proto`: what the helper in a sandbox understands and answers, as it was.
- `worker.json`: the environment that the worker gives a daemon, where it puts Claude Code, and how
  it has people sign in to that.

`../tests/whole.mjs` stands in for a worker with only this, so every test of the whole daemon fails
once that asks for more. `../tests/oldest.test.mjs` has the daemon use everything. A field that the
daemon can do without, because older workers skip it, goes into `SKIPPED` in `whole.mjs`.

Nothing here changes when `PROTOCOL_VERSION` rises. If the daemon really needs more from its worker,
raise `OLDEST_WORKER`, rename the folder, copy the `.proto` files from `crates/protocol/proto` again
and bring `worker.json` up to date with `crates/worker/src/agents.rs`. Hosts with an older worker then
have to be updated before they can get a new OpenCode.
