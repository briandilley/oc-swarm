# Sandboxes have no network and use a proxy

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
