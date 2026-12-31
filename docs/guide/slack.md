# A bot in Slack

Someone mentions the bot in a Slack channel, and an agent in the swarm answers in the thread:

> **Riley:** @swarm which of these three CSV libraries for Python still get updates?
>
> **swarm:** Working… 2 steps so far. `Stop`

When the agent is done, its answer comes as a new message in the thread, with the name of the model. A reply in the thread goes to the
same agent, without another mention.

People who use the bot need no account in the swarm and no VPN, only Slack. An administrator sets it up once.

It can answer questions and write small scripts. If an administrator [connects GitHub](#let-it-work-on-code), it can also work on your code and open
pull requests.

## What happens with a message

```mermaid
flowchart TD
  riley["Riley mentions the bot in a channel"] --> slack["Slack"]
  slack -->|"through a connection that<br/>the server opened"| save["The server saves the message"]
  save --> on{"Is the bot on in this channel,<br/>without guests or<br/>other workspaces?"}
  on -->|"no"| why["The thread says why not"]
  on -->|"yes"| known{"Does this thread<br/>have a session?"}
  known -->|"no"| new["A new session, with a new sandbox.<br/>The agent reads the thread"]
  known -->|"yes"| next["The message is the<br/>next prompt of that session"]
  new --> agent["The agent works on your host"]
  next --> agent
  agent -->|"how far it is"| state["One message in the thread,<br/>with a Stop button"]
  agent -->|"its answer"| answer["A new message in the thread"]
```

The server connects to Slack, and Slack never connects to the server. So your server can stay in a private network, without an open
port. It only has to reach `slack.com` and its subdomains, such as `files.slack.com`.

## Set it up

![The page Slack bot, with a machine, a model and a channel](../pictures/slack-bot.png)

You need to be an administrator of the swarm, and to be allowed to add apps to your Slack workspace.

```mermaid
flowchart TD
  app["1. Create the app in Slack<br/>from the text on the page"] --> tokens["2. Enter its two tokens"]
  tokens --> machine["3. Choose a machine<br/>that uses the proxy"]
  machine --> model["4. Give the bot a model:<br/>an API key or a shared model"]
  model --> invite["5. Invite the bot<br/>to a channel in Slack"]
  invite --> on["6. Turn the channel on"]
  on --> limit["7. Choose a daily limit"]
  limit --> ask["Mention the bot there"]
```

1. Open **Slack bot** on the web page. Follow the steps under **Create the app in Slack**. You copy a text there that tells Slack what the
   app needs, and Slack gives you two tokens.
2. Enter them under **Connect it here** and press **Connect**. The page then says **Connected**.
3. Under **Machine**, choose where its sandboxes run. The machine has to
   [connect through the proxy](hosts.md), because people in Slack may be nobody in your network. One that runs sandboxes directly on the
   host doesn't work either. A machine only for the bot is best, and then you decide which sites its agents reach.
4. Under **Model**, press **Add connection** and enter an API key for the bot. Or share a [model of your own](shared-models.md) with
   **Slack bot**, or with everyone. Then choose the connection and the model, and press **Save model**. Nobody's personal keys or plans
   are used, and a Claude or ChatGPT plan can't be, because it belongs to one person.
5. In Slack, write `/invite @swarm` in a channel.
6. Under **Channels**, press **Look again** and turn the channel on.
7. Under **Daily limit**, enter how many [tokens](#limit-what-a-channel-uses) each channel can use in a day.

## Who can do what

- **Everyone in the channel** can give the bot work, write to its agents and press **Stop**. The message then says who stopped it. To
  have it work only for some of them, choose **Certain people** under **People**. The others can still read along. A new agent also reads what
  they wrote in its thread before, and hears that they can't give it work.
- **Channels with guests, or shared with another workspace,** can't be turned on. If a guest joins later, the bot stops its work there and
  says why. Direct messages to the bot don't do anything.
- **Agents run commands without asking,** unless you [choose something else](#have-it-ask-before-commands). What holds them back is their sandbox,
  a new one for each thread, and the sites that the machine may reach. If someone tricks an agent, it can still send what it knows to one of
  those sites.
- **In containers, agents can install system packages** if [the machine allows that](hosts.md#let-agents-install-system-packages). They are told
  [the same as other agents](hosts.md#what-agents-are-told) about their machine, so an administrator's own text counts for them too.
- **Only the thread is read,** not the rest of the channel. It goes to the AI service that you chose. The agent also gets [files and pictures](#files-and-pictures) from the thread.
- **Sessions of the bot** show on nobody's page, also not for administrators. **Usage of everyone** counts its tokens as "Slack bot".
- **Everyone in a channel can read all of its repositories** through the bot, also without access at GitHub.
- Changes on the page show in the [audit log](people.md).

## Files and pictures

Whoever attaches a log, a table or a screenshot to a message gives it to the agent too. It lands in the thread's sandbox, like the
[files of a prompt](sessions.md). When the agent joins a thread later, it also gets the files from before.

One message brings up to 10 files with 20 MB together, the newest first. The agent hears which ones it didn't get, and why. Files that only link to
somewhere else, such as Google Drive, stay there.

## Let it work on code

The bot has an app of its own at GitHub. Nobody's own [Git connection](sessions.md#private-repositories-at-github) is used.

1. Under **GitHub**, choose whether the repositories are in an organization that you own or in your own account, and press **Connect GitHub**.
2. GitHub asks you to create the app, and then which repositories it may use. After that, you are back on the page.
3. Under **Channels**, press **Choose repositories** below a channel that is on. You can search, or take all with **Select all**. That selects those that are
   there now. Ones that you create later have to be added, so that nobody opens them to a channel by accident.

Then someone can write "@swarm the total in the shop is wrong, please fix it". The agent finds the repository by its name, reads its `AGENTS.md`, and works on
a branch of its own. When it is done, the thread has a link to the pull request.

```mermaid
flowchart TD
  sandbox["git in the thread's sandbox,<br/>without a login"] -->|"fetches or pushes"| server["Your server"]
  server --> mine{"Is the repository chosen<br/>for this channel?"}
  mine -->|"no"| refused["Refused, with the reason"]
  mine -->|"yes"| push{"Is it a push?"}
  push -->|"no"| github["GitHub"]
  push -->|"yes"| branch{"Only to the<br/>thread's own branch?"}
  branch -->|"no"| refused
  branch -->|"yes, with a login that<br/>only the server has"| github
  agent["The agent asks for<br/>a pull request"] --> server
```

Under **What agents may do**, you choose between:

| | |
| --- | --- |
| **Merge too** | The same as below, and agents can also ask the thread to [merge](#let-it-merge) their own pull request |
| **Open pull requests** | Each thread can push one branch of its own in each repository, such as `swarm/fix-the-total-3f2a1c`. It can't push to others, delete any, add tags or merge. The bot starts out like this |
| **Only read** | Agents can look at the code, and change only their copy |

A change counts at once, also for threads that are at work. Only a push that is already on its way to GitHub still gets there. If GitHub is just merging something, saving waits until that is over, for a few
seconds.

- **Pull requests** come from the app and begin as drafts, with a link to the thread. In a public repository they only say that they came from Slack, because the link has the name of your workspace. On GitHub's free plans, private repositories have no drafts, so there they are
  ordinary ones. If someone writes in the thread again, the agent goes on with the same branch and pull request, also after its sandbox was deleted.
  What it didn't push is gone then.
- **A pushed branch can start GitHub Actions,** with what your workflows are allowed to do. The app can't change the workflows themselves, but one that runs `npm test`
  runs the agent's code. So protect secrets there as from anyone who can push.
- **Choose a machine that doesn't allow `github.com`** or other Git hosts. The bot's `git` doesn't need them, and a tricked agent could otherwise send code
  there with a login that somebody else gave it.
- **Don't mix private and public repositories** in a channel. Private code could end up in a public pull request. The page warns about that.
- `gh` doesn't work in the bot's sandboxes, because it needs a login. Files in Git LFS stay as small text files that only point to them.
- **Change its access at GitHub** leads to the app's own page there. For repositories of another organization, you would need another app, and a swarm's bot has one.

To end all of that, press **Disconnect GitHub**, and then follow the link to delete the app at GitHub too.

### Let it merge

With **Merge too**, someone in the thread can write "merge it". The bot then asks the thread, and merges only once someone presses **Merge**. It starts out off.

```mermaid
flowchart TD
  asks["Someone in the thread asks<br/>the agent to merge"] --> may{"Is Merge too chosen, and is it<br/>the thread's own pull request?"}
  may -->|"no"| refused["The agent hears why not"]
  may -->|"yes"| question["The thread shows the pull request<br/>and its last commit, with two buttons"]
  question -->|"Don't merge"| not["Nothing is merged"]
  question -->|"Merge"| same{"Is that still<br/>the last commit?"}
  same -->|"no"| again["Nothing is merged.<br/>Someone has to ask again"]
  same -->|"yes"| rules{"Do GitHub's rules for<br/>the branch allow it?"}
  rules -->|"no"| why["Nothing is merged,<br/>and the thread hears why"]
  rules -->|"yes"| merged["Merged"]
```

- **It asks before each merge,** also with **Never ask** under **Commands**, and also if someone just wrote "merge it". So what an agent reads can't trick it into a merge.
- **A yes counts for one commit.** If something is pushed after the question, someone has to ask for the merge again.
- **Whoever can allow commands can also press Merge,** also without access at GitHub. That is everyone in the channel, unless you choose **Certain people** for
  **Allow commands and merges, if it asks** under **People**. The message then says who it was.
- **Have GitHub look too.** Protect the branch there, so that someone has to look at the code: require a review, choose "Dismiss stale pull request approvals when new commits are pushed",
  and don't let the bot's app bypass that. Passing checks are good to require too, but alone they don't stop a tricked agent, because it can
  change the tests. Without any rule, GitHub also merges while checks run or after they failed.
- **Private repositories on GitHub's free plans can't have such rules.** There, whoever presses **Merge** is the only one who looks.
- It only merges into the repository's main branch, in the first of these ways that the repository and its rulesets allow: a merge commit, squash, or rebase. If an older branch protection
  requires a linear history, turn off merge commits in the repository's settings.
- It can't use a merge queue.
- The agent doesn't hear what someone pressed. Write in the thread if it should go on.
- If GitHub refuses after the draft has ended, the pull request stays open for review.

To allow it in one channel only, choose it in that [channel's own settings](#give-a-channel-its-own-settings).

## Have it ask before commands

A command is what an agent types into its terminal, such as `npm install`. Under **Commands** you choose what the bot does before it runs one:

| | |
| --- | --- |
| **Never ask** | Agents run any command in their sandbox. The bot starts out like this |
| **Ask outside a list** | Commands on your list run at once, and the thread is asked about others |
| **Always ask** | The thread is asked about each command |

```mermaid
flowchart TD
  wants["The agent wants to run a command"] --> free{"Does it need someone?"}
  free -->|"no"| runs["It runs"]
  free -->|"yes"| asks["The thread shows the whole command,<br/>with three buttons"]
  asks -->|"Allow once"| runs
  asks -->|"Allow for this thread"| similar["It runs, and later ones<br/>like it don't ask"]
  asks -->|"Refuse, or nobody<br/>answers for a day"| without["The agent hears that,<br/>and goes on without it"]
```

The first click counts, and the message then says whose it was. Everyone in the channel can answer, unless you choose **Certain people** for
**Allow commands and merges, if it asks** under **People**. The question then mentions the first five of them.
Whoever answers has to be in the channel.

- **On the list,** enter how commands begin, one on each line. `npm test` also covers `npm test -- --watch`, but not `npm test; ls`, because that is
  more than one command. The list saves clicks, but doesn't protect: `npm test` runs whatever the files say.
- **"Allow for this thread"** counts until the thread gets a new sandbox, also if you choose **Always ask** later. The question shows what else it covers.
- **A command that is too long** to show in Slack is refused, because nobody could check it. The agent is told to put it into a file.

A thread that waits for an answer counts as at work, so it holds one of the bot's 5 places until then.

## Limit what a channel uses

Everyone in a channel can give the bot work, and you pay for it. So enter a number under **Daily limit**. It counts for each channel by itself, and at first there is none.

```mermaid
flowchart TD
  works["Agents work in a channel"] --> count["The server counts their tokens<br/>after each answer of the AI"]
  count --> most{"How much of the<br/>limit is used?"}
  most -->|"less than 75%"| works
  most -->|"75%, and again at 90%"| warn["The channel hears it once,<br/>in the thread used last"]
  warn --> works
  most -->|"all"| stops["All agents of the channel stop,<br/>and their threads say why"]
  stops --> next["The next day, someone mentions<br/>the bot there again"]
  next --> works
```

- **All tokens count,** also those that the AI service reads from its cache, and those of titles and summaries. The [page **Usage**](people.md) adds them up in the same way.
- **It can go over.** The AI service only says after an answer what that used, and several agents can be at it at once. It never says what an answer used that
  ended early, such as when someone presses **Stop**, so those don't count. So set a limit at your AI service too.
- **A day** begins at midnight in the time zone of your server.
- Deleting a thread's sandbox gives nothing back. Another limit counts at once.

Below each channel that is on, the page shows what it used on the last day that is over everywhere in the world. Today's number would tell
administrators when people work, so only the channel itself hears that its limit is nearly used up.

## Give a channel its own settings

Press **Settings** below a channel:

- **Another model** counts only there, for example a cheaper one for a channel with simple questions. If you disconnect its AI connection, the bot doesn't work there until
  you choose again. It never takes the bot's model by itself, because that could be at a service that this channel shouldn't use.
- **Its own settings** are its own limit, people, commands and what agents may do at GitHub. They begin as what counts now. From then on, the bot's
  don't count there any more, also when you change them. Turn it off again, and the bot's count at once.

A channel that you turn off keeps both for later. The machine is the same for all channels.

## Limits

- The bot starts with room for 50 threads with a sandbox on its machine, and 5 at work at once. More wait for their turn. You can change that on the machine's page
  under **Hosts**, like for any person.
- A sandbox that nobody uses [goes to sleep](sessions.md), and the next message wakes it up. After 7 days without use, it is deleted with its files.
  The bot says so in the thread a day before. If someone writes there later, a new agent
  reads the thread and starts again. After 90 more days, that needs another mention.
- Tokens have no limit until you [enter one](#limit-what-a-channel-uses).
- A swarm has one bot, for one workspace.

## If it doesn't answer

| What you see | What to do |
| --- | --- |
| Nothing at all | Look whether **Slack bot** says **Connected**. If not, it says why. Check that the bot is in the channel |
| "I'm not turned on in this channel" | Turn the channel on, see step 6 |
| "I'm not set up yet" | Choose a machine and a model |
| "I can't use my machine" | The machine's network or sandboxes were changed. Change them back, or choose another one |
| "Waiting until someone answers below" | Someone has to press a button under the question in the thread |
| "This channel has used its tokens for today" | Wait until tomorrow, or enter a higher number under **Daily limit** or in the channel's **Settings** |
| The agent says that Slack didn't give it a file | In Slack's settings of the app, look whether it has the scope `files:read`, and install it again |
| "I only work for people whom an administrator chose" | Add them under **People** |
| The agent says that a channel has no repositories | Press **Choose repositories** below that channel |
| "GitHub doesn't let the bot into this repository" | Press **Change its access at GitHub** and add it there |
| "Waiting" with a reason | It goes on by itself, for example once another thread is done |
| "I can't begin with this" with a reason | Write again once that is over, for example when the host is online |

If the page says that Slack doesn't accept the bot token, press **Change tokens**. Answers from before then still come.

After an outage of the server, Slack may not send again what people wrote meanwhile. They can just write again.

If you [lose the encryption key](backups.md#if-you-lose-the-encryption-key), press **Change tokens** and enter both again. Then press **Disconnect GitHub** and connect it
again, because the key of its app is lost too.

After a [restore](backups.md), the bot stays away until you open the server. Until then, you can turn off channels that shouldn't be on any more, and
choose again under **Commands** whether it asks and under **GitHub** what agents may do. Repositories that you took from a channel since are back too. Take them away again with **Choose repositories**, which works before you open the server. So does **Disconnect GitHub**. The same goes for **Daily limit**
and the **Settings** of each channel. Look at **People** too. If someone is back there who was taken off since, turn off the channels first, and change that after you open the server.

To remove the bot, press **Remove**. That deletes its sandboxes, keys and tokens in the swarm. What it wrote in Slack stays, and so does
the app, until you delete it there.
