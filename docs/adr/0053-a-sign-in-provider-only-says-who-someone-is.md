# A sign-in provider only says who someone is

Alex already has a service where everyone at home signs in, such as Authentik, Keycloak, Authelia or
Pocket ID. An administrator can connect one to the swarm, over OpenID Connect. Passwords and passkeys
stay, and never need it.

**The provider answers one question: which of its accounts is this?** Who exists in the swarm, their
roles, groups and machines are only decided here. The server doesn't read what a provider says about
those.

## One provider

There is at most one. That is what a home or a small team has, and there is no question which one an
answer came from.

**Its address is its identity.** Two providers can use the same ID for different people. So a
connected provider can get another name, client ID, client secret or certificate, and all linked accounts
stay. Another address is another provider: Alex removes this one first, and people link their
accounts again. Only a `/` at the end makes no difference when Alex enters it. The provider has to
name the same address in its own description, and the server keeps it exactly as it says it.

Removing it ends every link and every browser that came through it. The page first shows who has no
other way in. If that has changed when Alex confirms, nothing is removed. This also works while a
restored server is closed, because a provider that was removed since the backup is back.

An administrator doesn't have to confirm who they are for any of this. They can make a sign-in link
for anyone without that too, which gives them more.

## Which addresses the server asks

Alex enters one address, and the provider's description names more. The same rules count for each
address that the server connects to:

- **Only HTTPS, also at home.** Otherwise anyone in the network could answer as the provider, and be
  everyone.
- **The internet, private networks, Tailscale and this computer.** The provider often runs next to the
  swarm. Never link-local addresses, where clouds keep the credentials of their machines, and never
  the swarm's database.
- The server looks a name up once, checks every address that it gets, and connects only to those. It
  follows no redirect and uses no proxy.
- A request has 10 seconds, an answer 256 KB, and four go at once.

So an administrator can find out whether something answers with HTTPS in the server's network. What it
answers is never shown. That is as much as with a model server
([ADR 0039](0039-model-requests-go-through-the-server.md)).

The server asks for the description and the keys before it saves anything. It refuses a provider that
only signs with the client secret (`HS256`), because then everyone who learns that secret could sign
in as anyone. Authentik does that until someone chooses a signing key, so the page says where. Whether
the client secret is right only shows once someone signs in.

## A certificate of their own

Browsers' authorities count, and what Alex pastes counts too, for this provider only. A pasted
certificate works in two ways:

| It is | What is checked |
| --- | --- |
| An authority that made the provider's certificate | Everything: signature, name and dates |
| Exactly the certificate that the provider shows | That it has the key, and the dates. **Not the name** |

The second one is for programs that make their own certificate. Those often have a wrong name, and
many claim to be an authority, which the usual checks refuse from a server. The name wouldn't add
anything: only the provider has that key. **The dates do count**, so that a key which someone replaced
long ago doesn't count forever. Our own hosts ignore the date of the server's certificate
([ADR 0022](0022-the-server-makes-its-own-certificate.md)), because they recognize its key, which
stays. Here, someone has to paste the new one, so the page warns 30 days before the first one ends.

The server only keeps the certificates from the text, and refuses one with a private key in it.

## The client secret

It is encrypted like AI keys, and only works for this provider. The page only shows that there is one.
If the encryption key is lost, the secret is deleted and the links stay, so Alex enters a new one.

## Nobody is locked out

A linked account is a way to sign in like the others. Whoever has one may remove their password and
passkeys, and nobody can remove their last way. While the client secret is missing, a linked account
doesn't count, because nobody can use it.

**One administrator always keeps a password or a passkey that works at the server's address.** The
provider can break, and whoever runs it could sign in as every administrator with a linked account. Then
someone has to be able to remove it without its help. The server refuses whatever would take the last
one away: removing a password, a passkey, a person or the administrator role, also if two people do
it at the same time. If there is none, because the server has another address now, it says so in its
log. An administrator who comes through the provider can still manage everyone else then, and
`./deploy/sign-in-link` makes a link as before.

- A server that only has administrators with linked accounts is set up. Nobody gets to do that again.
- A sign-in link ends everything from before, so also a linked account.
- Removing the provider and removing a password take turns. So the page can't miss someone who gives up
  their password at that moment.

## Linking an account

Riley links their own account while they are signed in, shortly after they confirmed who they are. An
email address never links anything, because at many providers people can enter any. Accounts match
only by the provider's address and the ID that it calls `sub`, which stays when someone changes their
name.

1. The server makes four random secrets and sends Riley's browser to the provider. A cookie has one,
   and the others are the `state`, the `nonce` and the proof for the code (PKCE). The database has only
   hashes, and the last one encrypted.
2. The provider sends the browser back with a code. That counts once, for 10 minutes, in this browser
   and this sign-in, and only for linking. An answer with another `state` doesn't use up the question.
3. The server exchanges the code and checks what the provider signed.
4. The page shows the account's name, and Riley says that it's theirs. Someone else may still have been
   signed in at the provider. The server asks it for a new sign-in, but not every provider obeys.

An account belongs to one person, and a person has one. Unlinking ends their other browsers that came
through the provider, and is refused if it is their only way in.

## What counts as signed

The library `jsonwebtoken` checks the signature. The server is stricter than it in some places:

- Only signatures where the provider alone has the key. Never `none` or `HS256`, whatever the provider's
  description says.
- The key comes from the provider's own list, and exactly one has to fit. A key in the token itself
  never counts. The server gets the list each time, so a key that the provider took back is gone at once.
- The issuer, our client ID, the ID, the end, the start and the `nonce` have to be there. If it is for
  several applications, it has to say that ours asked. The clocks may differ by two minutes.

**The provider's own words are never shown or logged.** Anyone can write an address that leads back to
the server with any `error_description`. The server knows some error codes and has its own text for
each, and administrators see the last one on the provider's page. The account's name is shown, without
invisible characters and at most 60 long, because someone chose it.

## Consequences

- If the provider doesn't answer, nobody can change its settings, not even its name. They can still
  remove it.
- Alex enters the address that people come back to at the provider. It follows from `SWARM_URL`. The
  server remembers which one was right when Alex last saved the settings, and says if it has changed.
- Passwords, passkeys and sign-in links work the same with or without a provider.
