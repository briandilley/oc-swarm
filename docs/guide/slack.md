# A bot in Slack

Someone mentions the bot in a Slack channel, and an agent in the swarm answers in the thread:

> **Riley:** @swarm which of these three CSV libraries for Python still get updates?
>
> **swarm:** Working… 2 steps so far. `Stop`

When the agent is done, its answer comes as a new message in the thread, with the name of the model. A reply in the thread goes to the
same agent, without another mention.

People who use the bot need no account in the swarm and no VPN, only Slack. An administrator sets it up once.

**The bot can't open repositories yet,** so it is for questions, research and small scripts. Working on code with it, and pull requests,
[come later](../research/slack-bot.md).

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
port. It only has to reach `slack.com`.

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
  on --> ask["Mention the bot there"]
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
- **Only the thread is read,** not the rest of the channel. It goes to the AI service that you chose. Files in Slack aren't read yet,
  and the agent hears that there was one.
- **Sessions of the bot** show on nobody's page, also not for administrators. **Usage of everyone** counts its tokens as "Slack bot".
- Changes on the page show in the [audit log](people.md).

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
**Allow commands, if it asks** under **People**. The question then mentions the first five of them.
Whoever answers has to be in the channel.

- **On the list,** enter how commands begin, one on each line. `npm test` also covers `npm test -- --watch`, but not `npm test; ls`, because that is
  more than one command. The list saves clicks, but doesn't protect: `npm test` runs whatever the files say.
- **"Allow for this thread"** counts until the thread gets a new sandbox, also if you choose **Always ask** later. The question shows what else it covers.
- **A command that is too long** to show in Slack is refused, because nobody could check it. The agent is told to put it into a file.

A thread that waits for an answer counts as at work, so it holds one of the bot's 5 places until then.

## Limits

- The bot starts with room for 50 threads with a sandbox on its machine, and 5 at work at once. More wait for their turn. You can change that on the machine's page
  under **Hosts**, like for any person.
- A sandbox that nobody uses [goes to sleep](sessions.md), and the next message wakes it up. After 7 days without use, it is deleted with its files.
  The bot says so in the thread a day before. If someone writes there later, a new agent
  reads the thread and starts again. After 90 more days, that needs another mention.
- There is no limit for tokens yet. Set one at your AI service.
- A swarm has one bot, for one workspace.

## If it doesn't answer

| What you see | What to do |
| --- | --- |
| Nothing at all | Look whether **Slack bot** says **Connected**. If not, it says why. Check that the bot is in the channel |
| "I'm not turned on in this channel" | Turn the channel on, see step 6 |
| "I'm not set up yet" | Choose a machine and a model |
| "I can't use my machine" | The machine's network or sandboxes were changed. Change them back, or choose another one |
| "Waiting until someone answers below" | Someone has to press a button under the question in the thread |
| "I only work for people whom an administrator chose" | Add them under **People** |
| "Waiting" with a reason | It goes on by itself, for example once another thread is done |
| "I can't begin with this" with a reason | Write again once that is over, for example when the host is online |

If the page says that Slack doesn't accept the bot token, press **Change tokens**. Answers from before then still come.

After an outage of the server, Slack may not send again what people wrote meanwhile. They can just write again.

If you [lose the encryption key](backups.md#if-you-lose-the-encryption-key), press **Change tokens** and enter both again.

After a [restore](backups.md), the bot stays away until you open the server. Until then, you can turn off channels that shouldn't be on any more, and
choose again under **Commands** whether it asks. Look at **People** too. If someone is back there who was taken off since, turn off the channels first,
and change that after you open the server.

To remove the bot, press **Remove**. That deletes its sandboxes, keys and tokens in the swarm. What it wrote in Slack stays, and so does
the app, until you delete it there.
