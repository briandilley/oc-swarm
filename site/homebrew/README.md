# Homebrew for OpenCode Swarm

[OpenCode Swarm](https://ocswarm.com/) runs OpenCode on computers of your own. This installs `oc-swarm`, the program that sets it
up and keeps it up to date, on macOS and Linux:

```sh
brew install briandilley/oc-swarm/oc-swarm
```

To update it, and then the server and the host on this computer:

```sh
brew update && brew upgrade oc-swarm && oc-swarm update
```

You get the newest stable version. As long as there is none, you get the newest beta. A new version is here about an hour after it came out.

## For maintainers

This repository only follows [briandilley/oc-swarm](https://github.com/briandilley/oc-swarm), where its files are in `site/homebrew`. Change
them there, and copy them here. [How versions come out](https://github.com/briandilley/oc-swarm/blob/main/docs/releasing.md#homebrew) explains
the rest. Problems with the program belong into [its issues](https://github.com/briandilley/oc-swarm/issues).
