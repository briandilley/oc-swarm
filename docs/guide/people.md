# People and access

## Invite people

1. Open **People** and press **Add person**.
2. On their page, press **Create a link**, and send it to them privately. It works once, for three days.
3. They open it and choose how they sign in: with a password, a passkey, or an account at [your sign-in service](#sign-in-with-a-service-that-you-already-have).

Whoever forgets their password or loses their passkey gets a new link in the same way.

**Administrators** manage people, hosts and machines, and can read the audit log. The role doesn't let them use a machine, or see
anyone's sessions. Make at least two people administrators, so that one can help the other.

**Removing someone** signs them out everywhere, and deletes their sandboxes with all files in them. You can't undo that.

## Decide who uses what

Nobody can use a new machine until you say so, not even you. On its page, under **Who can use it**, add people or groups. Put
people who need the same into a **group**, so that new members get everything at once. When someone loses access, their sandboxes
there stop.

**Everyone gets a fair part.** On a machine's page, under **Limits**, you choose how many sandboxes there can be, how many each person can have and
run at once, and how many agents can work in one sandbox. For single people, you can choose other numbers. If there is no
room, prompts wait for their turn. If only their own number is in the way, an unused sandbox of theirs [goes to sleep](sessions.md#when-a-sandbox-goes-to-sleep) for it.

## Let someone have bots

With a [bot](bots.md), people in Slack or Discord who have no account here can have agents work on someone's machines, if that person lets them. So nobody can have one at first.
Open someone's page under **People**, and press **Give** next to "Bots". That also goes for yourself. **Take away** stops all bots of that person at once. They keep their settings, and
can work again later.

**People** > **All bots** shows every bot with its owner, its machine and what it used, but never what it is told or where it answers. There, you can stop a single bot or delete it.

- **A bot can only do what its owner can.** It only works on machines that its owner may use, and only if they connect through the proxy and don't
  run sandboxes directly on the host. Its sandboxes count toward its owner's limits.
- **Each bot that works takes about 1 GB of memory** on the host for its agents, besides its sandboxes, and none after 15 minutes without work. If you add up the memory of a host, count them too.
- **If you remove someone,** their bots stop, and nobody can have them work again. You can only delete them.

## See what is used

**Usage** shows each person what their own agents used in the last 7, 30 or 90 days: tokens, an estimated cost, and time.

![Alex's own usage, with what stands out and a bar for each day](../pictures/usage.png)

Below that, tables show the same for each day, model, AI connection, machine, repository and session. Only models and AI connections have
no time. **Export as CSV** at the end of the page downloads everything for a spreadsheet.

**The cost is an estimate** with the prices of that day. It leaves out Claude and ChatGPT plans, which aren't billed for tokens, shared
models, and models that have no known price. Claude plans also report less input than they really used.

**Administrators** see daily totals for each person under **People** > **What agents use**, but never sessions, or when somebody works.
If someone has [bots](bots.md),
administrators also see what each of those used. Everyone sees on their own page exactly what administrators see about them. Their totals usually end with yesterday, so that nobody can
see when somebody works today, and can differ a little from the total at the top of a person's own page.

![What an administrator sees of everyone's usage](../pictures/usage-people.png)

**The audit log** has sign-ins and changes to access, and who lets all their new sessions
[work without asking](opencode.md#let-an-agent-work-without-asking). It also says that someone changed their bot, such as its machine or a limit,
or that they added a person. It doesn't name people, channels, repositories or AI connections there.

## Sign in with passkeys

A passkey signs you in with your phone, computer, password manager or security key. You can use it
instead of a password: choose it when you open your link, or add it later under "How you sign in" in
the menu with your name.

Browsers only allow passkeys at `http://localhost`, or if the server has a domain and a certificate
that they trust. So they don't work at an address like `https://192.168.1.10:8080`. See
[Use a domain](domain.md). They belong to that name. If you change it, people sign in with their password,
or need a new link.

You can choose a new password on the same page. It signs out your other browsers, but not your
devices with OpenCode.

If someone loses their passkeys or forgets their password, an administrator creates a new link for
them under "People". If no administrator can sign in any more, run this where the server runs:

```sh
oc-swarm sign-in-link alex
```

It prints a link that works once, for one hour. Whoever opens it chooses how `alex` signs in, and
everything that worked before ends.

## Sign in with a service that you already have

If people already have accounts at a sign-in service of yours, they can use those here too. The service
has to support OpenID Connect and be at an `https://` address. You can connect one. Passwords and
passkeys go on working, also while it is away.

1. Open "People", and press "Connect one" next to "Sign-in provider". The page shows the redirect
   address, which is your server's address with `/sign-in/provider` at the end.
2. At the service, create an application for the swarm, often called a client. It needs a client secret
   and exactly that redirect address. If it asks what the swarm may see, `openid` and `profile` are enough.
3. Back on the page, enter a name for the button, the service's address, the client ID and the client
   secret. The address is what the service calls its issuer. Nobody can see the secret here again.
4. If browsers warn about the service's certificate, paste that certificate too, or the one of the
   authority that made it. It only counts for this service. The page says so 30 days before it ends.

These three were tried from start to end:

- **Keycloak 26.8.4** works with just these steps.
- **Authentik 2026.11.1** also needs a "Signing Key" in the provider's settings, and may ask for the
  password twice. When someone confirms that it's them, it may ask for nothing if they signed in
  there in the last ten minutes.
- **Authelia 4.39.28** only tells the swarm the name of someone's account if its settings say so.
  Without that, people can't see whose account they are about to link. Add this to what you have there:

  ```yaml
  identity_providers:
    oidc:
      claims_policies:
        swarm:
          id_token: ['preferred_username', 'name']
      clients:
        - client_id: 'swarm'
          claims_policy: 'swarm'
  ```

  Authelia doesn't promise to keep this setting. If it goes away, only the name is missing again.

**Everyone links their own account.** Someone new opens the sign-in link that you send them, and
chooses the service there instead of a password. Whoever is here already presses "Link account" under
"How you sign in" in the menu with their name. Nobody is linked by a name or an email address, and an
account that nobody linked can't sign in.

**The service only says who someone is.** You still add people yourself, and their roles, groups and
machines are only decided here.

**If you remove someone at the service, remove them under "People" too.** They can't sign in through
the service any more, but until you do that:

- They stay signed in here, in their browsers and in OpenCode, and their agents go on.
- Their password and passkeys here still work.

One administrator always keeps a password or a passkey, so that someone can get in if the service
breaks. If `SWARM_URL` or the server's address changes, enter the new redirect address at the service.
