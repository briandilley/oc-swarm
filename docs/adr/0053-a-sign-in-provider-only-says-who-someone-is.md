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
- A request has 10 seconds and an answer 256 KB. Four go at once for people who are signed in, and four
  others for strangers.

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

## Signing in and confirming

The button on the sign-in page works like linking, with the same checks. The account that comes back has
to be one that someone linked. An unknown one makes no person, whatever name or email address it has.
Only the audit log gets an entry. The page names the provider without asking it, so passwords and
passkeys work the same while it is away.

**Coming back proves nothing about now.** The provider may have known Riley for days, and that is what
people want from it. So whoever finds an open browser could sign out and in again, and then add a
passkey of their own. The server therefore takes the time at which the provider last asked Riley
(`auth_time`) as the last confirmation. Without a time, or with one in the future, nothing counts as
recent. Riley can still work, but confirms before changing how they sign in.

To confirm, the server asks the provider for a new sign-in. The linked account has to come back, with a
time in the last 10 minutes. An older time means that the provider didn't ask, so it never counts.
The server asks with `prompt=login`, and with these 10 minutes as `max_age`, so that the provider has to
say the time. It doesn't use 0 there: Authelia 4.39.28 then refuses even the right password, and
nobody could come back. Authentik 2026.11.1 may not ask at all then, so confirming fails once the last
sign-in there is older than that.

Some providers never say the time, although they have to. Then only the new sign-in that the server
asked for (`prompt=login`) is left, and nobody can tell whether the provider obeyed. That's enough for
people who have no password or passkey, because otherwise they could never change anything without a
new sign-in link. Everyone else confirms with what they have here. The server remembers whether the
time was missing when it last asked for it, and the provider's page tells administrators what that
means.

### With a sign-in link

Alex invites people with a sign-in link, as before. Riley can use it to choose a password, a passkey or
the account at the provider. This is the only other way to link one, and it needs nothing new: whoever
has the link could take over the account here anyway.

- It works like linking, with the same checks and the same question whether the account is Riley's. The
  database remembers only the hash of the link that Riley left with, so the link itself is in no address
  on the way back.
- The link is used up only when Riley agrees. Until then, nothing ends, and after a mistake or a
  problem at the provider it still works for a password or passkey.
- It ends everything from before, like for a password.
- The last administrator with a password or passkey can't replace it like this.

### What the pages do

The server sends people back to one of three pages, with one word about what happened. The page has its
own text for each word that it knows, ignores all others, and takes the word out of the address. So
nobody can write an address that has our page say something, and nobody sends an old problem to others.

- The sign-in page starts at the provider only at the server's own address, because the cookie belongs
  to that. At any other, it says where to go.
- Someone who wanted another page than the first one gets there after signing in. The browser's tab
  remembers it, but only a path of our own: `https://swarm.example//evil.test/` leads to the first page.
  The server never sends anyone to an address from a request.
- The page says "You confirmed that it's you" only if the server says so too.
- After a problem with a sign-in link, the page can't know the link any more. It says to open the same
  one again, which still works.
- The cookie for the way back can't be `Strict`, because the provider is another site. The tests go
  there and back with a real browser, with a `Strict` cookie next to it that doesn't arrive.

### Strangers

Everyone who reaches the server can press the button and make up answers.

- They have their own places for requests to the provider. However many wait there, people who are
  signed in confirm and link as usual. So do people with a sign-in link, because nobody can guess one.
- Everything that one of them causes there ends after 5 seconds, so nobody can hold a place for long.
  Someone who waits for a place does so for 8 seconds, which is long enough for the ones before.
- **Someone who sends a lot can still slow down this way in, or keep it busy.** Passwords, passkeys and
  everyone who is signed in go on as usual. Wrong answers aren't counted. Guessing is hopeless anyway,
  because a code is random, ends soon, and only works with our client secret and the browser's own
  proof. A limit for all strangers together would only make it cheaper to keep people out.
- The provider is asked for its description at most every five minutes, and ten seconds after it failed.
- The newest 1000 questions are kept.
- What a stranger could have made up doesn't replace a problem from the last hour on the provider's
  page. What the provider signed always does.

## After a restore or a lost key

A [restore](0030-back-up-restore-and-upgrade.md) brings back the provider, its client secret and the
links as they were. So an account that Riley unlinked since then works again, and one that they linked
is unknown. The server stays closed as usual, and lets only administrators in, also through the provider.

- **Nobody goes on with anything from before.** Whoever was at the provider, or was back and hadn't
  said yet that the account is theirs, starts again. That counts for signing in, confirming, linking
  and sign-in links. The server doesn't even use the code that such a browser brings. The old sign-in
  links themselves end too, like for a password.
- While the server is closed, administrators can remove or correct the provider and unlink their own
  account, but not link another. If one of Riley's is back that shouldn't be, Alex gives Riley a new
  sign-in link before opening the server. Using it ends the old account, like an old password. It
  already works while the server is closed, but lets Riley in only after that.
- A server where people only come through the provider has people too, so `deploy/restore` only replaces
  it with `--replace`.

If the encryption key is lost, the client secret goes, and with it everyone who is on the way. The links
stay. Until Alex enters the secret again, nobody comes through the provider. So nobody can use a
sign-in link for it either, and end up without a way in.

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
