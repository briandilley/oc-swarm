# Previews with a domain need a second one

Without a domain, a preview is at [the server's address written another way](0038-previews-have-an-address-of-their-own.md).
That doesn't work with a domain, because its certificate only fits names. **So an administrator sets a
second name, only for previews, in `SWARM_PREVIEW_NAME`.** Without it, a server with a domain has no
previews. The page says what is missing, and `/swarm-ports` in OpenCode works.

## Another host isn't enough

We treat everything in a preview as hostile. Under the swarm's own domain, it could set cookies that the
swarm gets, and delete or push out the swarm's sign-in. We tried this with Chromium 161 and Firefox 162.
Browsers only prevent it between two *sites*: a site is the part of a name that one person registers, such as
`example.com`.

| Swarm and previews | |
| --- | --- |
| `swarm.example.com` and `previews.example.net` | Fine |
| `alex-swarm.duckdns.org` and `alex-previews.duckdns.org` | Fine, because everyone can get a name there |
| `swarm.example.com` and `previews.example.com` | Refused |
| Two devices of one tailnet (`ts.net`), two names at `nip.io` | Refused |

Only a list tells the second row from the third. Browsers use the
[Public Suffix List](https://publicsuffix.org/), and so does the server, with the crate `psl`. **There is no
way around a refusal.** `deploy/start` and `deploy/upgrade` have the new version check the name before anything
stops, so a mistake never ends a server that runs.

## The browser has the last word

The server's list is as old as its release. Our page opens each preview, so the browser says with the first
request whether it takes the two names for different sites (`Sec-Fetch-Site`). The preview only opens if it says
yes. A browser that says nothing gets the reason instead of the preview.

| The list changed after the release | What happens |
| --- | --- |
| It has a new service for names | The server refuses names there, although they would be fine. Upgrading helps |
| A service was removed, or got an exception | The server accepts names that aren't separate any more. Browsers with the newer list refuse each preview, and the page says why |

## The swarm is never at the previews' name

If someone signed in to the swarm there, the next preview would get that cookie. So the server only sends people on
from there, and from every other name of the same site.

A proxy can hide which name a browser went to. Browsers also name the page that a request comes from
(`Origin`), with everything that signs someone in. The server refuses that too if the page is at the previews' site. It
still gives out its scripts and styles, which are public, so that people see a reason instead of an empty page.

Programs in sandboxes never get cookies with the names of the swarm's sign-in, and nothing that a proxy adds about who
asks.

## One name with eight ports

It works like without a domain: one sandbox at a time, and another port for each preview. A name for each preview
would keep their cookies better apart. But everyone would need eight names, or a certificate for all names of a
domain, and there would be two kinds of previews to explain.

**With certificate files,** the server has the eight ports itself, and one certificate needs both names. Previews
then use the server's key, unlike in ADR 0038. Hosts and OpenCode check the name there, not the key.

**Behind a proxy,** everything arrives at the server's one port, and the `Host` header says what it is for. Pages can't
choose that header. Whoever asks the server past the proxy can, but it only decides who answers. The swarm and each
preview still ask for their own cookie or link. A test compares both ways, with every cookie at every host.

Tests run Caddy and nginx with the settings from the README, including WebSockets, large uploads, a host that
connects and the ports of devices. We only tried once what Traefik passes on.

## What remains

- **A third name for the swarm.** Suppose a service leaves the list, and someone also opens the swarm at another
  name than `SWARM_URL` that newer browsers now count as the previews' site. A preview could sign them out there. Open the
  swarm only at `SWARM_URL`, and use the previews' domain for nothing else.
- **Other things at the previews' domain.** A login for the whole domain reaches the programs in sandboxes, and
  opening a preview can end it. The server can't know about that, so the README asks for a domain that is used for
  nothing else.
- **A proxy that hides the name** shows the swarm's sign-in page to someone who types the previews' address. Nobody can
  sign in there, and the page says where the swarm is. Links to previews say what is wrong with the proxy.
- **Old tabs, and devices at home,** as in ADR 0038. Chrome only asks before a page reaches those if the previews' name
  leads to a public address.
- **Cloudflare's proxy and Tailscale Funnel** don't offer these ports, so previews don't work through them.
- **Safari and Android** weren't tried with names, nor real certificates from someone else.

## Consequences

- An installation without the setting stays as it is, also after an upgrade.
- If an upgrade fails, the version from before may not know the setting. It then starts without previews, and
  `deploy/start` says so.
- If nothing arrives from the browser within ten seconds, the page that opened the preview says which name and ports to check.
- After a renewal, a certificate without the previews' name doesn't stop the server. Its log says so.
