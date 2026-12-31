# People in Slack answer what its agents ask

In [ADR 0081](0081-a-bot-in-slack-is-a-user-that-nobody-signs-in-as.md), agents of the bot run every command. Some administrators want someone to
look first. The whole design is in [its own document](../research/slack-bot.md).

**The daemon still asks about every command, and the server decides what needs a person.** The administrator chooses **Never ask** (the default),
**Ask outside a list** or **Always ask**. So a change counts at once, also for what waits already, and the daemon has nothing new to know.

**A list covers one plain command.** It compares how the command begins. With any sign that could make it more than one, such as `;`, `|` or `$`,
the thread is asked. We don't try to understand the shell, because each mistake there would run something that nobody allowed. It is no border
anyway: `npm test` runs what the repository says.

**People see exactly what runs.** The thread shows it as preformatted text of its own, where Slack reads no signs, so a command can't end the block and
write something of its own below. Hidden characters show as their number, as on the web page. What is too long to show whole is refused.

**A click answers the agent's question like the owner's on the web page.** Only the first answer counts, whether it comes from a person or from a
changed rule, and it is saved before the agent gets it. The message names a person only if theirs was that one. The button only has an ID of ours, and
the server looks up the rest: whether it was in the right channel, whether whoever clicked may do that, and with Slack whether they are in the channel and
no guest is. People who only look at a public channel may see the buttons too.

**Certain people are a list of Slack's IDs.** No list is everyone in the channel. An empty one lets nobody, so a mistake never opens it for
everyone. The page can't save an empty one.

**After a day without an answer, it is refused.** Otherwise a few forgotten questions would hold every place that the bot has.

## What we didn't do

- **Groups.** The swarm's own have people with an account there, and nothing says who they are in Slack. Slack's groups can be changed by people who
  aren't administrators of the swarm.
- **Rules inside the sandbox.** A command there could change them.
- **Taking back "Allow for this thread".** OpenCode keeps that with its session. A new sandbox ends it.
