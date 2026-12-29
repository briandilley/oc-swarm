# OpenCode Swarm

**Work with agents on your own machines, from the OpenCode that you already have.**

This is the plugin for [OpenCode](https://opencode.ai/). It adds the command `/swarm`. Choose one of your machines there, and a
remote agent opens as a normal session, next to your local ones. It works in a sandbox on that machine, and goes on when you close your
laptop.

The plugin needs a swarm: a server that you or someone you know hosts. [Here is how to start one](https://github.com/briandilley/oc-swarm#install).
Without a swarm, the plugin does nothing.

## Install

You need OpenCode on macOS or Linux, tested with version 2.6.7, and on Linux also with 2.7.0:

```sh
opencode plugin add oc-swarm@latest
```

Then open OpenCode, run `/swarm`, and enter the address of your swarm.

With `@latest`, OpenCode installs new versions by itself. Without it, OpenCode asks you first: `/plugins` says **update available**, and
Ctrl+U installs it.

OpenCode Swarm is young. As long as there is no stable version, this is the newest beta.

## More

- [Website](https://ocswarm.com/)
- [Guide to the plugin](https://github.com/briandilley/oc-swarm/blob/main/docs/guide/opencode.md)
- [What works today](https://github.com/briandilley/oc-swarm/blob/main/docs/guide/status.md)
- [Report a problem](https://github.com/briandilley/oc-swarm/issues)

MIT license.
