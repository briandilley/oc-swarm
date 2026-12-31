# Devices forward ports as raw bytes, and the server looks for its own cookies

A preview only shows web pages in a browser. For a database, or a program that insists on
`localhost`, a person can bring a sandbox's port to their own computer. OpenCode listens there while
it is open, and each connection that a program makes gets a connection of its own to the server.
**The server passes on every byte, and doesn't read it as any protocol.**

Browsers send cookies to every port of a host, and they don't care who listens there. So a browser
that opens a forwarded port may send along what signs it in to the swarm. That only happens if
OpenCode and the swarm have the same host for the browser: on the server's own computer.

## What the server does about cookies

It looks at each line that goes to a program, for as long as a connection lives. If a line could be a
`Cookie:` header, it looks at the cookies' names, in however many pieces they arrive.

| It finds | It does |
| --- | --- |
| The swarm's sign-in | Ends the connection before the value passes, and says why if the program hasn't answered yet |
| What opens a preview | Overwrites the value with as many `x`, so that the program can't use it |
| Encryption from the first byte by something that wants to speak HTTP | Refuses it, because nobody could look inside |
| Other encryption, such as a database's | Passes it on |

The cookie of previews doesn't end the connection. On the server's own computer, previews and
forwarded ports are both at `127.0.0.1`, so a browser that showed one could open no other.

We didn't read HTTP instead, because then the server would have to understand requests exactly like
every program does. Whoever finds a difference gets a cookie through. A line that only looks like a
header costs one connection at most.

OpenCode shows `127.0.0.1` with the port, or `localhost` if the swarm itself is at `127.0.0.1`.

## Who can use a forwarded port

- OpenCode listens at `127.0.0.1` only, so nothing else in the network reaches it. **But every program
  and every person on that computer can**, and OpenCode says so before it opens one.
- On the server, only the device that opened a port can use it. Other devices of the same person can't.
- OpenCode checks the server's certificate before it sends its token, for each connection.
- It uses the sandbox's port number if that is free, and another one if not.

## When it ends

Riley closes it, quits OpenCode or signs the device out, loses access, the sandbox stops, nobody uses
it for 24 hours, or the server restarts. OpenCode says why and doesn't open it again by itself. If
only the network fails for a while, connections break and new ones work once it is back.

If OpenCode crashes, the server still has its ports. They end when that person needs their place
among 16 open ports, and OpenCode hasn't asked about them for a minute.

## What a hostile program can still do

- **On the server's own computer, it can replace the swarm's sign-in in the browser.** Riley opens a
  forwarded port at `127.0.0.1`. Its page loads something from the same port at `localhost`. The
  browser leaves out the sign-in there, because the request comes from another site, so it looks
  harmless. The answer can set a cookie with the name of ours. We tried this with Chromium 161: it
  works with HTTPS too, because browsers trust `localhost` without it, and the prefix `__Host-`
  doesn't help. The program can't read the old sign-in or act with it. But Riley is signed out, or
  is signed in as someone else if the program knows a sign-in of that account. Every program that
  serves pages on that computer can do the same, also without the swarm. OpenCode says so before it
  opens a port there: use another browser for it, or open the swarm by its network address.
- It can send requests to other devices at home and to other programs on the computer, like a preview.
- All forwarded ports share their cookies, with each other and with development servers that run on the
  computer itself. A program can read and change those. Previews of two sandboxes are never open
  together for this reason, but nobody can know which browser uses a forwarded port.
- Whoever runs the server could read along, as with everything in a sandbox.

## Consequences

- Development servers with HTTPS of their own can't be opened in a browser this way. **Open in browser** in `/swarm-ports` notices that
  and says so, because the browser would only show an empty error.
- Whatever a program sends on a line that starts with `Cookie: sign-in=` ends its connection.
- A reverse proxy in front of the server has to pass on connections that change their protocol
  (`Upgrade`), as for the worker. Tests do that with Caddy and nginx, see
  [ADR 0047](0047-previews-with-a-domain-need-a-second-one.md).
- When a program on the computer has sent everything, the program in the sandbox hears that and can
  still answer. The worker gives up if it then says nothing for 30 seconds. All other requests to a
  sandbox end at once when the server leaves.
- Forwarded ports and previews share the limits for open ports and connections.
- They aren't audited, like previews, terminals and commands.
