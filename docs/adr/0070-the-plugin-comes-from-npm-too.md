# The plugin comes from npm too

OpenCode installed the plugin only from an address of our Git repository. That is long, needs Git, and nobody can remember it.

**Each version of the swarm also goes to npm as `oc-swarm`,** so `opencode plugin add oc-swarm@latest` is enough. It is the same source. The
way from Git stays, and nothing changes for people who use it.

- **The guides say `@latest`.** OpenCode 2.6.7 updates such a line by itself, as it does with a branch of Git. With only `oc-swarm`, or with
  `@beta`, it asks first.
- **Betas are `latest` until there is a stable version.** Otherwise everybody would stay on the first beta, or need another command
  that is wrong later. After that, betas are `beta`, and `latest` is only for stable versions.
- **Only our workflow at GitHub publishes.** npm trusts it by its file and its environment, so there is no token that could leak. It may publish,
  but not move a tag later, so each version gets its one tag while it is published.
- **It is the last job of a release.** What goes wrong at npm can't hold up the server and the hosts, and a second run finishes it.
- **The package in the repository keeps its name, `swarm-plugin`, and stays private.** `plugin/npm/pack.mjs` writes the one for npm. Another name in
  the repository would change what OpenCode has installed for everyone who follows a branch, and nothing would be better for them.
- **The number is only in the package for npm.** The plugin reads it there, and asks npm which versions exist.
