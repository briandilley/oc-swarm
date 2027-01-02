# OpenCode

OpenCode is where you write code with the swarm. The web page is for setting things up, and for a look from elsewhere. The swarm is
native to [OpenCode](https://opencode.ai/), and has no fork of it:

- **You use your own, stock OpenCode.** One plugin adds the swarm to it. There is no second program and nothing to build, and your
  local sessions stay as they are.
- **Remote sessions are normal sessions.** They have OpenCode's own look, tabs, history, keys and questions.
- **Remote agents run on OpenCode too,** from its public packages, and follow your repository's `AGENTS.md` and skills. An administrator
  can [try new versions](updates.md#try-a-newer-version-of-opencode) as soon as they come out.

- [Connect it](#connect-it)
- [Work with a remote agent](#work-with-a-remote-agent), [choose a repository](#choose-a-repository), [send files](#send-files), [change the model](#change-the-model)
- [Let an agent work without asking](#let-an-agent-work-without-asking)
- [Let your local agent do it](#let-your-local-agent-do-it), and [plans for several agents](#plans-for-several-agents)
- [Share your tools](#share-your-tools) and [use ports of a sandbox](#use-ports-of-a-sandbox)
- [Shared models in local sessions](#shared-models-in-local-sessions)
- [All commands](#all-commands), [keep it up to date](#keep-it-up-to-date), [remove it](#remove-the-plugin)

## Connect it

You need OpenCode on macOS or Linux, tested with version 2.6.7, and on Linux also with 2.7.0. Install the plugin with one command:

```sh
opencode plugin add oc-swarm@latest
```

If OpenCode is open, close it. Then:

1. Run `opencode` as usual. Its first screen says **This computer isn't connected to a swarm** until you connect it. If it doesn't, and
   there is no `/swarm` either, [OpenCode didn't notice the plugin](#if-opencode-doesnt-notice-a-change).
   Run `/swarm`, and enter the server's address. If you don't have one, ask whoever runs your swarm for it and for an account, or
   [set up your own](setup.md). If an address doesn't work, the dialog stays open and says why.
2. If the server made its own certificate, OpenCode shows a **fingerprint**. Compare it with the one that `oc-swarm server` printed,
   or the one on the server's page in a browser where you're signed in. Type `yes` if they're
   the same. From then on, OpenCode sends nothing to any other server at that address.
3. Open the page it shows in your browser, and type in the code.

To use several computers, connect each in the same way. All of them can stay open, next to your browser, and show the same sessions.

If the plugin's line is still in `cli.json`, from an earlier version, move it to `opencode.json`. Only part of the plugin works in
`cli.json`.

**If you want to change the plugin,** use your own copy of this repository. Add the full path of its `plugin` folder to `plugins` in
`~/.config/opencode/opencode.json`:

```json
{
  "plugins": ["/path/to/oc-swarm/plugin"]
}
```

Have the plugin only once in your settings, from npm, from Git or as a copy. With more, only the first one runs, and OpenCode says **Plugin failed: oc-swarm** when it
starts. Delete the lines that you don't want.

## Work with a remote agent

![The list after /swarm](../pictures/opencode-swarm.png)

`/swarm` lists your machines and your remote sessions, first those that need you. Type to search. A machine that you haven't set up
yet says **Set up**, and choosing it opens the web page for that. You do it once for each machine.

**Choose a machine to start a session there,** then an AI connection and a model. If you aren't signed in to one of your plans there, the list
says so. Choosing a ChatGPT plan signs you in right away and goes on. Choosing a Claude plan opens the right page.

**Check what it will work on.** The agent gets a fresh copy of your repository, not the folder on your laptop. Before anything starts,
OpenCode shows which repository and branch it suggests, and warns you about changes you haven't committed or pushed yet. Commit and push
what the agent needs. Then press Enter to start, or choose **Change** for [something else](#choose-a-repository). Nothing about your repository
leaves your computer before you press Enter. Then the swarm's server hears its address, to see whether anything is in the way there. OpenCode
says so before the session starts, and asks which of your accounts at GitHub to use if several fit equally well.

Such a session works in your own sandbox on that machine. To give one a new sandbox, for code that you don't trust, start it on the
web page.

**Or choose a session to go on with it.** Either way it opens as a normal session of OpenCode, in a tab of its own, with everything
that happened so far. `/new` starts a local one again.

If you have a [bot](bots.md#follow-its-work-from-opencode), its sessions are below yours. Others read what you write there.

![A remote session, with a question of its agent](../pictures/opencode-session.png)

Type what the agent should do. Its reply and the tools it uses appear as they happen, and Esc twice stops it. A prompt that
hasn't left your computer by then isn't sent later either, and the next answer says so. When the agent needs your answer, a question
shows exactly what it wants to do. Allow it once, for the session, or refuse and say why.
While you type, a new question waits until you pause, and a line at the bottom says so. Your text stays in the prompt, and an Enter for
it allows nothing.

If you press Esc twice before the agent has written anything or used a tool, OpenCode puts your prompt back into the input, so that
you can change it. The agent got it already, so a line below your next prompt tells it which one that replaces. The web page and your
other devices show both prompts, and that line.

- **While you work on something else,** a line at the bottom says when a remote agent needs you. Click it, press Ctrl+Y or run
  `/swarm-answer`. You can also answer in your browser or on your phone. The first answer counts.
- **If an agent works for hours without you,** the same line says so, and leads to its session. See
  [Agents that work for long](#agents-that-work-for-long).
- **`/diff`** shows what the agent changed.
- **`/swarm-list`** keeps your remote sessions open beside your chat, and updates by itself:

  ![Remote sessions beside a local chat](../pictures/opencode-list.png)

- **`/swarm-details`** shows the state of the session, its repository, its model and what it used, with links to its web pages.
  It also says which version of the swarm the server and your plugin have. The session's page has what its agent
  [was told about where it works](hosts.md#what-agents-are-told).

  ![The details of a remote session, with its tokens and their estimated cost](../pictures/opencode-usage.png)

- **If a session can't go on,** a line above the prompt says why and what helps. For a repository that couldn't be cloned, that is
  `/swarm-clone`, which tries again.

**Nothing in such a session runs on your computer,** and the agent can't see your local files. So `!` commands, `@` and your own commands
are refused there, and OpenCode says so. To name a file on the machine, write its path without the `@`.

**Your sandbox may be asleep.** Your next prompt wakes it up. The line above the prompt names the programs that ended, and the other session if that
[needed its place](sessions.md#when-a-sandbox-goes-to-sleep). The answer to that prompt says it too, and it stays in the conversation.

**A prompt may have to wait for a place,** if you already run as many sandboxes on the machine as you may. An unused one of yours then goes to sleep
after 2 minutes, and the prompt starts by itself. If none can, the line above the prompt says what is in the way, such as another agent at
work. Answer it or stop it in its session, or open the address below that line to stop a sandbox. Files stay.

**Commands in the background,** such as a long build or a development server, are named above the prompt. Once one ends, what the
agent does next appears by itself. Esc only stops an agent at work, and also ends what runs in the background. `/swarm-stop` works in
both cases and says what ended.

### If the connection breaks

You can close the laptop or change networks at any time, and a short restart of the server does no harm either. Agents keep
working. OpenCode tries again by itself, and then shows everything that happened, once.

If it breaks while you send a prompt or an answer, OpenCode finds out whether that arrived. If it didn't, your text is still there
for you to send. Files on their way go on by themselves, followed by their prompt. After more than two minutes, no prompt goes by
itself any more.

If it breaks when you stop an agent, the session says that your stop hasn't reached the server yet, so the agent may still be working.
OpenCode sends the stop again until it arrives, however long that takes, and then the session says so. If you closed OpenCode, this goes
on once you open it again. Your next prompt waits for the stop, for up to two minutes.

A late stop ends nothing that you or someone else began since with another prompt, such as on your phone. Allowing a command isn't a
prompt: if you only did that meanwhile, the stop still ends the agent.

If the server is gone for good, run `/swarm-sign-out`. Then `/swarm` connects to another one.

### System notifications

OpenCode can show one while you use another window. Turn that on for OpenCode and the swarm together, in `~/.config/opencode/cli.json`:

```json
{ "attention": { "notifications": true } }
```

You get one when a remote agent needs your answer, and when one has worked for hours without you.

## Choose a repository

An agent can start with any repository, not only the one you have open. Run `/swarm`, choose a machine, an AI connection and a model, and then
**Change**:

![The list of repositories in OpenCode](../pictures/opencode-repositories.png)

- **Your repositories at GitHub** are in this list, also private ones and those of your organizations, from all your
  [connected accounts](sessions.md#your-repositories-at-github). First come those that you started a session from in the last 30 days, and then those that changed last.
  Type part of a name to find one. They come in while the list is open already.
- **Or paste any address:** from the address line of your browser, for `git clone` or for SSH, or just `alex/shop` for one at GitHub. If it's the page of a branch or a
  file there, OpenCode takes that branch too. For a pull request or a commit, it asks for the branch.
- **Then choose a branch,** or press Enter for the usual one. You can type any other name.

OpenCode then shows what the session starts with, and what can't work: the machine's network rules don't allow that address, none of your accounts reaches
the repository, or the account isn't turned on for your sandbox there. You can start anyway.

**If something is missing in the list,** it says why, and choosing that line helps:

| It says | What to do |
| --- | --- |
| **Connect GitHub to see your repositories** | Connect an account. Then the list is back |
| **Approve this device again to see your repositories** | You approved this computer before it could see the names of all your repositories. Until you do, you can paste addresses |
| **The login of … ended** | Connect that account again. The repositories of your others are there |
| **… wants you to sign in there first** | That organization has a sign-in of its own. Sign in at `github.com/orgs/NAME/sso`, and connect your account again |
| **GitHub isn't answering, so your repositories aren't here** | Choose it to try again, or paste an address |
| **Your server needs an update to list your repositories** | Ask whoever runs it to [update it](updates.md). Until then, paste an address. If you have several accounts, OpenCode then asks each time which one to use |

The list has up to 2,000 repositories of each account, and 500 branches of each repository. You can still paste and type all others. **Private repositories only work at GitHub.** At other Git hosts,
only public ones do.

No tool gives this list to an agent. But programs on your computer that can read the plugin's login could get it too, and the page where you
approve the computer says so.

## Send files

Drop a file on the prompt. `[File 1: error.log]` appears there, and the file goes with your prompt. Delete that
to leave it out, or drop the file again if you meant its path. You can also paste a picture that you copied. A prompt takes up
to 10 files, 20 MB together, and no folders. If a file can't be sent, your prompt isn't sent either. It stays in the session with
the reason, and the up arrow gets it back. On the [web page](sessions.md#files), a prompt can have 200 MB.

If a name often belongs to secrets, such as `.env` or `id_ed25519`, OpenCode asks before anything leaves your computer. It keeps no copy
of the files in such a session, except that its terminal keeps pictures you paste from the clipboard as long as your prompt is in its history. It
does keep the conversation, and so whatever the agent quotes from a file.

## Change the model

![Models of different services in one list](../pictures/opencode-models.png)

Run `/models`. In a remote session, it lists only what agents can use on that machine. The change goes along with your next prompt.

**Some AI services don't list their models,** so `/models` can't either. Run `/swarm-model` instead, choose the AI connection and type the
model's name. If the service does list them, press `ctrl+t` to type another one. From then on, `/models` has that model in all your sessions
on this machine.

**OpenCode asks first** if the model belongs to another AI connection or is another shared model, because the whole conversation then goes
there. It also asks if you changed the model in another way than with these two commands, such as with a key or on your phone. Until you
answer, nothing is sent. If the agent is still working, it finishes with the model from before. Its subagents use the same model as it does.

To add an account, see [AI connections](ai.md). `/swarm-add-account` copies an API key that you saved in OpenCode to the server, which keeps it encrypted until
you disconnect it there. Your account in OpenCode stays as it is. Sign-ins to plans can't be copied. `/swarm-claude` and `/swarm-chatgpt` show
your own Claude and ChatGPT plans with the computers where you are signed in, and sign you in to another one or
[on another computer](ai.md#the-same-plan-on-several-computers).

## Let an agent work without asking

Agents ask before each command. If you don't want that for one of them, press `ctrl+x h` in its session, or run `/swarm-without-asking`:

- **Ask first:** the agent asks before each command.
- **Work without asking:** it runs every command by itself, also those of its subagents. A command that waits for your answer runs too.
- **For new sessions:** how all your new sessions start. Those you have stay as they are.

You can also choose **Allow this and everything after it** when the agent asks. To take it back, press `ctrl+x h` again. The agent then asks
from its next command on, and what runs already goes on.

**The first time, OpenCode says what this means.** The agent can use everything that its sandbox reaches. That is also your home or office
network, unless the machine is limited to what the proxy allows. It can change or delete all files in the sandbox, also those of your other
sessions there, and push with your GitHub account if you connected that. You read this once, and again only if something is new, such as on
a machine that runs agents directly on the computer. Only a [plan for several agents](#plans-for-several-agents) shows it each time.

**It still asks** before it uses [tools that you share](#share-your-tools). And [the sandbox](how-it-works.md#what-is-kept-apart) keeps it from
your computer and from other people's work, as before.

**You always see which agents don't ask.** The line above the prompt says **Works without asking**, `/swarm-list` says **without asking**,
and `/swarm-details` says **Runs them without asking**. The conversation says where this began and where it ended. The session's web page, whose
address `/swarm-details` shows, marks each command that ran that way with **Ran without asking**, also those of subagents.

**An agent that asks can work next to one that doesn't.** All your sessions share one sandbox on a machine, unless you start one with a
new sandbox. So the one that doesn't ask can change a file that the other one runs.

**If one works for hours without you,** such as because it goes round in circles, [OpenCode tells you](#agents-that-work-for-long).

An administrator can turn this off for a machine. All agents there ask then, also those at work. If your computer was connected before the
swarm had this, OpenCode has you approve it once more before it changes how your new sessions start.

You can't turn it on in OpenCode Mobile, but you see it there, with a link to the page that changes it.

## Agents that work for long

After 4 hours without you, OpenCode tells you that an agent still works: with a [system notification](#system-notifications) while you use
another window, and with a line at the bottom until you open its session. Click the line, press Ctrl+Y or run `/swarm-answer` to get there.
The agent goes on meanwhile. To end it, press Esc twice or run `/swarm-stop`.

- **It counts from your last prompt or answer.** What a local agent or another agent of a plan writes doesn't change that.
- **Only work counts,** also that of subagents and of commands that the agent waits for. The time while it waits doesn't: for your answer,
  for a place on its machine, for a shared model, or at a limit of its AI service. So your last prompt can be longer ago than the hours that
  you read. Only a subagent at such a limit still counts.
- **You hear of it again** after 4 more hours.
- **You also hear of your [bots](bots.md#follow-its-work-from-opencode).** The name of the bot is before the title of the session. There, a message of anyone in the thread starts the
  time anew. If you connected this computer before it could use those sessions, it stays quiet about them until you approve it again.

To choose other hours or **Never**, open **How your sessions work** on the web page, in the menu with your name. The line above the prompt
has its address. Your [phone](phone.md#notifications) can tell you too.

## Let your local agent do it

The agent in a local chat can work with your remote sessions too. Write, for example:

> Ask an agent on the Linux tower to run the tests, and tell me what fails.

- **It asks you** before it starts something on a machine with one of your AI connections, and before it reads a session that you started.
  Your answer counts for that chat until OpenCode restarts. It says whether the remote agents
  [work without asking](#let-an-agent-work-without-asking), which follows your setting for new sessions. A local agent can't change that.
- **Questions of remote agents still come to you alone.** Your local agent has no tool that answers them, and OpenCode's own tools for
  sessions don't work with remote ones. It only sees their titles.
- **An agent that may run commands on your computer can do there whatever you can,** also with your remote sessions. OpenCode allows
  commands unless a rule says otherwise. To be asked before each one, add
  `{ "action": "shell", "resource": "*", "effect": "ask" }` to `permissions` in `opencode.json`. An agent that may read files outside its
  project could also find this computer's sign-in to the swarm.
- The remote agent gets only the prompt, which says that a local agent wrote it. The AI service of the local chat sees whatever
  its agent reads there.
- One chat can start 5 sessions, and have 3 at work at once.

This also works from OpenCode Mobile, if it's connected to this computer. To forbid all of it, add a rule to `opencode.json`:

```json
{ "permissions": [{ "action": "remote_sessions*", "resource": "*", "effect": "deny" }] }
```

## Plans for several agents

![A plan that waits for approval](../pictures/plan.png)

For work that several agents can do side by side, ask for that:

> Have one agent fix the parser on the Linux tower, and another one test it in the VMs.

1. **Your local agent proposes a plan,** and nothing starts yet.
2. **You read it** with `/swarm-plan`, or open its link on your phone. You see the prompt of each agent, word for word, where it
   works, what it may use, and whether it asks before it runs commands. Press `w` to change that for one of them. Then press `a` to approve
   the plan or `r` to refuse it. If the plan changes, you read it again.
3. **The server starts the agents by itself,** also if you close the laptop right after. They can write to each other, up to the number
   of messages in the plan. Those that don't [work without asking](#let-an-agent-work-without-asking) still ask you before they run commands.
4. **Your chat hears by itself** when an agent is done, can't go on, or has waited for you for half a minute. Once all are done, your
   local agent sums up what came of it. If you closed OpenCode, the chat catches up when you open it again.

![A plan at work beside the chat that proposed it](../pictures/opencode-plan.png)

While it runs, a line above the prompt says how the agents are doing, and `/swarm-plan` shows the agents next to your chat. Press `enter` to open the session of one and correct it, while the
others go on, `v` to read the plan again, or `e` to end it. All of them stop after the hours in the plan. For other hours or another
number of messages, approve it in the web page.

If an agent needs something that you share, such as a browser, the plan says which one and from which computer. It can't use anything
else that you share, and asks you before it uses this one. If you write to an agent yourself, the chat only hears that you did. If you stop
one yourself, no other agent can make it go on.

The chat hears the end of what each agent wrote, so that goes to the AI service of the chat too.

## Share your tools

Remote agents can use MCP servers of your laptop, such as Playwright with its browser. Run `/swarm-share` and choose one. This doesn't
work on Windows yet.

- OpenCode shows the exact command first, and nothing is shared before you agree.
- **The tools work outside the sandbox,** so each session asks before it uses an MCP server for the first time.
- Playwright gets an empty profile for each session, unless you choose your own.
- It only works while OpenCode is open on the laptop. Run `/swarm-share` again to stop, which also ends what agents do with it.
- **Tools you share** in the web page's menu shows what your agents did.

**MCP servers at a web address** work too, such as an issue tracker. Agents can then do what you can do there, and that
service can't tell them from you. OpenCode shows the whole address first, and each session's question names its host. If the
service wants you to sign in, its page opens in your browser. Only go on if you know its address. Over SSH, open the link on any
device, then copy the address of the last page and paste it into OpenCode. This sign-in is apart from the one in OpenCode,
stays on the laptop, and ends when you stop sharing or sign out of the swarm.

- **The address has to start with `https://`**, unless the MCP server runs on the same computer.
- **Some services don't let programs register themselves.** OpenCode then says what to register there, and what to add
  under `oauth` in its settings.
- **Agents see `[secret]` instead of anything that looks like a key in the address.** That can also be an ID, such as a project's.
  If a tool wants that ID as an input, write it in your prompt.

## Use ports of a sandbox

To use a development server or a database of your sandbox on your own computer, run `/swarm-ports`. In
a remote session it shows that sandbox's ports, and otherwise it asks for the machine first. Choose a
program, or enter another port. OpenCode asks once, and then the port has an address such as `127.0.0.1:3000`. It works
for every program and every person on your computer while OpenCode is open, but not for others in your
network. Then choose:

- **Open in browser** shows the site. OpenCode first looks whether a website answers there, and says so if not. A development server that
  only speaks HTTPS doesn't work this way, so have it use HTTP. Over SSH, OpenCode shows the address instead.
- **Copy the address**, for a database client or another program.
- **Close it** cuts everything that uses the port.

Run `/swarm-ports` again to get back to a port that is open.

On the swarm's own computer, OpenCode doesn't open your browser, but shows the address. Use another browser for these ports, or open the
swarm by its network address, because a hostile page could otherwise replace your sign-in to the swarm.

**Or the preview on the page of a session?** `/swarm-ports` is the shorter way while you are in OpenCode, and the only one for databases
and other programs that aren't websites. [The preview](sessions.md#see-a-development-server) shows a site next to the conversation, also
on your phone, and you can share it.

## Shared models in local sessions

If someone in the swarm [shares models](shared-models.md) with you, `/models` has them under "Shared local models" for your
sessions on this computer too. What you write then goes through the swarm to
that model, and so do the files that the agent reads and the output of its commands. Whoever runs the swarm's
server or the model's server could technically read that.

If others use the model too, your request waits for its turn. OpenCode shows its place in line above the prompt, or that you reached your
limit for this model. Esc twice takes it out of there. That doesn't stop subagents, which OpenCode lets go on, so the model may stay
busy until you stop them too. If the model can't be reached, the session says so and keeps its work. Write "go on" later, or
choose another model.

## All commands

| Command | What it does |
| --- | --- |
| `/swarm` | Choose a machine or a remote session. `/swarm-new` is another name for it |
| `/swarm-list` | Keep your remote sessions open beside your chat |
| `/swarm-answer` | Answer a remote agent |
| `/swarm-without-asking` | Choose whether this agent asks first, or how your new sessions start. `ctrl+x h` does the same |
| `/swarm-details` | State, repository, model and use of this session, and the version of the swarm |
| `/swarm-model` | Change the model of this session, also to one that isn't in `/models` |
| `/swarm-stop` | Stop this session's agent and everything it started |
| `/swarm-clone` | Try again to clone the repository |
| `/swarm-plan` | Read, approve or follow a plan for several agents |
| `/swarm-share` | Share MCP servers with your remote agents |
| `/swarm-github` | Connect your accounts at GitHub, or disconnect them |
| `/swarm-ports` | Use a port of your sandbox on this computer |
| `/swarm-add-account` | Copy an API key to the swarm |
| `/swarm-claude` | Your Claude plans: see where you are signed in, add one, sign in again or sign out |
| `/swarm-chatgpt` | Your ChatGPT accounts: see where you are signed in, add one, or sign in on another computer |
| `/swarm-sign-out` | Disconnect this computer |
| `/models`, `/diff`, `/new` | OpenCode's own. The first two also work for remote sessions |

## Keep it up to date

**The plugin updates itself.** OpenCode looks for a new version when its background service starts, such as after you turned on your computer,
and then once a day. It installs the new version without a message. An OpenCode that is open goes on with the one before, so close it and
open it again to use the new one.

This means that new code arrives on your computer without asking you. If you don't want that, [be asked first](#be-asked-first). The plugin can
also get newer than your server. Small differences do no harm. If the server is too old, OpenCode says that it "is too old for the swarm's
plugin in this OpenCode", and that its administrator has to update it. If the plugin is too old, it says that too. After an update of the
server, you may have to approve OpenCode again, because it can do more than before.

**To update at once,** run this in another terminal, in the folder where you have OpenCode open. Then open OpenCode again:

```sh
opencode plugin update
```

In any other folder, it can say **No plugin updates available** although there is one.

**To get the version of your server,** run `/swarm-details` in a remote session. It shows the version of the server and of your plugin. If they
differ, it also has a command that gives your plugin the server's version, or says that npm doesn't have that one. That is so for versions up to
`0.1.0-beta.5`, and for servers built from what isn't a version yet. [From Git](#install-it-from-git), you can get those too. If the command takes you to a version that isn't the newest, the
plugin stays there. To get new ones again, [install it as before](#choose-which-versions-you-get).

If the old version is still there after that, see [If OpenCode doesn't notice a change](#if-opencode-doesnt-notice-a-change).

### Be asked first

Install the plugin without `@latest`:

```sh
opencode plugin add oc-swarm
```

OpenCode then only says that there is a new version, and you install it:

1. Run `/plugins`, and move to `oc-swarm` under **Server** with the arrow keys. If there is a new version, it says **update available**.
2. Press Ctrl+U to update.
3. Close OpenCode and open it again.

### Choose which versions you get

| Install | You get |
| --- | --- |
| `oc-swarm@latest` | Stable versions, by themselves |
| `oc-swarm` | Stable versions, when you say so |
| `oc-swarm@beta` | Betas, when you say so |
| `oc-swarm@0.1.0` | Only this version |

**No stable version is out yet.** Until then, `oc-swarm@latest` and `oc-swarm` give you the newest beta, so don't use `oc-swarm@beta` yet.

To change, run `opencode plugin add` with the other one, then open OpenCode again. It takes the place of the one you had.

### Install it from Git

OpenCode can also get the plugin from this repository instead of npm. You need Git for that. It's the way to get betas by themselves once
there is a stable version:

```sh
opencode plugin add 'git+https://github.com/briandilley/oc-swarm.git#develop::path:plugin'
```

| Address | You get |
| --- | --- |
| `git+https://github.com/briandilley/oc-swarm.git#main::path:plugin` | Stable versions, by themselves |
| `git+https://github.com/briandilley/oc-swarm.git#path:plugin` | Stable versions, when you say so |
| `git+https://github.com/briandilley/oc-swarm.git#develop::path:plugin` | Betas, by themselves |

Until a stable version is out, the first two give you the newest commit of `main` instead.

**To change between Git and npm, or to another address,** add the new one and remove the old one, then open OpenCode again. This changes
from Git to npm:

```sh
opencode plugin add oc-swarm@latest
opencode plugin remove 'git+https://github.com/briandilley/oc-swarm.git#main::path:plugin'
```

For `/swarm-details`, the plugin fetches the list of commits from GitHub. Without GitHub, it may only say something like `commit af79cc89`.

**With a copy of this repository,** run `./update` there, then `opencode service restart`.

### If OpenCode doesn't notice a change

After `opencode plugin add`, OpenCode can miss the change of its settings. That is rare. You then have the old version although you opened
OpenCode again, or no `/swarm` if you just installed the plugin. For the server's version, `/swarm-details` says so.

The same command again changes nothing. Only if it's still like that after you opened OpenCode again, run this in any folder. Then open it once more:

```sh
opencode reload
```

If a local agent is asking you something, that question is cancelled, and the agent goes on without your answer. Everything else goes on.

If that doesn't help either, run `opencode service restart`, which also stops the commands that your local agents run, programs that they
started, and what runs in OpenCode's terminals.

## Remove the plugin

1. Run `/swarm-sign-out`. That ends the token and deletes it from this computer.
2. Remove the plugin in the same words that you installed it with. `opencode plugin list` shows them under **SOURCE**, in a folder where you
   have OpenCode open:

   ```sh
   opencode plugin remove oc-swarm@latest
   ```

   If you use a copy of this repository, delete its line from `opencode.json` instead.

OpenCode and your local sessions are then as they were before, and your remote sessions stay in the server's web pages.

Remote sessions that you opened in OpenCode stay in its list to read. Don't go on with them there, because
without the plugin a local agent would answer, and read what the remote one wrote.

If you removed the plugin first, the token is still in `~/.local/share/oc-swarm`, or in `oc-swarm` under `XDG_DATA_HOME`. Delete that
folder, and end the device in the web pages under **Where you're signed in**. Only your account on the computer can read it.
