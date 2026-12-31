# The server passes on Git for bots

Everyone who may talk to a [bot](0079-a-bot-belongs-to-a-person.md) can have an agent run commands, and some of what it reads may be written to trick it. At GitHub, whoever can push a branch can
also merge. So a login in the sandbox would be worth more than what we want to allow, whatever our settings say.
The whole design is in [its own document](../research/slack-bot.md).

**The sandbox has no login.** `git` there asks `http://127.0.0.1:3129/git/…`, where shared models are already. The worker adds which sandbox asks, and the server
looks at each request: the thread, the channel, the repository, the branch and the settings, as they are right then. Then it asks GitHub with a login of its own.
That login is for one repository, for an hour, and only for reading, pushing or pull requests. It never leaves the server.

**A push says which branches it changes before its files, and the server reads that.** It passes a push on only if every line is the thread's own branch, and none
deletes it. It reads strictly, because GitHub mustn't understand anything else than we did: no signed pushes, no compression, no push options, no unknown
lines. That part has to arrive within 30 seconds, and then the server looks at the settings again.

**The files after that are passed on while they arrive, but not the last part.** A sandbox decides how long that takes, so the server goes on looking at the settings meanwhile. It holds
the last part back until it looked once more. If something changed, GitHub gets an error in its place and changes nothing, because it needs all of a push. The same
goes for what a sandbox reads.

**All `git` of bots on a host gets 32 connections at once.** The worker has 128, which everyone's shared models need too. Whoever takes nothing for a minute loses
theirs, so a few sandboxes can't block the others.

**Each thread has one branch in each repository,** which the server names and keeps in `bot_work`. A later sandbox goes on with it.

**The server keeps the key of each bot's app, encrypted.** [ADR 0031](0031-each-person-has-their-own-github-app.md) never keeps one, because a person's login is enough there. Here,
nobody signs in as the bot. Whoever takes over the server can change all repositories that its app reaches.

**Opening a repository and a pull request are tools that the server answers itself,** like those that [agents of a plan](0051-the-server-starts-the-agents-of-a-plan.md) have. So they
need nothing in the sandbox. The worker has to be new enough to pass on `git`, and otherwise `open_repository` says so. It also returns what `AGENTS.md` says, because the daemon only reads that when a
session starts ([ADR 0020](0020-repositories-only-give-agents-text.md)).

**A public repository doesn't get the link to the thread,** because it has the name of the workspace and the ID of the channel.

## What we didn't do

- **A login in the sandbox that can only read.** It would reach a repository for up to an hour after the owner took it from the bot, and could leak.
- **All of an organization's future repositories.** The list only has what is there when someone chooses. Otherwise a new private repository would be open to a channel
  without anyone thinking of that.
- **`gh`.** It needs a login, and what it can do goes far beyond a pull request.
