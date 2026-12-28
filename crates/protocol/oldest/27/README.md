# What the oldest workers say

The server lets in workers from `OLDEST_WORKER` on. The name of this folder is that version, and
the folder has what the version sends and understands:

- `swarm/v1/*.proto`: the messages between the server, the worker and the helper, as they were.
  `crates/protocol/tests/oldest.rs` compares them with the ones of today.
- `agent-daemon.mjs`: a stand-in for the agent daemon, because what that says is JSON without a
  schema. It refuses requests that lack something, and answers only what that version did.
  `crates/server/tests/sessions/oldest.rs` has the server work with it.

Nothing here changes while `OLDEST_WORKER` stays. When you raise it, rename the folder, copy the
`.proto` files from `proto/` again, and bring the stand-in up to date with `agent/src`.
