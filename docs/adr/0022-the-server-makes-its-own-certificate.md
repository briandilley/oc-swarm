# The server makes its own certificate

After `deploy/start`, any device in the same network can open the server. Signing in needs
HTTPS, but nobody gives out certificates for a home network. So the server makes one itself.
Browsers warn once that they don't know it. Hosts and OpenCode recognize the server by its
fingerprint instead, and accept no other from then on.

The fingerprint is the SHA-256 hash of the certificate's public key, not of the whole
certificate. The key is made once and kept in `deploy/secrets`, so a renewed certificate, an
update or another address changes nothing for them. They don't look at names or dates,
because the key says more.

The certificate follows from the key, the names and the date alone. Its signature doesn't use
chance either. A restart makes exactly the same one, so there is nothing else to store or back
up, and browsers don't warn again.

Hosts get the fingerprint in the join command that an administrator copies from the web pages.
In OpenCode, the person compares it once and types yes. Neither has a way to accept any
certificate.

We could have made our own authority, which signs a new certificate for each address. Browsers
that trust it would never warn again. But whoever got its key could pretend to be every website
to those people. Our certificate can't vouch for anything else. Asking people for a domain
first would keep most from trying the swarm.

Phones with OpenCode Mobile are the exception, because the app accepts neither a warning nor a
fingerprint. They have an authority on a port of its own, and its key is deleted at once. See
[ADR 0061](0061-phones-trust-an-authority-that-can-sign-nothing-more.md).

## In OpenCode's plugin

Stock OpenCode 2.6.7 runs on Bun, whose `fetch` takes a certificate to trust and a check of its
own [for each request](https://bun.com/docs/runtime/networking/fetch#custom-tls-validation). We
tried it in there, with a real server and an impostor:

- The impostor got a connection but no request, also when it reused a connection that other
  code had opened without any check.
- Other requests in the same process still refused our certificate.
- Live streams work in the same way.

The plugin first asks for the certificate on a connection where it sends nothing, and compares
the key. Then it trusts only that certificate, also if `NODE_TLS_REJECT_UNAUTHORIZED=0` turns
off checks for everything else.

Other runtimes ignore Bun's options without a word. There, a server with a certificate that the
computer trusts would get the request, whatever its key is. So the plugin refuses to use a
fingerprint anywhere but in Bun, and says so. OpenCode has test versions that run on Node.

OpenCode Desktop doesn't load our plugin, which only has a part for the terminal. The app's own
server is the same Bun program that we tested, so a server part could check fingerprints there.
A part for the app's windows couldn't. It runs in an engine of the app's own, whose requests
trust only the authorities that the app and the computer know. They would refuse our certificate.

## Consequences

- HTTPS and plain HTTP share one port. Plain HTTP gets nothing but the way to the first HTTPS
  page, before any of the server's other code sees it. A private link sent like that doesn't
  work, because others may have read it.
- Before this, hosts and OpenCode on the server's own computer used plain HTTP. They get the
  fingerprint along with the way to HTTPS, and follow it. Only connections within one computer
  may do that, where nobody can change the answer.
- The server renews the certificate every two years, 30 days before the old one ends. Browsers
  then warn again. They also do when they open it by address and the addresses changed, but not
  when they use the computer's name. That has a certificate without addresses.
- In a container the server can't see the computer's names and addresses. `deploy/start` tells
  it, so run that again after they change. Hosts and OpenCode don't need it.
- `deploy/start` opens the port over IPv4 only. With IPv6, most computers at home have a public
  address. If the IPv4 address is public, the server stays on this computer until Alex decides,
  because Docker's open ports can bypass the firewall. A rented server may only show a private
  address, and `deploy/start` can't tell.
- Limited to its own computer, the server uses plain HTTP again, and still answers HTTPS for
  those who used that before.
- A server with its own `SWARM_URL` or certificate works as before. Changing to one later means
  that hosts and OpenCode have to join again.
- Safari may refuse WebSockets to a server whose certificate a person only accepted in a warning.
  [WebKit's bug](https://bugs.webkit.org/show_bug.cgi?id=145819) about that is from 2015, someone
  still met it on mobile devices in 2019, and it isn't closed. Safari 27.2 on an iPhone did open
  them when we tried it in December 2026. We don't know since which version. Our live updates and
  terminals are ordinary requests, which work either way.
- Passkeys need a name and a certificate that the browser trusts, so they need a domain. See
  [ADR 0040](0040-passkeys-belong-to-one-address.md).
- Whoever gets `deploy/secrets/certificate-key` can pretend to be the server. If that happens,
  delete the file and run `deploy/start --force-recreate`. All hosts and devices then have to
  join again.
