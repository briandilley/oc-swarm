# Usage limits bots

Whoever may talk to a [bot](0079-a-bot-belongs-to-a-person.md) can give it work, and its owner pays for it. So a bot can have a limit of tokens for a day, and so can each channel.
The whole design is in [its own document](../research/slack-bot.md).

**The limit goes by what the server counts anyway.** [ADR 0028](0028-count-usage-from-opencodes-log.md) lets nothing be limited by that, because a person controls
their own daemon and could say anything. Nobody can sign in as a bot, and its daemon runs outside of the sandboxes. Only whoever runs its host could change its
numbers, and they control its agents anyway.

**It counts after each answer, so it can go over.** Services only say then what an answer used. The agent that
crosses the limit ends that answer. Then the server stops all agents that the limit is for, also in the middle of theirs. What an answer used that ended early is never known, so
it doesn't count, and people who keep pressing **Stop** can go further over. Asking for less in
each request would need a guess for every model.

**Tokens, not money.** Shared models cost nothing for each token but use the hardware, and not every price is known. All tokens count, as on the page Usage. What comes
from a cache is cheaper, but leaving it out would make the number harder to understand.

**What a deleted session used still counts.** Its numbers move to the bot's totals without anything that points to it, so `bot_spent` keeps them for the channel first,
for 7 days. The channel's ID says nothing about a session. What a daemon only reports after the deletion is missing there.

**Warnings are noted before they are posted.** If the service is away right then, a channel misses one. Otherwise, it could hear the same one every few seconds.

**A channel has only a limit of its own, and nothing else.** Everything else counts for the whole bot. Whoever wants another model or other instructions for a channel makes another bot, which is easier to understand than settings that
count in some places.

**Slack's address for a file has to be at `files.slack.com`.** It comes with the message, and the bot's token goes there.

**A file that Slack doesn't give is left out,** and the agent hears that. Otherwise, one file would hold up its thread. The first one without an answer is tried twice. After
three of them, the server doesn't ask for the others of that message, so a thread waits about a minute at most for files that never begin to arrive.

## What we didn't do

- **A limit for each person.** Several people often write in one thread, so it isn't clear whose tokens those are.
- **A limit for a month.** The AI services have those.
