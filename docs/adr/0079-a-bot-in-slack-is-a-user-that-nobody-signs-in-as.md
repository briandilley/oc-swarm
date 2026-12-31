# A bot in Slack is a user that nobody signs in as

People in a Slack channel should be able to give work to an agent, also without an account in the swarm. The whole design is in
[its own document](../research/slack-bot.md). This is about its first part, which answers in Slack without a repository.

**The bot is a row in `users`, marked `bot`.** It owns its sessions, sandboxes and AI connections like a person. So limits, fair turns, keys
and the end of work are the same code for it. The database refuses a password, the role of an administrator and the right to add
models for it. The pages for people leave it out, and nobody can make a sign-in link for it.

**Sessions of the bot belong to everyone in the thread's channel, but only through Slack.** This differs from
[ADR 0005](0005-copy-session-history-to-the-server.md), where only the owner sees a session. Nobody sees them on the web page, also no administrator.

**Its agents don't ask before they run commands** (since [ADR 0080](0080-people-in-slack-answer-what-its-agents-ask.md), an administrator can change that), unlike in [ADR 0016](0016-agents-ask-before-they-run-commands.md). The server answers for the bot, once for
each question. It refuses what isn't about the sandbox, such as a tool on a device, and whatever it doesn't know. In return:

- Its machine has to use the proxy, and must not run sandboxes or its agent daemon directly on the host. The database view `runners` has that rule, which everything that starts,
  wakes or goes on with a sandbox looks at. So when an administrator changes the machine later, the bot loses access to it at once, like a person.
- Each thread has a new sandbox of its own, never a personal one.
- Programs in its sandboxes can't use shared models. Everyone in the channels could otherwise use them for anything.
- It answers only in channels that an administrator turned on, and in none with guests or other workspaces. The server asks Slack for each
  message, and when someone joins. Another loop ends whatever works in a closed channel, however it began there.

**The server opens the connection to Slack** ([Socket Mode](https://docs.slack.dev/apis/events-api/using-socket-mode)). So it needs no public address. The cost
is a second token, and that Slack ends each connection now and then. The server opens the next one before that.

**A message is saved before Slack hears that it arrived.** Its ID in Slack is the key, so one that comes twice counts once. The session gets it with an ID that was
chosen while saving, so trying again after a crash gives it to the agent once. Its text is deleted when the session has it.

**Answers can come twice, but don't get lost.** Slack has no way to say "only once" for a new message. The server notes after each part of an answer how far
the thread is. If it stops between the two, it says that part again. If Slack refuses the token, everything waits for a new one. If Slack never says whether it
posted something, the server tries three times. Then the thread hears that something may be missing, because it would otherwise fill up with the same message.

**A message that can't be handled waits,** a little longer each time, up to a minute. After ten minutes, the thread hears it and someone has to write again. While Slack can't be
reached at all, it waits up to two days.

**What people wrote is quoted for the agent,** line by line, with the writer's name above. So nobody can write something in Slack that looks like it came from someone else or
from the server.

**A server without a bot does nothing for it.** One flag says whether there is one, and all loops wait for that.

**Sandboxes of the bot sleep, and are deleted after 7 days without use.** Before, only personal sandboxes slept
([ADR 0045](0045-unused-sandboxes-sleep.md)). Without it, five quiet threads would hold every place that the bot has. A later message starts a new session,
which reads the thread again.

## What we didn't do

- **A person's own account for the bot.** Whoever leaves would take it with them, and everyone in Slack would use their keys.
- **A separate service.** It would need a login that can do nearly everything, and copies of what the server already knows.
- **A public address for Slack's events.** Many swarms run in a private network.

## Restores and lost keys

After a [restore](0030-back-up-restore-and-upgrade.md), the bot doesn't connect before an administrator opened the server, or two servers could answer. Messages
that waited are dropped. What an agent did after the backup comes back from its host. The threads heard that already, so nothing of it is posted
again until the server knows all of it (`quiet` in `slack_threads`). A lost encryption key takes both tokens, and the page asks for them again.
