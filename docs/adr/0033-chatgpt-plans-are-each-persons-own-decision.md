# ChatGPT plans on a host are each person's own decision

People can use their own ChatGPT plan for agents on a host. OpenAI offers this to other
programs as ["Sign in with ChatGPT"](https://developers.openai.com/siwc/token-sharing-open-source),
with [terms of its own](https://openai.com/policies/sign-in-with-chatgpt-terms). As with
[Claude plans](0023-claude-plans-stay-in-the-agent-daemon.md), each person signs in on each
host, and the login stays in their agent daemon there. OpenCode asks OpenAI directly from that
daemon, without a program in between.

We don't know whether OpenAI's terms allow this on every host. They say:

> Requests must originate from the user's local runtime or a remote runtime only that user
> controls.

> Any persistent storage of Authentication Tokens must be local and under the user's control,
> not in a remote or managed environment.

There are two ways to read that for a host in a swarm:

- **It fits.** An agent daemon belongs to one person. Nobody else's agents run there, only its
  owner starts work in it, and no page or command shows the login to anyone.
- **It doesn't.** Whoever has root on the host could read the login or change the daemon. If
  that is someone else, the person doesn't control it alone. The sentence about storage could
  even exclude a host that the person runs, if that counts as remote.

So a host that someone else runs may not meet the terms. **Nobody has asked OpenAI.** We
still let people sign in on every host where they may use a machine, because the account and
the agreement are theirs. Before they do, they read OpenAI's own words with a link to the
terms, that root on the host could read the login, and that nobody asked. Then each person decides
for themselves. Who may sign in is decided in one function, `may_sign_in` in
`crates/server/src/plans.rs`, in case OpenAI answers or this changes.

## Several accounts

People can have several ChatGPT accounts, such as a private one and one from work, also on the
same host. OpenAI forbids "Creating multiple accounts, splitting usage, rotating accounts, or
otherwise bypassing usage limits". So accounts only keep different work apart:

- A session has exactly one connection, which its owner chose. Its subagents can't use
  another one, whatever model an agent names.
- Nothing chooses or changes an account by itself. At a limit, the session says so and waits.
  It never mentions another account or connection.
- Letting people change the account of a session at any time
  ([#67](https://github.com/briandilley/oc-swarm/issues/67)) must not become a way around limits.
  It must not be offered at a limit, or because of one.

## The link comes through the server

The daemon makes the link for signing in and keeps the secret that belongs to it. The server,
the worker and the browser only pass on the link and the answer, which nobody else can use.
OpenCode checks that the link leads to OpenAI's own page, asks for exactly what agents need,
and comes back to the person's own computer.

That doesn't protect anyone from a malicious server. It could send a link that it made itself,
with a secret that it knows. That link looks the same, and the server would get the login
with the answer. Nobody can see that, because only the server says which daemon is theirs. A
server like that could also change what agents do. So people have to trust whoever runs it, as
with [API keys](0009-send-ai-credentials-to-the-agent-daemon.md).

## Consequences

- A person signs in once for each account and host. The login is in a file of its own that only
  their daemon can read. It isn't encrypted, because its key would have to be next to it.
- The daemon renews each login itself. OpenAI ends the old one with that. If the daemon dies
  before it saved the new one, the person has to sign in again.
- Signing out ends the login at OpenAI and deletes it on the host. It is deleted even if
  OpenAI doesn't confirm that. The person then hears at once where to end it in ChatGPT, and
  the page repeats that until they say that they did.
- OpenAI doesn't say when a limit ends. The session shows the limit until an answer arrives,
  and never keeps anyone from sending a prompt.
- Requests with a plan have to look different from those with a key. The daemon changes them
  as they leave, and removes what OpenCode says about itself.
- Requests from 512 KB on are sent compressed. That comes from OpenCode's source and not from
  OpenAI's documentation, which mentions neither compression nor a limit for the size. The
  source says that OpenAI refuses longer requests than about 1 MB for this sign-in, unless
  they are compressed. OpenCode compresses all of them. We leave short ones as they are, so that
  they work even if OpenAI changes something that it never documented.
- Usage counts the tokens of a plan without a cost, because nobody pays for them by use.
- Tests use a stand-in for OpenAI, written from its documentation. What only a real plan can
  show is in [a list of its own](../research/chatgpt-plan-first-try.md).
