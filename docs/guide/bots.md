# Bots

You can have a bot in Slack or Discord. People mention it in a channel, and one of its agents answers in the thread:

> **Riley:** @Fern which of these three CSV libraries for Python still get updates?
>
> **Fern:** Working… 2 steps so far. `Stop`

When the agent is done, its answer comes as a new message in the thread, with the name of the model. A reply in the thread goes to the
same agent, without another mention.

People who write to a bot need no account in the swarm and no VPN, only Slack or Discord. The bot is yours: you choose who may talk to it, where its
sandboxes run and what it answers with, and you pay for its model. You can have several, each with its own job, such as one that knows
your web shop and one that helps with SQL.

## What happens with a message

```mermaid
flowchart TD
  riley["Riley mentions the bot in a channel"] --> slack["Slack or Discord"]
  slack -->|"through a connection that<br/>the server opened"| save["The server saves the message"]
  save --> may{"Did the owner add Riley, this<br/>channel, or a role of Riley's?"}
  may -->|"no"| why["The bot says once that it<br/>only works for people<br/>whom its owner added"]
  may -->|"yes"| known{"Does this thread<br/>have a session?"}
  known -->|"no"| new["A new session, with a new sandbox.<br/>The agent reads the thread"]
  known -->|"yes"| next["The message is the<br/>next prompt of that session"]
  new --> agent["The agent works on your machine"]
  next --> agent
  agent -->|"how far it is"| state["One message in the thread,<br/>with a Stop button"]
  agent -->|"its answer"| answer["A new message in the thread"]
```

The server connects to Slack or Discord, and they never connect to the server. So your server can stay in a private network, without an open
port. It only has to reach:

- **For Slack:** `slack.com` and its subdomains, such as `files.slack.com`
- **For Discord:** `discord.com`, `cdn.discordapp.com` and the subdomains of `discord.gg`, also with WebSockets

Most of this page counts for both. [What is different in Discord](#what-is-different-in-discord) has the rest.

## Set one up

An administrator first has to [let you have bots](people.md#let-someone-have-bots). Then **Bots** is in the menu of the web page. In Slack, you
have to be allowed to add apps to your workspace. Some workspaces want one of their administrators to approve each. In Discord, you need the right to
manage the server that the bot is for.

```mermaid
flowchart TD
  new["Press New bot, give it a name,<br/>and choose Slack or Discord"] --> app["1. Create its app there,<br/>and enter its tokens"]
  app --> you["2. Send it a code,<br/>so that it knows you"]
  you --> machine["3. Choose a machine<br/>that uses the proxy"]
  machine --> model["4. Give it a model"]
  model --> works["Write to it"]
  works --> others["Add people and channels,<br/>and a daily limit"]
```

1. Press **New bot**. Its page then shows one step after the other, and the first one is to create its app:
   - **In Slack,** you copy a text that tells Slack what the app needs, and Slack gives you two tokens. Enter them under **Connect it**.
   - **In Discord,** follow [the steps below](#create-its-app-in-discord).
2. Under **Your account**, press **Make a code**. Send the code to the bot in a direct message. The page then asks **Is this you?** and
   shows who sent it. Until you say yes, the bot works for nobody. The code works once, for ten minutes, and never in a channel.
3. Under **Machine**, choose where its sandboxes run. The machine has to [connect through the proxy](hosts.md), because people who
   write to the bot may be nobody in your network. One that runs sandboxes directly on the host doesn't work either.
4. Under **Model**, press **Add connection** and enter an API key for the bot. Then choose the connection and a model, and press
   **Save model**. See [what it can answer with](#what-it-answers-with).

Each bot needs an app of its own. A free workspace in Slack can have 10 apps.

### Create its app in Discord

```mermaid
flowchart TD
  portal["Create the app in Discord's<br/>Developer Portal, and copy its token"] --> connect["Enter the token on the bot's<br/>page and press Connect"]
  connect --> missing{"Is something<br/>missing?"}
  missing -->|"yes"| says["The page says what, with a button<br/>to where you can correct it"]
  says --> connect
  missing -->|"no"| code["It is connected, and<br/>you go on with step 2"]
```

1. Open [Discord's Developer Portal](https://discord.com/developers/applications), press **New Application**, and give it the bot's name.
2. Under **Installation**, choose **None** as **Install Link**, and save. Otherwise, Discord doesn't let you do the next step.
3. Under **Bot**, turn off **Public Bot**, so that nobody else can add it to their server. Turn on **Message Content Intent**, so that it can read what people write
   to it. Then save.
4. There, press **Reset Token** and copy the token. Discord shows it only once.
5. Enter it on the bot's page and press **Connect**. The page says that the bot is in no server yet. Press **Add it to your server** and choose yours. Then press **Connect** again.

## Choose who may talk to it

At first, only you can. Under **Who may talk to it**, you add others:

![The page of Riley's bot Fern, with what it used today, and Alex and a channel who may talk to it](../pictures/bot.png)

| | Where they can give it work |
| --- | --- |
| **Add person** | In every channel that the bot is in, and in direct messages |
| **Add channel** | Everyone in that channel can, but only there. In Slack, first invite the bot with `/invite @Fern`. In Discord, everyone who can write there can. If the channel is private, first add the bot's role to it |
| **Add role** (only in Discord) | Everyone with that role can, in every channel that the bot is in, but not in direct messages. Whoever may give the role in Discord decides who can use your bot |

- **Before you add a channel,** the page says who can read along. In Slack, that is whether anyone can join it, and whether it has guests or people from
  other workspaces. In Discord, it is whether everyone in the server can read it, or which roles can. The bot's answers can have what is in your files, and everyone in the channel sees them.
- **Guests of your workspace, people from others and other bots** can't give it work, wherever they are. In Discord, neither can people who haven't accepted the
  rules of the server yet.
- **Everyone who may talk to it** can also press **Stop**. The message then says who it was. Only you can answer what its agents ask, until you press
  **Change** next to someone and turn on **Allow commands**.
- **Taking someone away counts at once.** What the bot does for them right now stops, also in threads that are open. But if someone else who may talk to it
  wrote in a thread after them, the work there goes on. If someone [loses a role](#what-is-different-in-discord) in Discord, that takes up to a minute.
- **Only the thread is read** by the bot's agents, not the rest of the channel. It goes to the AI service that you chose. In Discord, your server
  itself [gets more than that](#what-is-different-in-discord).

You always hear why the bot can't work on its page. A thread only hears that its owner can see why, so nobody there learns anything about
your swarm.

## Follow its work from OpenCode

You can read what the agents of your bot do, and write to them, without going to Slack or Discord. Nobody else can, also no administrator.

**In OpenCode,** run `/swarm`. **Sessions of your bots** are below your own, each with the name of its bot. One opens as a normal session, with everything that
happened in its thread. `/swarm-list` has them too. If `/swarm` says **Approve this device again**, choose that first: you connected this computer before it could do this.

![A session of Riley's bot Fern in OpenCode. The line above the prompt says that everyone in the Slack thread reads what you write there](../pictures/opencode-bot.png)

**In your browser,** they are under **Sessions**, and on the bot's page under **Its sessions**.

- **The thread sees what you write.** It shows your text with your name and where you wrote it, and then the answer. A line above the prompt reminds you of that. In a
  direct message, whoever writes to the bot there reads it.
- **You can answer when an agent asks,** and stop it, with the same questions and keys as in your own sessions. The thread sees that it was you. OpenCode doesn't notify you of these questions,
  because the thread already asks.
- **Someone who writes to your bot directly** hears once, before anything else: "My owner can read this conversation, and write in it."
- **If its agent has worked for hours** since anyone last wrote there, the lists in your browser say so, and so does the session. The hours are those that you
  [chose for your own sessions](sessions.md#agents-that-work-for-long). OpenCode [tells you too](opencode.md#agents-that-work-for-long),
  and leads you to the session. OpenCode Mobile doesn't, because it doesn't have these sessions.
- **It counts like a message of yours in the thread,** also for the [daily limit](#limit-what-it-uses). Write at most 10,000 characters. Files can only be added in Slack or Discord, because the thread couldn't see them.
- **The model, and when agents ask,** are the same for all sessions of a bot. You choose them on its page.
- **Its files, changes, terminals and previews don't open.** Ask the agent to show something in the thread.
- **OpenCode Mobile doesn't have these sessions.** Use your browser on a phone. Your local agents can't use them either.

If you lose the bot or access to its machine, you can't open its sessions any more.

## What it answers with

- **A key of its own.** It isn't among your own AI connections, so you see what the bot costs. This is the usual way.
- **Shared models,** if whoever shares them turned on [**Also for bots of these people**](shared-models.md#let-bots-use-a-model). Otherwise, the page says which
  ones the bot can't use, and whom to ask. Models from your own model servers need no switch. You only have to be
  among those who may use them.
- **Your own Claude or ChatGPT plan,** but only while nobody else may talk to the bot. Those plans are only for you. You sign in once more on the
  bot's page, for the computer that its machine is on, and can't add anyone before you choose another connection.

## Tell it what it's for

What you write under **Instructions** is read by its agents before each conversation. For example what the bot helps with, how it should answer, and what it should leave alone.
Anyone who may talk to it can ask what is there, so don't put secrets into it.

## Have it ask before commands

A command is what an agent types into its terminal, such as `npm install`. Under **Commands** you choose what happens before it runs one:

| | |
| --- | --- |
| **Never ask** | Agents run any command in their sandbox. A bot starts out like this |
| **Ask outside a list** | Commands on your list run at once, and the thread is asked about others |
| **Always ask** | The thread is asked about each command |

If an administrator chose for the machine that agents always ask, that counts for bots too, also for commands on your list.

```mermaid
flowchart TD
  wants["The agent wants to run a command"] --> free{"Does it need someone?"}
  free -->|"no"| runs["It runs"]
  free -->|"yes"| asks["The thread shows the whole command,<br/>with three buttons"]
  asks -->|"Allow once"| runs
  asks -->|"Allow for this thread"| similar["It runs, and later ones<br/>like it don't ask"]
  asks -->|"Refuse, or nobody<br/>answers for a day"| without["The agent hears that,<br/>and goes on without it"]
```

The first click counts, and the message then says whose it was.

- **What holds agents back** is their sandbox, a new one for each thread, and the sites that the machine may reach. If someone tricks an
  agent, it can still send what it knows to one of those sites.
- **In a container, commands run as root** if the machine allows [system packages](hosts.md#let-agents-install-system-packages). So everyone who may talk to the
  bot can have it do what root can do there. If you don't know them all, choose a machine with [virtual machines](virtual-machines.md).
- **On the list,** enter how commands begin, one on each line. `npm test` also covers `npm test -- --watch`, but not `npm test; ls`, because that is
  more than one command. The list saves clicks, but doesn't protect: `npm test` runs whatever the files say.
- **"Allow for this thread"** counts until the thread gets a new sandbox, also if you choose **Always ask** later. The question shows what else it covers.
- **A command that is too long** to show is refused, because nobody could check it. In Discord, that is from about 1,500 characters, and in Slack from about 2,900. The agent is told to put it into a file.

## Let it work on code

The bot gets an app of its own at GitHub, which no other bot uses. It never gets any of [your own accounts](sessions.md#your-repositories-at-github) either, also
none that you use in all your sandboxes. The bot never does more at GitHub than you may do there yourself.

1. Under **GitHub**, choose where the repositories are: in your own account, in an organization that you own, or in one that
   [someone else owns](#if-someone-else-owns-the-organization). Press **Connect GitHub**.
2. GitHub asks you to create the app, then to show who you are, and then which repositories the app may use.
3. Back on the page, choose under **Repositories that it may use** the ones for this bot, and press **Save repositories**. Ones that you create later
   have to be added, so that nobody opens them to others by accident.

Then someone can write "@Fern the total in the shop is wrong, please fix it". The agent finds the repository by its name, reads its `AGENTS.md`, and works on
a branch of its own. When it is done, the thread has a link to the pull request.

```mermaid
flowchart TD
  sandbox["git in the thread's sandbox,<br/>without a login"] -->|"fetches or pushes"| server["Your server"]
  server --> mine{"Did you choose the repository<br/>for this bot and channel?"}
  mine -->|"no"| refused["Refused, with the reason"]
  mine -->|"yes"| branch{"If it is a push: only to<br/>the thread's own branch?"}
  branch -->|"no"| refused
  branch -->|"yes"| you{"Does GitHub say that you<br/>may do that yourself?"}
  you -->|"no, or no answer"| refused
  you -->|"yes, with a login that<br/>only the server has"| github["GitHub"]
  agent["The agent asks for<br/>a pull request"] --> server
```

Under **What its agents may do there**, you choose between:

| | |
| --- | --- |
| **Only read** | Agents can look at the code, and change only their copy |
| **Open pull requests** | Each thread can push one branch of its own in each repository, such as `swarm/fix-the-total-3f2a1c`. It can't push to others, delete any, add tags or merge. A bot starts out like this |
| **Merge too** | The same, and agents can also ask the thread to [merge](#let-it-merge) their own pull request |

- **Whoever may talk to the bot can read its repositories** through it, also without access at GitHub. For a channel, you can press **Change** next to it and turn
  on **Only some repositories**. That ends if you remove the channel. You and people whom you added by name can still ask the bot there, and it can then use all of its repositories.
- **If you lose access to a repository,** the bot does too. The server asks GitHub again before each push, pull request and merge. For reading, a yes counts for five
  minutes. If GitHub doesn't answer, nothing is changed there, and the thread says that the bot couldn't find out.
- **GitHub's answer doesn't cover everything.** It doesn't say whether you signed in to your organization, or which rules a branch has. GitHub applies those rules to the app itself.
- **The server keeps no login of yours,** only your name and number at GitHub. The one with which you show who you are is ended at once.
- **Pull requests** come from the app and begin as drafts, with a link to the thread. In a public repository, they name no people and don't mention where the thread is. On GitHub's free plans, private repositories have no drafts, so there they are
  ordinary ones. If someone writes in the thread again, the agent goes on with the same branch and pull request, also after its sandbox was deleted.
  What it didn't push is gone then.
- **A pushed branch can start GitHub Actions,** with what your workflows are allowed to do. The app can't change the workflows themselves, but one that runs `npm test`
  runs the agent's code. So protect secrets there as from anyone who can push.
- **Choose a machine that doesn't allow `github.com`** or other Git hosts. The bot's `git` doesn't need them, and a tricked agent could otherwise send code
  there with a login that somebody else gave it.
- **Don't mix private and public repositories.** Private code could end up in a public pull request. The page warns about that.
- `gh` doesn't work in the bot's sandboxes, because it needs a login. Files in Git LFS stay as small text files that only point to them.

To end all of that, press **Disconnect**, and then follow the link to delete the app at GitHub too.

### If someone else owns the organization

Only an owner of an organization can create an app in it. Choose **In an organization that someone else owns**, press **Make a link**, and send the link
to an owner. They need no account in the swarm, but their browser has to reach your server.

```mermaid
flowchart TD
  you["You make a link<br/>and send it"] --> owner["An owner of the organization<br/>opens it and creates the app"]
  owner --> choose["They choose which<br/>repositories it may use"]
  choose --> who["You press Continue at GitHub<br/>and show who you are"]
  who --> works["You choose from the repositories<br/>that you can read yourself"]
```

- **The link works once, for one hour.** A new one ends the one before. It shows the names of the bot and the organization, and nothing else about you or the swarm.
- **You have to be a member** of the organization. GitHub doesn't let others show who they are with its app.
- **The app stays theirs.** They can change its repositories at GitHub, or end it at any time.

### Let it merge

With **Merge too**, someone in the thread can write "merge it". The bot then asks the thread, and merges only once someone presses **Merge**.

```mermaid
flowchart TD
  asks["Someone in the thread asks<br/>the agent to merge"] --> may{"Is Merge too chosen, and is it<br/>the thread's own pull request?"}
  may -->|"no"| refused["The agent hears why not"]
  may -->|"yes"| question["The thread shows the pull request<br/>and its last commit, with two buttons"]
  question -->|"Don't merge"| not["Nothing is merged"]
  question -->|"You press Merge, or<br/>someone whom you let"| same{"Is that still<br/>the last commit?"}
  same -->|"no"| again["Nothing is merged.<br/>Someone has to ask again"]
  same -->|"yes"| rules{"May you merge there, and do<br/>GitHub's rules allow it?"}
  rules -->|"no"| why["Nothing is merged,<br/>and the thread hears why"]
  rules -->|"yes"| merged["Merged"]
```

- **Only you can press Merge,** until you press **Change** next to a person or a channel and turn on **Merge**. They can then do it also without access at GitHub.
  The message says who it was.
- **It asks before each merge,** also with **Never ask** under **Commands**, and also if someone just wrote "merge it". So what an agent reads can't trick it into a merge.
- **A yes counts for one commit.** If something is pushed after the question, someone has to ask for the merge again.
- **Have GitHub look too.** Protect the branch there, so that someone has to look at the code: require a review, choose "Dismiss stale pull request approvals when new commits are pushed",
  and don't let the bot's app bypass that. Passing checks are good to require too, but alone they don't stop a tricked agent, because it can
  change the tests. Without any rule, GitHub also merges while checks run or after they failed.
- **Private repositories on GitHub's free plans can't have such rules.** There, whoever presses **Merge** is the only one who looks.
- It only merges into the repository's main branch, in the first of these ways that the repository and its rulesets allow: squash, a merge commit, or rebase. With squash, the main branch only gets the title that the
  question showed. The other two keep the messages of all commits, which an agent wrote and which can close issues, so the question says that then. If you turned off squash, and an older branch
  protection requires a linear history, turn off merge commits in the repository's settings too.
- It can't use a merge queue.
- The agent doesn't hear what someone pressed. Write in the thread if it should go on.
- If GitHub refuses after the draft has ended, the pull request stays open for review.

## Limit what it uses

Everyone who may talk to the bot can give it work, and you pay for it. So enter a number under **Daily limit**. For a channel, you can also enter one
of its own: press **Change** next to it.

```mermaid
flowchart TD
  works["Agents of the bot work"] --> count["The server counts their tokens<br/>after each answer of the AI"]
  count --> most{"How much of the<br/>limit is used?"}
  most -->|"less than 75%"| works
  most -->|"75%, and again at 90%"| warn["The thread used last<br/>hears it once"]
  warn --> works
  most -->|"all"| stops["The agents stop,<br/>and their threads say why"]
  stops --> next["The next day, someone<br/>writes to the bot again"]
  next --> works
```

- **All tokens count,** also those that the AI service reads from its cache, and those of titles and summaries. The page [**Usage**](people.md#see-what-is-used) adds them up in the same way.
- **It can go over.** The AI service only says after an answer what that used, and several agents can be at it at once. It never says what an answer used that
  ended early, such as when someone presses **Stop**, so those don't count. So set a limit at your AI service too.
- **A day** begins at midnight in the time zone of your server.

## Files and pictures

Whoever attaches a log, a table or a screenshot to a message gives it to the agent too. It lands in the thread's sandbox, like the
[files of a prompt](sessions.md). When the agent joins a thread later, it also gets the files from before.

One message brings up to 10 files with 20 MB together, the newest first. The agent hears which ones it didn't get, and why. Files that only link to
somewhere else, such as Google Drive, stay there.

## What is different in Discord

![Riley's bot in Discord, with Alex, a channel and a role who may talk to it](../pictures/bot-discord.png)

- **One server.** Each bot works in one server. If its app is in several, the page asks you to remove it from the others.
- **Threads.** If someone mentions the bot in a channel, it starts a thread from that message. In a thread or a forum post that is there already, it answers right there. In a locked thread, it can't write.
  Voice and media channels don't work.
- **Direct messages** have no threads, so everything there is one conversation. To start another one, send only the word `new`. If the bot is still working then, it stops. The files of the conversation before are
  deleted, and [you can't open its session](#follow-its-work-from-opencode) any more either. Its first answer tells you about the word `new`, and that the files go then. Have it push or show what you still need.
- **Long answers** come in up to 5 messages. If one is longer, the thread gets its beginning, and all of it as the file `answer.md`. The same goes for a long text that you write from OpenCode or your browser.
- **Nobody is called** by what an agent writes, also not with `@everyone` or the name of a role. Only the bot's own questions call those who may answer.
- **If you press a button and Discord says that it failed,** nothing happened. Press it again.

```mermaid
flowchart TD
  works["The bot works for someone,<br/>because of a role or a channel"] --> look{"Each minute: may<br/>they still do that?"}
  look -->|"yes"| works
  look -->|"no"| stops["It stops, and the<br/>thread hears why"]
  look -->|"Discord doesn't say"| long{"For 10 minutes<br/>already?"}
  long -->|"no"| works
  long -->|"yes"| unknown["It stops, and the thread hears<br/>that it couldn't find out"]
```

**Your server gets every message in the channels that the bot can see.** Discord doesn't send only those for the bot. The server only keeps what someone writes to the bot or in a thread that it works in, and drops
the rest at once. To leave a channel out, open its settings in Discord, choose the bot's role under **Permissions**, and turn off **View Channel**. For a whole category, do the same there.

**What it can't do:**

- **Whoever loses a role** can't send the bot anything or press anything from then on. But what it already does for them goes on for up to a minute. Discord would only tell us sooner if it also told us
  of every change to every member of your server, and we don't want to know that.
- **For the same reason,** the page only shows which roles can read a channel and how many people have each, but not who they are. It counts people whom the channel lets in by name.
- **After an outage,** the bot reads what people wrote meanwhile, up to about two days back. In a server where people write a lot, that can take some minutes, and new messages wait until then. It can't find two things: the very first direct message that someone ever sent it, and a mention in someone
  else's thread that was archived before the bot was back. Then write again.
- **Someone in a timeout** can't use the bot, and what goes on because of their role or a channel stops within a minute. If you added them by name, it goes on until they or you stop it.
- **An answer can come twice,** if Discord takes some minutes to tell the server that it posted it. That is rare.

## What it takes from your machine

- **Its sandboxes count toward your own limits** on the machine, like the ones of your other agents. If there is no room, a thread waits for its turn.
- **A bot that works takes about 1 GB of memory** on the host for its agents, besides its sandboxes. After 15 minutes without work, it takes none.
- **A sandbox that nobody uses** [goes to sleep](sessions.md#when-a-sandbox-goes-to-sleep) after 30 minutes, or what your administrator chose, and the next message wakes it up. Your own prompts never have it sleep
  sooner, and its messages never have one of yours sleep. After 7 days without use, it is deleted with its files.
  The bot says so in the thread a day before. If someone writes there later, a new agent reads the thread and starts again. After 90 more days, that needs another mention.
- You can have up to 20 bots.

If you lose access to the machine, or an administrator doesn't let you have bots any more, your bots stop at once. They stay on the page, with everything that you chose.

## If it doesn't answer

| What you see | What to do |
| --- | --- |
| Nothing at all | Look at the bot's page. If it can't connect, it says why. Check that the bot is in the channel, or in Discord, that its role can see it |
| "First, send me the code from my page here." | Do step 2 above |
| "I only work for people whom my owner added." | Add the person, the channel or the role |
| "whoever asked me doesn't have the role for it any more, or can't write right now" | Someone took the role away in Discord, or put the person in a timeout. Give the role back, or add the person by name |
| "I couldn't find out for a while whether whoever asked me may still do that." | Discord didn't answer for 10 minutes. Write again later |
| "My owner can see why on my page." | Open the bot's page, which has the reason |
| "Waiting until someone answers below." | Someone who may has to press a button under the question in the thread |
| "used up all tokens for today" | Wait until tomorrow, or enter a higher number under **Daily limit** or for the channel |
| "I'm turned off." | An administrator stopped the bot, or doesn't let you have bots any more. Ask one |
| "at GitHub they can't change this repository" | You may not write there yourself. Ask whoever owns the repository |
| "couldn't find out whether the bot's owner may do that" | GitHub didn't answer. Try again later |
| "GitHub doesn't let the bot into this repository" | Press **Change its access at GitHub** and add it there |
| The agent says that Slack didn't give it a file | In Slack's settings of the app, look whether it has the scope `files:read`, and install it again |

If the page says that Slack or Discord doesn't accept a token, press **Change tokens** or **Change token**. Answers from before then still come. In Discord, the bot asks nothing any more until you
enter a token, also if it is the same one. Discord could otherwise block your whole server's address.

If the page says **Look at this in Discord**, the bot works, but you should still change something there, such as turn off **Public Bot**. The note goes away by itself after a minute or so.

If something is missing later, such as an AI connection that you disconnected, the page shows it at the top. Everything else stays below, so you can still take
people away.

If the bot's machine is offline, a message waits about a minute for it, such as while the swarm is updated. After that, the thread hears that the bot can't begin.

After an outage of the server, Slack may not send again what people wrote meanwhile. They can just write again. In Discord, the bot [reads most of it](#what-is-different-in-discord) by itself.

If the swarm [loses its encryption key](backups.md#if-you-lose-the-encryption-key), enter its tokens again at the top of the bot's page, and then add its AI connection again. Under **GitHub**, press
**Disconnect** and connect it again, with a new app.

After a [restore](backups.md), bots stay away until an administrator opens the server. Everything that you chose is then as it was when the backup was made. If you
took someone away since, they are back, and can give the bot work as soon as the server opens. Only administrators can sign in before that. So if it matters, ask one to press
**Stop** at your bot first, under **People** > **All bots**. Then look at **Who may talk to it**, and at the repositories under **GitHub**, before they let it work again.

To delete a bot, press **Delete** on its page. That deletes its sandboxes, keys and tokens in the swarm. What it wrote stays, and so does
the app, until you delete it in Slack or Discord. Its app at GitHub stays too.
