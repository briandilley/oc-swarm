# Bots

You can have a bot in Slack. People mention it in a channel, and one of its agents answers in the thread:

> **Riley:** @Fern which of these three CSV libraries for Python still get updates?
>
> **Fern:** Working… 2 steps so far. `Stop`

When the agent is done, its answer comes as a new message in the thread, with the name of the model. A reply in the thread goes to the
same agent, without another mention.

People who write to a bot need no account in the swarm and no VPN, only Slack. The bot is yours: you choose who may talk to it, where its
sandboxes run and what it answers with, and you pay for its model. You can have several, each with its own job, such as one that knows
your web shop and one that helps with SQL.

## What happens with a message

```mermaid
flowchart TD
  riley["Riley mentions the bot in a channel"] --> slack["Slack"]
  slack -->|"through a connection that<br/>the server opened"| save["The server saves the message"]
  save --> may{"Did the owner add Riley,<br/>or this channel?"}
  may -->|"no"| why["The bot says once that it<br/>only works for people<br/>whom its owner added"]
  may -->|"yes"| known{"Does this thread<br/>have a session?"}
  known -->|"no"| new["A new session, with a new sandbox.<br/>The agent reads the thread"]
  known -->|"yes"| next["The message is the<br/>next prompt of that session"]
  new --> agent["The agent works on your machine"]
  next --> agent
  agent -->|"how far it is"| state["One message in the thread,<br/>with a Stop button"]
  agent -->|"its answer"| answer["A new message in the thread"]
```

The server connects to Slack, and Slack never connects to the server. So your server can stay in a private network, without an open
port. It only has to reach `slack.com` and its subdomains, such as `files.slack.com`.

## Set one up

An administrator first has to [let you have bots](people.md#let-someone-have-bots). Then **Bots** is in the menu of the web page. In Slack, you
have to be allowed to add apps to your workspace. Some workspaces want one of their administrators to approve each.

```mermaid
flowchart TD
  new["Press New bot and<br/>give it a name"] --> app["1. Create its app in Slack,<br/>and enter its two tokens"]
  app --> you["2. Send it a code,<br/>so that it knows you"]
  you --> machine["3. Choose a machine<br/>that uses the proxy"]
  machine --> model["4. Give it a model"]
  model --> works["Write to it in Slack"]
  works --> others["Add people and channels,<br/>and a daily limit"]
```

1. Press **New bot**. Its page then shows one step after the other. Under **Create its app in Slack**, you copy a text that tells Slack what
   the app needs, and Slack gives you two tokens. Enter them under **Connect it**.
2. Under **Your account**, press **Make a code**. Send the code to the bot in a direct message in Slack. The page then asks **Is this you?** and
   shows who sent it. Until you say yes, the bot works for nobody. The code works once, for ten minutes, and never in a channel.
3. Under **Machine**, choose where its sandboxes run. The machine has to [connect through the proxy](hosts.md), because people who
   write to the bot may be nobody in your network. One that runs sandboxes directly on the host doesn't work either.
4. Under **Model**, press **Add connection** and enter an API key for the bot. Then choose the connection and a model, and press
   **Save model**. See [what it can answer with](#what-it-answers-with).

Each bot needs an app of its own in Slack, and a free workspace can have 10 apps.

## Choose who may talk to it

At first, only you can. Under **Who may talk to it**, you add others:

| | Where they can give it work |
| --- | --- |
| **Add person** | In every channel that the bot is in, and in direct messages |
| **Add channel** | Everyone in that channel can, but only there. First invite the bot in Slack, with `/invite @Fern` |

- **Before you add a channel,** the page says who can read along: whether anyone can join it, and whether it has guests or people from
  other workspaces. The bot's answers can have what is in your files, and everyone in the channel sees them.
- **Guests of your workspace, people from others and other bots** can't give it work, wherever they are.
- **Everyone who may talk to it** can also press **Stop**. The message then says who it was. Only you can answer what its agents ask, until you press
  **Change** next to someone and turn on **Allow commands**.
- **Taking someone away counts at once.** What the bot does for them right now stops, also in threads that are open.
- **Only the thread is read,** not the rest of the channel. It goes to the AI service that you chose.

You always hear why the bot can't work on its page. A thread only hears that its owner can see why, so nobody there learns anything about
your swarm.

## What it answers with

- **A key of its own.** It isn't among your own AI connections, so you see what the bot costs. This is the usual way.
- **Shared models,** if whoever shares them turned on [**Also for bots of these people**](shared-models.md#let-bots-use-a-model). Otherwise, the page says which
  ones the bot can't use, and whom to ask. Models from your own model servers need no switch. You only have to be
  among those who may use them.
- **Your own Claude or ChatGPT plan,** but only while nobody else may talk to the bot. Those plans are only for you. You sign in once more on the
  bot's page, and can't add anyone before you choose another connection.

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
- **A command that is too long** to show in Slack is refused, because nobody could check it. The agent is told to put it into a file.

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

## What it takes from your machine

- **Its sandboxes count toward your own limits** on the machine, like the ones of your other agents. If there is no room, a thread waits for its turn.
- **A bot that works takes about 1 GB of memory** on the host for its agents, besides its sandboxes. After 15 minutes without work, it takes none.
- **A sandbox that nobody uses** [goes to sleep](sessions.md), and the next message wakes it up. After 7 days without use, it is deleted with its files.
  The bot says so in the thread a day before. If someone writes there later, a new agent reads the thread and starts again. After 90 more days, that needs another mention.
- You can have up to 20 bots.

If you lose access to the machine, or an administrator doesn't let you have bots any more, your bots stop at once. They stay on the page, with everything that you chose.

## If it doesn't answer

| What you see | What to do |
| --- | --- |
| Nothing at all | Look at the bot's page. If it can't connect, it says why. Check that the bot is in the channel |
| "First, send me the code from my page here." | Do step 2 above |
| "I only work for people whom my owner added." | Add the person or the channel |
| "My owner can see why on my page." | Open the bot's page, which has the reason |
| "Waiting until someone answers below." | Someone who may has to press a button under the question in the thread |
| "used up all tokens for today" | Wait until tomorrow, or enter a higher number under **Daily limit** or for the channel |
| "I'm turned off." | An administrator stopped the bot, or doesn't let you have bots any more. Ask one |
| The agent says that Slack didn't give it a file | In Slack's settings of the app, look whether it has the scope `files:read`, and install it again |

If the page says that Slack doesn't accept a token, press **Change tokens**. Answers from before then still come.

If something is missing later, such as an AI connection that you disconnected, the page shows it at the top. Everything else stays below, so you can still take
people away.

After an outage of the server, Slack may not send again what people wrote meanwhile. They can just write again.

If the swarm [loses its encryption key](backups.md#if-you-lose-the-encryption-key), enter both tokens again at the top of the bot's page, and then add its AI connection again.

After a [restore](backups.md), bots stay away until an administrator opens the server. Everything that you chose is then as it was when the backup was made. If you
took someone away since, they are back, and can give the bot work as soon as the server opens. Only administrators can sign in before that. So if it matters, ask one to press
**Stop** at your bot first, under **People** > **All bots**. Then look at **Who may talk to it** before they let it work again.

To delete a bot, press **Delete** on its page. That deletes its sandboxes, keys and tokens in the swarm. What it wrote in Slack stays, and so does
the app, until you delete it there.
