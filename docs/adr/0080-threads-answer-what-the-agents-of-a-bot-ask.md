# Threads answer what the agents of a bot ask

Agents of a [bot](0079-a-bot-belongs-to-a-person.md) run every command at first. Some owners want someone to
look before that. The whole design is in [its own document](../research/slack-bot.md).

**The owner chooses, and an administrator's rule for the machine counts too.** With **Never ask**, a session of the bot [works without asking](0074-the-server-answers-for-agents-that-work-without-asking.md) like one of a person. With **Always
ask** and **Ask outside a list**, the thread is asked. If an administrator doesn't let agents on that machine work without asking, the thread is asked in any case, also about commands on the list. The daemon
asks about every command as always, and the server decides, so a change counts at once, also for what waits already.

**A list covers one plain command.** It compares how the command begins. With any sign that could make it more than one, such as `;`, `|` or `$`,
the thread is asked. We don't try to understand the shell, because each mistake there would run something that nobody allowed. It is no border
anyway: `npm test` runs what the repository says.

**People see exactly what runs.** The thread shows it as preformatted text of its own, where the service reads no signs, so a command can't end the block and
write something of its own below. Hidden characters show as their number, as on the web page. What is too long to show whole is refused.

**A click answers the agent's question like the owner's on the web page.** Only the first answer counts, whether it comes from a person or from a
changed rule, and it is saved before the agent gets it. The message names a person only if theirs was that one. The button only has an ID of ours, and
the server looks up the rest: whether it was in the right channel, and whether whoever clicked may still talk to the bot and allow commands. People who only look at a public channel may see the buttons too.

**Only the server calls people.** What an agent writes never does, neither one person nor everyone. Otherwise one that was tricked could call people again and again, or write that someone allowed something.

**Only the owner may answer at first.** They can let each person or channel that they added do it too. Giving work and allowing commands are apart, because the first is what a bot is for, and the second is what holds it back.

**After a day without an answer, it is refused.** Otherwise a few forgotten questions would hold every place that its owner has.

## What we didn't do

- **Rules inside the sandbox.** A command there could change them.
- **Taking back "Allow for this thread".** OpenCode keeps that with its session. A new sandbox ends it.
