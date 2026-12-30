# Usage limits the bot in Slack

Everyone in a channel can give the bot work, and one administrator pays for it. So each channel can have a limit of tokens for a day.
The whole design is in [its own document](../research/slack-bot.md).

**The limit goes by what the server counts anyway.** [ADR 0028](0028-count-usage-from-opencodes-log.md) lets nothing be limited by that, because a person controls
their own daemon and could say anything. Nobody can sign in as the bot, and its daemon runs outside of the sandboxes. Only whoever runs its host could change its
numbers, and they control its agents anyway.

**It counts after each answer, so it can go over.** Services only say then what an answer used. An agent ends its answer, and then the server stops it. Asking for less in
each request would need a guess for every model.

**Tokens, not money.** Shared models cost nothing for each token but use the hardware, and not every price is known. All tokens count, as on the page Usage. What comes
from a cache is cheaper, but leaving it out would make the number harder to understand.

**What a deleted session used still counts.** Its numbers move to the bot's totals without anything that points to it, so `slack_spent` keeps them for the channel first,
for 7 days. The channel's ID says nothing about a session.

**Warnings are noted before they are posted.** If Slack is away right then, a channel misses one. Otherwise, it could hear the same one every few seconds.

**A channel has all of its own settings or none.** With some of each, an administrator would have to work out which ones count. The model is
the exception, because it decides what an agent can do and not who may do what. The machine isn't, because another one would need a new sandbox.

**Slack's address for a file has to be at `files.slack.com`.** It comes with the message, and the bot's token goes there.

## What we didn't do

- **A limit for each person.** Several people often write in one thread, so it isn't clear whose tokens those are.
- **A limit for a month.** The AI services have those.
