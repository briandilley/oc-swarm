# Phones trust an authority that can sign nothing more

OpenCode Mobile only connects to a server whose certificate the phone trusts. It shows no warning that someone could
accept, and it knows nothing of our fingerprints ([ADR 0022](0022-the-server-makes-its-own-certificate.md)). At home
nobody has a certificate like that, and most people don't have a domain either.

So without a domain, the server makes an **authority** that people install on their phone once. We tried it on an
iPhone before we built it. This is the default. With `SWARM_URL`, nothing of this exists.

## The authority's key is deleted at once

Whoever has the key of an installed authority can pretend to be other servers to that phone. So the server signs all
that it needs for ten years in one go, and forgets the key. It never leaves the memory, and it isn't derived from
anything.

- **Five certificates follow each other**, each for two years with some days before and after. iPhones refuse any that works
  for more than 825 days. All have the same key and authority, so a phone notices nothing when the next one takes over.
- **The authority only vouches for the addresses of this server.** They are written into it as critical name constraints.
  It can't sign other authorities.

Either of these would be enough on an iPhone. Android may not look at the limits of an authority that a person installed.
We only remember this and didn't test it, but it is why the limits alone weren't enough for us.

We could have derived the key from the one in `deploy/secrets`, as for the usual certificate. Then a changed address
would need nothing new on phones. But someone with a backup of that folder could sign for any address, and on Android
perhaps for any website.

The database keeps the authority, the five certificates and their key, which is encrypted like all secrets there. Whoever
gets that key can pretend to be this server to its phones, and nothing else. A backup has it too, so phones go on after a
restore.

## When people have to install a new one

Only if the server can't go on with the old one:

- its usual address changed, which is the first one that `deploy/start` finds,
- the ten years are over, or its clock was wrong when it made them,
- the encryption key is lost.

Phones then have to be added again anyway if the address changed, because the app knows them by it. People whose phones were
last used before that see it on the pages. A new address next to the usual one, such as that of a VPN, isn't worth it.
Codes don't name it, and phones can't use it.

**The certificate is for all addresses, and a code only has a few.** The app sends a code to all of its addresses at once,
keeps the one where it got in, and later uses whichever answers first. If none answers, it explains only one of them. A
computer can have dozens on one network card, and once a code even had those of sandbox networks, so the app explained one of
these and not the missing certificate. So `deploy/start` tells the server which ones phones get: the usual one and one for each
other network card, up to three, or only the one in `SWARM_ADDRESS` if somebody chose an address there. Names always
come along. An old certificate still counts, and addresses that the server doesn't have any more never get into a code. One code that
arrives several times still lets one phone in, and the page asks once.

## A port of its own

A connection to an address doesn't say who asks, so the server can't choose between two certificates on one port. If everyone
got the new one, all browsers would warn again and hosts would have to join again. So phones have port 28088, and the usual
one stays exactly as it is.

That port has nothing but the routes for phones ([ADR 0056](0056-phones-only-reach-a-list-of-an-opencodes-routes.md)).
It has no web pages, and doesn't know the sign-ins of browsers, devices and hosts.

## The certificate comes over plain HTTP

The phone trusts nothing of this server yet, so it can't get the certificate over a connection that proves anything. Going on
after a browser's warning wouldn't prove more either, and people would learn to do that. The same port therefore has one page
over plain HTTP, with the steps and the file. It answers nothing else, and nothing in it is secret.

Someone in the same network could swap the file on its way. Their authority could then vouch for everything, and
people would install it. The page where someone adds a phone therefore shows the fingerprint, as phones show it. That page
comes from the usual address, which the browser already accepted. We don't expect that many people compare it. Those who don't
trust their network should use a domain.

## A hint about the switch

On an iPhone, installing isn't enough. People also have to turn on a switch, far away in the settings. The app only says that the
certificate isn't trusted, and we forgot the switch ourselves when we tried it.

A phone that doesn't trust the certificate breaks off while it connects. But phones that do trust it also break off sometimes,
such as when they change networks. So the server remembers which addresses ever got through, and only until it restarts. The page
shows the hint if a phone from another address broke off while the code waits. It says "probably". Behind Docker, all
phones can seem to have the same address. Then the hint is missing once one phone got through.

## Phones without encryption

Installing a certificate is too much for some people, and at home they may not care who reads along. So an administrator
can allow phones without encryption. It is off by default, and the page says what others in the network can then do.

- **Only the routes for phones**, on the same port. They are the only thing besides the page with the certificate that
  answers there without encryption.
- **A sign-in works in one way only.** The database marks those that were given without encryption. HTTPS refuses them, and
  without encryption all others are refused. So nobody can use what they read on the way anywhere else, and a phone
  with the certificate loses nothing if others go without.
- **The two kinds of addresses are never in one code**, because the app tries all addresses with the same token. A code that
  arrives in the wrong way is used up.
- **Only private networks.** Both the phone's address and the one that it asks for have to be private. In a container the
  server doesn't see at which of its addresses a request arrived, so it believes the phone about that. With Docker Desktop
  it may not see the phone's address either.
- **No notifications.** The key for them would cross the network in the open.
- **Turning it off signs out all of these phones** in the same step, and ends what they have open. So does a domain.

We can't prevent that a phone in another network sends its token to whatever has the server's address there. The app
does that by itself. This is why the certificate stays the default.

## Consequences

- `deploy/start` opens one more port. If another program has it, the server runs without phones, or stops before anything
  changes if somebody chose `SWARM_PHONES=on`.
- If only the server's own computer can open it, there are no phones, because none could get there. `deploy/start` says so and
  keeps what they had.
- The app tells computers apart by address and port. Two people of one swarm can't both be in the same app.
- We tried an authority like this on one iPhone. We haven't tried one on Android. The app's source says that it accepts
  authorities which people installed.
