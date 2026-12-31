# A bot belongs to a person

People in a chat such as Slack should be able to give work to an agent, also without an account in the swarm. [The first design](../research/slack-bot.md) had
one bot for the whole swarm, which administrators set up. Then everyone who may write to it uses the same keys, machine and repositories, and administrators have
to know what each channel may do. So a bot belongs to one person instead, who answers for it. They can have several.

**Each bot is a row in `users`, marked `bot`, that nobody can sign in as.** It owns its sessions, sandboxes and AI connections like a person. So fair turns, keys, the end of
work, and what keeps people apart are the same code for it, and two bots of one person are as far from each other as two people. The database refuses it a password, the role of an administrator and the right to add
models. `bots` says whose it is and what they chose.

**A bot can do no more than its owner, and mostly less.** The view `runners` has the machines that a bot can use: those of its owner, for as long as they may have bots and no
administrator stopped this one. They also have to use the proxy, and must not run sandboxes or agent daemons directly on the host, because whoever writes to a bot may be nobody in the swarm. Everything that starts, wakes or goes on
with a sandbox looks at that view already. So if an administrator takes away a machine or the permission, or opens the machine's network, work ends like for a person who lost access. What a bot takes
from a machine counts toward its owner's share, so nobody gets more by having bots.

**Administrators decide who may have bots, and never see what one does.** They see that it is there, whose it is, on which machine, and what it used on days that are over. They can stop or delete it. Someone else's bot answers
"not found" on every route, also for them.

The audit log has what an owner changes about a bot, because that decides who uses the swarm. It names no people, channels, repositories or AI connections, and says nothing at all about the latter, as
with those of people.

**The owner's account in the service is proven with a code.** The page shows one for ten minutes, and the owner sends it to the bot in a direct message. Then the page shows who sent it, and the owner confirms that. The code alone isn't enough, because
someone could read it over their shoulder. The confirmation alone isn't either, because names in a chat are chosen freely. A code that shows up in a channel ends, and after 5 wrong tries, an account isn't heard any more for that code. Until all of that is done, the bot works for nobody.

**Nobody may talk to a bot at first but its owner.** They add people by name, or everyone in a channel. That is asked again for each message, each button and each code, also in an open thread, and `closed_bot_threads` ends the work of whoever was
taken away. Guests of a workspace, people from others and other bots never count, so a bot can be in a channel that has them. The page says who can read along before a channel is added.

**Whoever may talk to a bot can be root in its containers,** if the machine lets agents install system packages. We don't turn that off for bots, because then they couldn't install what a project needs.
It is the owner who chooses the people and the machine, and the guide tells them to take one with virtual machines if they don't know everyone.

**An owner's own Claude or ChatGPT plan only works while nobody else may talk to the bot.** Those plans are for one person ([ADR 0033](0033-chatgpt-plans-are-each-persons-own-decision.md)). The owner signs in once more, and the login stays with the
bot's agent daemon ([ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md)). The server refuses to add someone while the bot has such a plan, and the other way round, and looks once more before each prompt.

**A shared model needs a yes from whoever shares it.** They chose people, and a bot can bring a whole channel. So there is a switch for each model, off at first. The turns and limits of a bot there are those of its owner.

**A service is one module behind an interface,** `bots/service.rs`. It says what happened and posts what it is told to. Everything else, such as who may talk, what is saved and what a thread hears, is the same for all. Slack is the first.

- **The server opens the connection** ([Socket Mode](https://docs.slack.dev/apis/events-api/using-socket-mode)), so it needs no public address. For Slack, that needs an app for each bot.
- **A message is saved before the service hears that it arrived.** Its ID there is part of the key, so one that comes twice counts once. The session gets it with an ID that was
  chosen while saving, so trying again after a crash gives it to the agent once. Its text is deleted when the session has it.
- **Answers can come twice, but don't get lost.** The server notes after each part of an answer how far the thread is. If it stops between the two, it says that part again, unless the
  service knows it by its key. If the service never says whether it posted something, the server tries three times, and then says that something may be missing.
- **A message that can't be handled waits,** a little longer each time, up to a minute. After ten minutes, the thread hears it and someone has to write again. While the service can't be
  reached at all, it waits up to two days.

**What people wrote is quoted for the agent,** line by line, with the writer's name above. So nobody can write something that looks like it came from someone else or from the server.

**A thread never hears why a bot can't work, only that its owner can see it.** The reason could name machines, models or people of the swarm.

**A server without bots does nothing for them.** One flag says whether there are any, and all loops wait for that.

**Sandboxes of a bot are deleted after 7 days without use.** Otherwise, quiet threads would hold their owner's places. A later message starts a new session, which reads the thread again.

**The owner can use the sessions of their bots, and nobody else can.** They read them, write there, answer what agents ask, and stop them. `Bots::session_of` alone decides that, from `runners`,
so it ends along with the bot's own access to a machine. Everything else about such a session stays closed, also for them: its files, terminals, previews and changes, and deleting it. The model and what happens before commands are chosen on the bot's page, for all of its sessions.

- **The thread sees what they write,** with their name and where they wrote it, and then the answer. Otherwise people there would read an answer to nothing. The server saves both in one step, so the agent never gets something that the
  thread can't show later. It counts like a message of theirs in the thread, also for the daily limit.
- **They know that before they write.** So devices that were approved before have to be approved again, and phones can't use these sessions, because the app has no place to say it. A local agent can't write there either, only a person.
- **Whoever writes to the bot directly hears once that its owner can read along,** before anything else. In a channel, everyone can read along anyway.

## What we didn't do

- **One bot for the swarm.** See above. It would also have needed settings for each channel.
- **Handing a bot to someone else.** It has keys and logins of its owner. After someone is removed, an administrator can only delete their bots.
- **A separate service.** It would need a login that can do nearly everything, and copies of what the server already knows.
- **Groups of the swarm as guests.** Nothing says who their members are in a chat.

## Restores and lost keys

After a [restore](0030-back-up-restore-and-upgrade.md), no bot connects before an administrator opened the server, or two servers could answer. Messages
that waited are dropped. What an agent did after the backup comes back from its host. The threads heard that already, so nothing of it is posted
again until the server knows all of it (`quiet` in `bot_threads`). A lost encryption key takes the tokens of all bots, and their pages ask for them again.
