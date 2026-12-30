# Previews have an address of their own

People can open a development server that runs in their sandbox in their own browser. We treat
everything it sends as hostile, because agents and packages wrote it. The browser has to keep it
away from the swarm's pages, which can do everything that the person can.

Browsers share cookies between all ports of a host, so another port alone isn't enough. A second
name would need a domain, and most people at home have none. **So a preview is at the server's IPv4
address, written as IPv6.** For browsers, `https://192.168.1.20:8080` and
`https://[::ffff:c0a8:114]:28080` are different hosts, and both lead to the same computer. On the
server's own computer, the swarm is at `localhost` and previews are at `127.0.0.1`.

The server never answers a browser that asks for the swarm at a preview's host. It sends people
on to the right address. There is no way to show a preview at the swarm's own host instead.

## Where we tried it

| Browser | Result |
| --- | --- |
| Safari 27.2 on an iPhone, over a VPN | Opens, cookies stay apart, live updates and WebSockets work |
| Chromium 161, Firefox and WebKit on macOS | Opens, cookies stay apart |
| Android, and Firefox on Windows | **Not tested** |

On the iPhone, a page there also tried to use, push out and replace the swarm's sign-in. None of it
worked.

## How a preview opens

1. Riley opens a port on the page of the sandbox or a session and gets a link. It works once, for 10 minutes.
2. The link first makes the browser forget what an earlier sandbox left there. Then it gives the
   browser a cookie, which only the server reads. It ends with the browser. A preview next to a session has
   [another cookie](0077-only-the-swarms-page-shows-a-preview-inside-it.md) than one in a tab.
3. The server passes each request to the program through the worker and the sandbox helper. The
   program believes that someone on its own computer asks for `localhost`, because many
   development servers refuse everyone else. It never gets our cookie.
4. Closing the preview, signing out, losing access, stopping the sandbox or a day without use cuts
   every connection at once. So does a restart of the server, which keeps all of this in memory.
   If an administrator changes the network, the worker restarts the sandbox. That cuts every
   connection too. The preview itself also closes if the server sees the sandbox stop, but a
   container can be too fast for that. Then it finds the program again.

## What a hostile preview can still do

- **It can reach other devices at home.** Chrome asks a person before a public website may do that.
  A preview comes from a private address itself, and Chrome [doesn't ask when one private address
  uses another](https://wicg.github.io/local-network-access/). It reads `::ffff:` addresses like
  the IPv4 address in them. So a preview can send requests to a router or a printer without a
  question. It can't read their answers unless they allow that, but some devices do things without
  a password. On the server's own computer, this includes the programs that run there. No header
  makes Chrome treat a page as public any more. Whoever opens a preview has to know this, so the
  page says it first.
- It can use the internet, like any website, and send away what someone types into it.
- It can look like the swarm and ask for a password. The address is the only difference.

## Only one sandbox at a time

All previews of a browser share one host, so they share cookies too. If previews of two sandboxes
were open, the program in one would get the cookies of the other with every request, also those that
scripts can't read. It could sign in there as Riley. It could also replace them, so that Riley
works in the account of someone else without noticing.

So a browser shows previews of one sandbox at a time. Opening another one closes the first, and
the browser gets a new cookie and forgets the old data. The next preview uses another of the
eight ports, so stored data and pages of the first are at another address.

**An old tab is the part that remains.** Its scripts go on until someone closes it. It gets nothing
from the sandbox or the server any more. But it can read those cookies of the next preview that
scripts may read, change them, and send them to the internet. The page tells people to close old
previews first. Several ports of the same sandbox can be open together, because the same person
and the same agents control all of them anyway.

## The certificate

Previews have a certificate of their own, which the server makes like
[its first one](0022-the-server-makes-its-own-certificate.md). Browsers warn once more.

- Its key follows from the server's, so there is no other file to keep. But it is another key, so
  a host or OpenCode never takes a preview for the server.
- It works for two years and a month, and a new one takes over a month before the end.
- It only has the addresses of previews. When the server gets another address, a new one is made
  and browsers warn about previews again. The server's fingerprint stays the same, and so does the
  certificate for its name.

## Consequences

- `deploy/start` opens eight more ports, 28080 to 28087. A browser can have that many previews. An
  upgrade opens them too, and nobody has to set anything. If another program has one, starting and
  upgrading say so before anything stops, because Docker itself only notices after that.
- Workers from before protocol version 31 stay connected, but have no ports or previews. The server
  says so without asking them.
- After a restore, there are no previews and no list of ports until an administrator opens the
  server. Browsers can't use what they had before.
- Previews work the same with the [normal network](0026-machines-can-have-a-normal-network.md). With
  the proxy, port 3128 is the sandbox helper's, so nobody can open that one. Port 3129 belongs to
  shared models with every network.
- A server with a domain needs a second one for previews, because its certificate only fits names. See
  [ADR 0047](0047-previews-with-a-domain-need-a-second-one.md).
- People who open the server by its name get previews at its first IPv4 address. They have to be
  able to reach that.
- Browsers ask again for each file, because the next sandbox may get the same address. They still
  hear if nothing changed. Service workers are refused, because one would stay and see the next
  sandbox.
- A preview only answers itself and people who go there. Only the swarm's page can show one
  [inside it](0077-only-the-swarms-page-shows-a-preview-inside-it.md). A page at one port can't ask a program at
  another, also in the same sandbox. Development servers can pass such requests on themselves.
- Several people can share one address, for example behind a VPN. So nothing about previews depends
  on where a request comes from.
- One sandbox can have 64 connections, and all sandboxes of a host 256. More wait up to 10 seconds.
  They only count once a request goes on to a sandbox. A browser that stops at the warning uses
  none, and isn't logged.
- On the server's own computer, opening a preview also makes the browser forget the cookies of
  other programs at `127.0.0.1`. Those at `localhost` stay.
- Previews aren't audited, like terminals and commands, and the log has no addresses of them.
