# Bots in Discord share everything but the connection

A [bot](0079-a-bot-belongs-to-a-person.md) can be in Slack or in Discord. Everything behind `service.rs` is the same for both: who may talk to it, questions, merges, limits, sandboxes.
`discord.rs` and `discord/` only know how Discord works.

**The server opens the connection, as with Slack.** Discord's other way, a web address that it calls, would need a server that everyone on the internet can reach. So the page doesn't connect a bot
whose app has such an address, because no button would arrive.

**A place is noted only after everything up to it is saved.** Discord numbers what it sends, and sends the rest again if a connection ends. `bots.got_to` has the session, the number, and when the last
saved message was written. Everything goes through one queue in its order, except for clicks and signs of life, which can't wait. If the session is over, the server reads what was written since in the
channels, before anything newer is handled. It reads all of it, up to two days back, however much people wrote, because a mention that is left out would be lost without anyone knowing. If that fails halfway, it goes
on where it was. The signs of life only confirm what is saved, because Discord doesn't say whether it keeps the rest. If more than 32 MB wait to be saved, the server ends the connection, and Discord sends them later. What arrives twice is dropped by its ID. A restore empties the place, or the bot would answer everything since the backup again.

**A refused token ends everything at once.** Discord blocks an address that asks 10,000 times in 10 minutes for what it refuses, and all bots of a swarm share one. So nothing more is asked with a token after the first
refusal, until its owner enters one again. A bot waits after 500 refusals, and all bots together at 2,000, so one alone can't stop the others. New sessions wait longer and longer, because Discord resets a token after 1,000 in a day.

**The bot only asks for one privileged intent, to read messages.** With a second one, Discord would tell the server of each change to a member. We would know at once who loses a role, and could list who
reads a channel. But then the server gets news about everyone in there, also those who never use the bot. Instead:

- Each message and each click asks for that person's roles anew.
- For work that goes on because of a role, or of a channel, the server asks again each minute. If Discord doesn't say it for 10 minutes, the work stops, and the thread hears why. Not knowing for longer would mean that
  someone who was thrown out keeps the bot working.
- Each bot is looked at by itself, so one that Discord answers slowly doesn't hold up the others.
- Someone in a timeout counts as someone without roles.
- The page names the roles that can read a channel and how many have each. The server works that out itself from the roles and the channel's own rules.

**A bot works in one server.** Roles and channels belong to one, and the page shows one. Someone who adds a public bot to their own server doesn't change anything. If that stopped the bot, any stranger could do it.

**A direct message is one conversation,** because Discord has no threads there. A message that is only the word `new` starts another one. The bot says so once in each, because nobody would find it otherwise. It also says there that the files go then, because in a thread people hear that a day before. Another word than that
exact one would sometimes be meant for the agent. The files of the one before are deleted then, because nobody can write there any more. That goes for the bot's owner too, who could otherwise do it from OpenCode: the answer would come in the middle of the next conversation.

**The server gets every message in the channels that the bot can see.** Discord can't send only some, and the bot needs those in its threads without a mention. The server drops what isn't for the bot. The page and the guide
say so, and how to leave a channel out.

**A click counts only if Discord took our answer to it.** That has to come within three seconds. Otherwise Discord tells the person that it failed, and they don't expect anything to happen any more.

**Every message says whom it calls.** For what an agent writes, that is nobody. Discord decides this from the message itself, so we don't have to find each way to write a name.

**What an agent writes is made plain first.** Discord ends a block of code at any three backticks, also in the middle of a line, unlike Markdown elsewhere. So a command could end its block, and a link could hide where it leads.
The server breaks up such signs, and writes each block so that Discord sees it as we do.

**Files are saved by their message, not by their address.** Discord's addresses for files end after a while. The server asks for the message again and gets a new one. It fetches the file without the token.

## What stays open

- **Two kinds of messages can get lost** if a session is over: someone's very first direct message, and a mention in someone else's thread that was archived before the bot came back. Discord lists neither.
- **A message can come twice** if Discord takes longer to say that it posted it than it remembers our key. It only says "the past few minutes".
