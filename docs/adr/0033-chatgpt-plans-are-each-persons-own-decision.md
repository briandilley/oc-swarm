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

OpenAI's documentation helps the first reading a little. It has
[a page about self-hosted virtual machines](https://developers.openai.com/siwc/token-sharing-open-source/self-hosted-vms),
where a login may be, and tells apps to keep logins "in protected local or self-hosted runtime
storage". But it doesn't say anything about a machine that someone else runs. And its
[overview](https://developers.openai.com/siwc/token-sharing-open-source) asks whoever wants to
offer plans "in a paid or remotely hosted app" to fill in
[a form](https://openai.com/form/sign-in-with-chatgpt-interest/). Whether that means this project
is still open, and has to be settled before a public release. Nobody has sent the form.

The project's owner read the terms and accepted them on 2026-12-27. The app is called
"OpenCode Swarm" on OpenAI's page. That doesn't settle which reading is right.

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
and comes back to the person's own computer. The web page checks it in the same way.

That doesn't protect anyone from a malicious server. It could send a link that it made itself,
with a secret that it knows. That link looks the same, and the server would get the login
with the answer. Nobody can see that, because only the server says which daemon is theirs. A
server like that could also change what agents do. So people have to trust whoever runs it, as
with [API keys](0009-send-ai-credentials-to-the-agent-daemon.md). On the web page, the check itself comes from that server
too, so there it only finds mistakes.

## Privacy notice

The terms allow personal data only "in accordance with a legally adequate privacy notice that is
presented to users before processing their data" (section 2.3). They ask for no public address of
it. So each server has the notice at `/privacy/chatgpt`, which also opens without signing in. The
rules that people read before they sign in link to it. It describes what the code does, so both
change together. The project's owner approved its text on 2026-12-27, and on 2026-12-29 the words
"On the computer where your agents run with it" for where the login is. It can't name who runs a
server, because the server doesn't know that.

## Consequences

- A person signs in once for each account and host. The same plan can have a login on several, see
  [ADR 0075](0075-a-plan-has-a-login-on-each-computer.md). The login is in a file of its own that only
  their daemon can read. It isn't encrypted, because its key would have to be next to it.
- The daemon renews each login itself. OpenAI ends the old one with that. If the daemon dies
  before it saved the new one, the person has to sign in again. So the worker lets it finish that
  before it stops an idle daemon, and before it ends itself, such as for an update or when the
  computer shuts down. A crash, a power cut or the host's outage limit can still end it in the
  middle. The outage limit doesn't wait, because it has to stop everything at once.
- Signing out ends the login at OpenAI and deletes it on the host. It is deleted even if
  OpenAI doesn't confirm that. The person then hears at once where to end it in ChatGPT, and
  the page repeats that until they say that they did. The daemon keeps a note of it, without
  anything of the login, until the server has saved it.
- When an administrator removes a person or a host, the login goes with its container, and nobody
  ends it at OpenAI. It ends there after 30 days. The notice says so.
- Whoever finds a security problem in this has to tell OpenAI promptly, as its terms ask.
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
