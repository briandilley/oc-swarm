# Usage limits the bot in Slack

Everyone in a channel can give the bot work, and one administrator pays for it. So each channel can have a limit of tokens for a day.
The whole design is in [its own document](../research/slack-bot.md).

**The limit goes by what the server counts anyway.** [ADR 0028](0028-count-usage-from-opencodes-log.md) lets nothing be limited by that, because a person controls
their own daemon and could say anything. Nobody can sign in as the bot, and its daemon runs outside of the sandboxes. Only whoever runs its host could change its
numbers, and they control its agents anyway.

**It counts after each answer, so it can go over.** Services only say then what an answer used. The agent that
crosses the limit ends that answer. Then the server stops all of the channel's agents, also in the middle of theirs. What an answer used that ended early is never known, so
it doesn't count, and people who keep pressing **Stop** can go further over. Asking for less in
each request would need a guess for every model.

**Tokens, not money.** Shared models cost nothing for each token but use the hardware, and not every price is known. All tokens count, as on the page Usage. What comes
from a cache is cheaper, but leaving it out would make the number harder to understand.

**What a deleted session used still counts.** Its numbers move to the bot's totals without anything that points to it, so `slack_spent` keeps them for the channel first,
for 7 days. The channel's ID says nothing about a session. What a daemon only reports after the deletion is missing there.

**Administrators only see days that are over,** in every time zone, as in ADR 0028. A channel's number for today would grow while its people work. The
limit itself goes by today's number, and only the channel hears about that.

**Warnings are noted before they are posted.** If Slack is away right then, a channel misses one. Otherwise, it could hear the same one every few seconds.

**A channel has all of its own settings or none.** With some of each, an administrator would have to work out which ones count. The model is
the exception, because it decides what an agent can do and not who may do what. The machine isn't, because another one would need a new sandbox.

**They stay when a channel is turned off.** Otherwise, it would come back with the bot's, which may be looser. The same goes for a model whose AI connection is gone: The bot doesn't
work there until someone chooses again. With the bot's model instead, what people write there could go to a service that the channel was kept away from.

**Slack's address for a file has to be at `files.slack.com`.** It comes with the message, and the bot's token goes there.

**A file that Slack doesn't give is left out,** and the agent hears that. Otherwise, one file would hold up its thread. The first one without an answer is tried twice. After
three of them, the server doesn't ask for the others of that message, so a thread waits about a minute at most for files that never begin to arrive.

## What we didn't do

- **A limit for each person.** Several people often write in one thread, so it isn't clear whose tokens those are.
- **A limit for a month.** The AI services have those.
