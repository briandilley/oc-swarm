# A bot in Slack

30 December 2026 · **The first design, with one bot for the whole swarm.** Since then, [bots belong to people](../adr/0079-a-bot-belongs-to-a-person.md). What
is here about Slack, quoting, Git and merging still counts. How it is now is in the [guide](../guide/bots.md) and
ADRs [0079](../adr/0079-a-bot-belongs-to-a-person.md), [0080](../adr/0080-threads-answer-what-the-agents-of-a-bot-ask.md),
[0081](../adr/0081-the-server-passes-on-git-for-bots.md),
[0082](../adr/0082-usage-limits-bots.md) and [0083](../adr/0083-the-server-merges-for-bots.md) · [Requirements](../requirements.md) ·
[Architecture](../architecture.md)

Riley writes `@swarm fix the login bug` in a Slack channel. An agent works on it in a sandbox of its own, says in the
thread how far it is, and ends with a pull request. "Swarm Tag" is only a working title.

**In short**

- The bot is a user of its own that can't sign in. Nobody's personal AI or GitHub credentials are ever used.
- A thread is one session, and belongs to everyone in its channel.
- An administrator decides which channels, models, repositories and commands it may use, and who allows the rest.
- The agent never gets a login at GitHub. The server passes on what it reads, pushes, opens pull requests and, only
  if an administrator allows it and someone in the thread says yes, merges.

## What was decided

| Question | Answer |
| --- | --- |
| Who owns a session | The bot. Everyone in the thread can steer and stop it |
| Where it answers | Only in channels that an administrator turned on, and in none with guests or other companies |
| What it reads | The thread where it was mentioned, not the rest of the channel |
| Models | API keys that an administrator adds for the bot, and the shared models they choose. One is the default |
| Code | Any number of GitHub repositories for each channel, also all of an organization |
| What it may do there | **Read only**, **Pull requests** (default) or **Merge too**, which asks the thread before each merge |
| Commands | **Always ask**, **Ask outside a list** or **Never ask** (default) |
| Who can allow a command or a merge | If it asks: everyone in the channel (default), or only people in Slack that an administrator names |
| What people see | One message that changes as it goes, with a **Stop** button, then a summary and the link. Each answer names its model |
| Sandbox | One for each thread, deleted after 7 days without use, with a warning in the thread before |
| Cost | A daily limit of tokens for each channel, with a warning there at 75% and 90%, and a limit of threads at work at once. At first that is 5, and there is no limit of tokens until an administrator enters one, which the page asks for |
| Pictures and files in a thread | The agent gets them, as with [files of a prompt](../adr/0032-files-of-a-prompt-wait-on-the-server.md) |
| Direct messages to the bot | Not in the first version. Nobody else would see them, and no channel's settings would count |
| Messages of other bots | Ignored, so that two bots can't answer each other for ever |

The bot starts out permissive, and an administrator can tighten each of these. Merging is the exception: it starts turned off,
because it can't be taken back as easily. The settings count for the whole bot, and a channel can have its own. The first version has one bot, one Slack
workspace and only GitHub.

## Parts

```mermaid
flowchart LR
  riley["Riley in Slack"] <--> slack["Slack"]
  subgraph server["Central server"]
    bot["Slack part<br/>(new)"] --> sessions["Sessions,<br/>owned by the bot"]
    push["GitHub part of the bot<br/>(new)"]
  end
  bot -->|"outbound WebSocket"| slack
  sessions --> daemon["The bot's agent daemon"]
  daemon --> sandbox["Sandbox of the thread"]
  sandbox <-->|"git clone and git push,<br/>through the worker"| push
  push <-->|"pushes only<br/>the bot's branches"| github["GitHub"]
```

| Part | What changes |
| --- | --- |
| Slack part of the server | New. Keeps the connection, knows which thread is which session, posts, and takes clicks on buttons |
| GitHub part of the server | New. Has the key of the bot's app, passes on clones and checked pushes, opens and merges pull requests |
| Users | A user can be a bot. It has no password, passkey, device or personal sandbox, and is never an administrator |
| Sessions | Prompts and answers can come from someone in Slack. The history says who |
| Agent daemon | Takes the rules for commands of a session, and has a tool for pull requests |
| Web page | A new page for administrators, **Slack bot** |

Machines, limits, AI connections and sessions already belong to a user. So most of the server treats the bot like
any other.

## How a mention travels

1. Slack sends the event through a WebSocket that the server opened
   ([Socket Mode](https://docs.slack.dev/apis/events-api/using-socket-mode)). So the server needs no public address. Slack ends each
   connection every few hours, and the server opens the next one before that.
2. The server saves the event with its ID, and only then confirms it to Slack, which expects that within
   3 seconds. An event that arrives twice counts once.
3. It checks the workspace, the channel, the person, and the limits. If something forbids it, it says so in the thread.
4. For a new thread, it creates a session with a new sandbox. The agent knows the names of the
   channel's repositories, and [opens the ones that the task needs](#repositories-of-a-channel). A reply in a
   thread with a session is a prompt for it, without another mention.
5. The agent works as in any session. The server changes one message in the thread. Slack allows
   [about 50 changes a minute](https://docs.slack.dev/reference/methods/chat.update) for the whole workspace, so all threads
   share them, and each changes every few seconds at most.
6. Everyone who can give the bot work can press **Stop** on that message. It ends the work as in any session, and the message says
   who pressed it. The next reply in the thread goes on from there.

If nobody confirms an event, Slack [tries again](https://docs.slack.dev/apis/events-api#retries) at once, after 1 minute and after
5 more. An app can also ask for hourly tries for a day ("Delayed Events"), which ours should. After a longer outage, Riley has to
write again.

Whatever goes to Slack first passes through `redact.rs`, as the history does. Slack keeps its own copy, which the
swarm can't delete. The settings page says so.

### With a server behind a VPN

The server connects to Slack, and never the other way round. So it can stay in a private network, without an open port. It only has
to reach Slack, GitHub and the AI services.

People who use the bot only need Slack, on any network. An administrator still needs the VPN for the settings page.

So the bot is a way to an agent on a host in the private network for people who aren't in that network. That is why its
sandboxes only reach approved sites, and never the normal network of the host.

### When a thread goes on later

- **Its sandbox sleeps:** the next reply wakes it up, as with personal sandboxes.
- **Its sandbox was deleted after 7 days:** a session can't go on without its sandbox. So the next reply starts a new session, which
  reads the thread in Slack again and begins with the thread's branch, if there is one. The bot says so.
- **The channel's tokens are used up:** the agent finishes its current answer and then waits. The thread says so, and a reply on the
  next day goes on.
- **An administrator turns the channel off, or a guest joins:** the server stops the work there at once.
- **The server was restored from a backup:** it doesn't connect to Slack before an administrator opened it. Otherwise two servers
  could answer.

## What holds the agent back

OpenCode runs in the agent daemon, outside the sandbox. Only commands and changes to files happen inside. So nothing that
the agent does in the sandbox can change these rules:

| Where | What decides | Holds even if the agent is tricked |
| --- | --- | --- |
| Agent daemon | OpenCode's permissions and our plugins: which tools there are, and whether commands ask | It has only the tools we list. But with **Never ask**, any command runs |
| Sandbox | A container or virtual machine, new for each thread | Yes, as far as those keep things apart |
| Host worker | Which sites the sandbox reaches | Yes, but [approved sites can receive data](#what-can-still-go-wrong) |
| Server | Which repositories, branches, pull requests and merges | Yes. It has the only login, and checks each request |

Hooks in the sandbox would be the wrong place, because a command there could change or remove them.

## Who may do what

People in Slack need no account in the swarm. The server knows them by their ID in Slack, never by name or email.

| | Default | An administrator can change it to |
| --- | --- | --- |
| Give it work, steer it, stop it | Everyone in the channel | Certain people |
| Allow a command | Everyone in the channel, if the bot asks at all | Certain people |

An administrator picks single people from the workspace. There are no groups: the swarm's own contain people with an account
in the swarm, and nothing says who they are in Slack.

The server looks for guests and shared channels before each task, not only when a channel is turned on. Slack marks
[guests](https://docs.slack.dev/reference/objects/user-object) with `is_restricted`, and
[channels shared with others](https://docs.slack.dev/reference/objects/conversation-object) with `is_ext_shared` or
`is_pending_ext_shared`.

## Commands

A command is what the agent types into a terminal, such as `npm install`. Today each asks its owner
([ADR 0016](../adr/0016-agents-ask-before-they-run-commands.md)). The bot's agents don't, unless an administrator chooses
**Always ask** or **Ask outside a list**.

Then the thread shows the whole command with **Allow once**, **Allow for this thread** and **Refuse**. One that is too long
to show is refused, as today. A block of text at Slack has at most
[3,000 characters](https://docs.slack.dev/reference/block-kit/blocks/section-block). The first valid click counts, and the message then says whose it was.

The list saves clicks, and isn't a border: `npm test` runs whatever the repository says. The borders are:

- a new sandbox for each thread, never a personal one
- a machine that uses the proxy with approved sites. The page refuses one with the normal network or directly on a host
- no login at GitHub in the sandbox. The server only passes on the channel's repositories
- no shared models for programs in the sandbox. Personal sandboxes have those without a key, but nobody would count what they use here,
  and a program could get around the channel's limit

## GitHub

An administrator makes one GitHub App for the bot, in their own account or
[in an organization](https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest), and chooses its
repositories at GitHub. Pull requests come from the app,
so Riley needs no access to GitHub.

At GitHub, pushing a branch and merging need the same permission, "Contents: write"
([GitHub's list](https://docs.github.com/en/rest/authentication/permissions-required-for-github-apps)). So a sandbox that
could push could also merge, whatever our settings say. Therefore:

- **The sandbox gets no login**, so nothing in it can leak one. `git` there uses an address inside the sandbox, as programs do for
  shared models. The worker adds which sandbox asks, and the server asks GitHub with a login of its own. Such a login only counts for
  [certain repositories and permissions](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app),
  and for an hour.
- For each request, the server checks that the repository belongs to the channel.
- For a push, it also reads which branches change, and passes it on only if all are the thread's own, such as
  `swarm/fix-login-3f2a`. It never passes on tags or deletions.
- `gh` doesn't work in these sandboxes, because it needs a login.
- The agent asks for a pull request, or a merge, with a tool of the daemon. The server looks at the setting each time, and
  then does it itself. Before a merge, someone in the thread has to press a button. Pull requests begin as drafts, with a link to the thread in Slack. GitHub has
  [no drafts in private repositories](https://docs.github.com/en/rest/pulls/pulls) on its free plans, so there they are ordinary ones. A merge first ends the
  draft. Even with **Merge too**, only the thread's own pull request can be merged, and GitHub's rules
  for the branch still count.

### Repositories of a channel

The agent opens a repository with a tool of the daemon. The server then clones it as for any session, into a folder of its own, and the daemon
reads its `AGENTS.md` and skills before the agent goes on. If the agent just ran `git clone`, nobody would read those, because today
the daemon only looks [when a session starts](../adr/0020-repositories-only-give-agents-text.md).

The page lists all repositories that the app reaches, with a search and **Select all** for each organization. That ticks the ones
that exist now. A repository that is created later has to be added, so that nobody opens it to a channel by accident.

**Everyone in a channel can read all of its repositories through the bot,** also without access at GitHub. The page says so next
to the list. With private and public repositories in one channel, private code could also end up in a public pull request, so the
page warns about that mix.

An app that isn't public can [only be installed on the account that owns it](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/making-a-github-app-public-or-private).
So the first version works with one organization, or one person's account.

### GitHub Actions

Pushing a branch can start GitHub Actions, which may have secrets of the repository. For an app, that happens
[without anyone approving it](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow).
The agent could have changed what they run. The app doesn't get the permission to change workflows, but a workflow that runs `npm test` runs the agent's code.
The page has to warn about this.

## What this changes in earlier decisions

Each needs an ADR before the code.

| Today | For the bot |
| --- | --- |
| Only its owner sees and steers a session ([0005](../adr/0005-copy-session-history-to-the-server.md)) | Everyone in the channel, through Slack. Still nobody on the web page, also no administrator |
| Only the owner allows commands ([0016](../adr/0016-agents-ask-before-they-run-commands.md)) | Agents don't ask, unless an administrator turns it on. Then everyone in the channel can answer, or only named people |
| The server never keeps the private key of a GitHub App ([0031](../adr/0031-each-person-has-their-own-github-app.md)) | It keeps this one, encrypted. Whoever takes over the server can change every repository of the bot |
| Usage limits nothing, because people control their daemons ([0028](../adr/0028-count-usage-from-opencodes-log.md)) | Nobody controls the bot's daemon, so its numbers can count. They arrive after each answer, so a task can go a little over. Each warning comes once a day |
| Only personal sandboxes sleep ([0045](../adr/0045-unused-sandboxes-sleep.md)) | The bot's sleep too, and are deleted after 7 days |
| Everyone starts with two sandboxes, one running ([0036](../adr/0036-give-each-person-a-share-of-a-machine.md)) | The bot needs a share of its own for each machine. Threads beyond it wait |

## What can still go wrong

- Someone in the channel, or text in a repository, can have the agent do something unwanted, and by default nobody is asked first. It can then use up the
  channel's tokens, push to its own branches, and send code of any of the channel's repositories to any approved site.
- The usual approved sites include GitHub and other Git hosts. A tricked agent could send code there with a login that somebody else gave
  it. So the page suggests a machine only for the bot, whose list has no Git hosts, because the bot's own `git` doesn't need them.
  Package registries stay a smaller gap, because one can publish there too.
- With **Merge too**, one click in the thread can change the main branch, also by someone without access at GitHub. The page warns about that.
- Whoever is root on a host can read the bot's AI keys that are in use there, as with everyone's.

## In which order

1. The bot as a user, its settings page, and answers in Slack without a repository. **Built,** with the sleeping and deleting of sandboxes from
   step 4, because a few quiet threads would otherwise hold every place that the bot has.
2. Questions about commands, who may answer them, and who may give the bot work. **Built.** After a day without an answer, the server refuses
3. The GitHub App, clones, pushes through the server, and pull requests. **Built.** `git` in the sandbox clones through the server too, and the tool itself tells the
   agent what `AGENTS.md` says
4. Limits for tokens, and settings for each channel. **Built,** with files and pictures from the thread. A channel has all of its own settings or none, and can have
   a model of its own next to that
5. Merging. **Built.** The thread is asked before each merge, and a yes is for one commit. The page tells administrators to protect the branch at GitHub too

Each comes with its tests, guide and ADR. Slack and GitHub are stand-ins in tests, so `docs/guide/status.md` says "only with a
stand-in" until someone tries it for real.

## Still to try

The rest comes from Slack's and GitHub's documentation, read on 30 December 2026. Nothing was tried.

- Whether Slack's later tries also count for a server that wasn't connected at all. Its page describes them for ordinary web addresses
- How much large repositories slow it down
