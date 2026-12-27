# Sandboxes have no network and use a proxy

[ADR 0026](0026-machines-can-have-a-normal-network.md) makes this one of two choices for each
machine. Everything here is about machines whose sandboxes connect through the proxy, and
about agent daemons.

A sandbox has no network interface. The helper inside offers an HTTP proxy on
`127.0.0.1:3128` and passes its connections to the host worker, which decides what
they may reach. Environment variables point programs to the proxy.

The alternative was to give sandboxes a network and restrict it with firewall rules.
Those differ between Docker, virtual machines and operating systems, and a mistake
exposes the host. Here a mistake blocks a connection instead, and every kind of
sandbox works the same way.

The worker checks the name against the machine's approved destinations, looks it up,
and connects only to public addresses that don't belong to the host. It connects to
the exact address it checked, so a name can't change in between.

## Consequences

- Programs must support an HTTP proxy. Git over HTTPS and most package managers do.
  Git over SSH, Java build tools and Node's built-in `fetch` need extra settings.
- The worker sees which hosts a sandbox connects to, but not what it sends over HTTPS.
- An approved site can still pass data on. For example, code can be uploaded to any
  repository on an approved Git host.
- New machines start with a list of common Git hosts and package registries. It includes
  `api.github.com`, because `gh` needs it for nearly everything.
  - For sending data out, that adds nothing to `github.com`: code that brings a login of its own
    could already push to any repository there, and read every public one.
  - For a login in the sandbox, it does add something. `git` can only read and change code.
    Through the API, any code in there can also do the rest of what GitHub allows this login, such
    as writing, approving and merging pull requests. With a
    [connection](0031-each-person-has-their-own-github-app.md), that ends with the permissions
    of the person's app. A `gh auth login` in the sandbox usually allows much more. Without a
    login, nothing there can be changed.
  - An administrator who doesn't want that takes it off the list. `git` goes on working, and `gh`
    says what is missing.
- When the list for new machines changes, machines that still have exactly the last one get the
  new one with the update. An administrator chose every other list, so nothing changes those.
