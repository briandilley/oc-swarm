# Unused sandboxes sleep

People may run only as many sandboxes as their share says, and most of the time nobody uses them. So
a personal sandbox that nobody used for a while goes to sleep: the server stops it, its files stay,
and its place is free. The next prompt wakes it up, and so does whatever else its owner does there.

## The server decides

Each host has two settings: after how long without use sandboxes sleep (30 minutes), and for how long
people can keep one running anyway (8 hours). Once a minute, the server looks for sandboxes on
connected hosts that nobody uses. A host doesn't know about prompts that wait, and could be wrong
about access.

| Counts for as long as it lasts | Counts when it happens |
|---|---|
| an agent or a subagent at work | the end of an agent's work |
| a prompt, also one that waits for a place | looking at files |
| a repository that is being cloned | starting a terminal, and typing in one |
| a command, an upload or a download | starting the sandbox by hand |
| a question to its owner, for a day | opening a port |
| a command that took an agent too long, for a day | the end of such a command |
| a request to a shared model from a program there | |
| a preview or an opened port, for some hours | |
| a command that an agent left running on purpose, for some hours | |

- Typing is only known in the sandbox, so the server asks there right before it decides. Without an
  answer, the sandbox stays awake.
- What an open page asks for by itself doesn't count. Otherwise a forgotten tab would keep a sandbox
  awake for ever. Neither does what programs print in a terminal.
- A command of an agent that takes long goes on in the background, and the agent
  [waits for it](0050-agents-wait-for-commands-in-the-background.md), so it counts. One that the agent
  started in the background on purpose counts like an opened port, see below.
- Other programs in the background don't count, because nobody can tell a useful one from a forgotten
  one. Whoever needs one keeps the sandbox running for some hours.
- While a host is offline, nothing is decided. After it returns, nothing falls asleep for a
  minute, and not before the server has heard what its agents did.
- A page in a preview may load by itself, so what goes through opened ports counts only for as long as
  people can keep a sandbox running, after the last other use.
- A request to a [shared model](0039-model-requests-go-through-the-server.md) counts without a limit in
  time, even from a program in the background: a model works for the sandbox. Asking which models there
  are doesn't count, and neither does a request that is refused.
- A prompt whose session has no AI connection any more doesn't count, because no agent can begin with
  it. It stays while the sandbox sleeps, and goes on once its owner chooses another connection. Like
  any other, it waits for a day at most.
- A title is never use, because it can come long after its prompt, such as while the agent waits for an
  answer.
- What an agent does while its sandbox falls asleep isn't use either. If a command ends with the sandbox,
  OpenCode wakes the agent for a moment, before the agent hears that it has to stop.

A question counts for a day only. A forgotten one would hold a place for ever otherwise, and by
default people have only one. Then it is taken back, the session says so, and the next prompt goes on.

The same is true for an agent of which nothing was heard for a day, such as because its daemon can't
start. One that works is heard of much sooner: OpenCode moves a command to the background after 10
minutes at most, and after every answer of an agent or a subagent, the daemon says so.

A prompt that no agent could begin with for a day is taken back too, as if it had waited for a
place. That is also so if its host was offline, because nobody expects an agent to start days later.
The session keeps its text and says why. The day never begins before the prompt was sent, whatever an
outage or a restore did to the session.

When a sandbox stays awake although nobody used it, the server's log says why.

## Sleeping is stopping

To its host, a sandbox that sleeps is stopped like any other. So workers need to know nothing new,
and older ones work too. Only the server remembers that it sleeps, until it runs again.

- Its owner can also stop it, before or while it sleeps. Then it is stopped and not asleep.
- If someone loses access or their host is disconnected, a sleeping sandbox counts as stopped for
  that reason. It doesn't wake up by itself when they have access again.
- An outage or a restore leaves it asleep, because nothing in it was interrupted.
- Waking up needs a place, like any start. On a full host, a prompt waits as
  [ADR 0036](0036-give-each-person-a-share-of-a-machine.md) says. Nobody's sandbox is put to sleep sooner because
  other people wait.

## People wake it too

Looking at files, running a command, comparing changes and starting a terminal wake a sleeping
sandbox and wait until it runs. Otherwise the page about its files would be a dead end. Only what
someone asks for does that: the list of terminals and a terminal page that connects again don't, and
the page about files asks for nothing by itself. On a full host, these say why it can't start
instead of waiting in line, because someone is there to try again.

A sandbox that its owner stopped stays stopped until they start it or send a prompt.

## Something can happen right then

Falling asleep is one change. It holds the host, the sandbox and its sessions, and looks again whether
anyone uses it. Whatever came first counts. If that is a prompt, the sandbox stays awake. If it is
the sleep, the prompt wakes the sandbox as soon as its files are saved, and is answered once.

Its host may still say that the sandbox runs, because it looked before it heard of the sleep. An agent
would then start in a sandbox that is about to stop. So the server numbers each change, the host
repeats the number that it knows, and what it says with an older one doesn't count. Workers that are
too old to repeat it are believed, as before.

## What sleep ends

Everything that runs in the sandbox ends, such as a development server. Files stay, also those that a
program saved just before.

So that nobody wonders later, the server asks the sandbox for the names of its programs right before
it falls asleep, and shows them to its owner until it runs again. These are the names of their
files, at most 20, and never their arguments, which may be secret. The sandbox forgets them once it runs.
Older workers don't say any. Then the page only says that programs have ended.

A sandbox can run again before anyone has looked. So in the change that takes a prompt for a sleeping
sandbox, the server also adds an entry to the session's history: that the sandbox slept, and what ended.
The page, phones and OpenCode show it from there. It comes once for each sleep, however many prompts wait
or arrive again. It stays as long as the session, which only its owner sees. In the answer to the prompt,
it would get lost together with a connection.

The agent daemon isn't in the sandbox. It stops by itself after 15 minutes without work or commands
that [keep it](0050-agents-wait-for-commands-in-the-background.md), and saves its
logins first, see [ADR 0033](0033-chatgpt-plans-are-each-persons-own-decision.md).

## Sooner, if their owner needs the place

By default, people run one sandbox at a time on a machine. So a prompt for another session waited for
half an hour because of one that nobody used, and on a phone the quickest way out was to delete that session with
all its files. Now the server puts one to sleep as soon as a prompt waits only for its owner's own share.

- **The one that was unused the longest,** of the same person on the same machine, after two minutes without use. That
  is a fixed time. It can't be much shorter: what goes on for long, such as a download, only says so about once a minute.
- **What keeps a sandbox awake counts as above.** Terminals and opened ports count for the host's usual time after
  their last use. If everything open counted, a forgotten terminal would hold the place for a day.
- **As many as the prompt needs,** which is more than one only after an administrator lowered the share.
- **Only if that really helps.** The server changes the sandbox, works out the line again in the same change, and takes it back if the
  prompt still couldn't start, such as on a full machine. So nobody loses programs for nothing, and two prompts at once put no more
  to sleep than they need.
- **Not for a full machine.** The place could go to someone else who has waited longer.
- **Not between bots and their owners,** although they share their places. A message in Slack shouldn't end someone's
  development server, and nobody who reads a bot's thread should learn what its owner works on.
- **Only a prompt does this.** Looking at files and the button that starts a sandbox still say that there is no place.

Two sessions with prompts take turns then. Each change comes after the work of one and two minutes of rest, and nothing at work
is interrupted. The price is that whoever thinks for longer about their next prompt finds their sandbox asleep.

Since this can end a development server because of a prompt elsewhere, the sandbox remembers which session needed its place. The
session in it says that at once, and again with the next prompt.

## Separate sandboxes

With time alone, they never sleep, except those of bots, which nobody could stop by hand. They belong to one session each, and run until someone stops them or another session of their owner needs
the place. So their owner can keep them running for some hours too.
