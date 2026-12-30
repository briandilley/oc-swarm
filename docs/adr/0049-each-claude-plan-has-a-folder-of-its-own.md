# Each Claude plan has a folder of its own

People can have several Claude plans on one host, such as a private one and one from work. They
name each, sign in to each, and choose one for each session, as with
[ChatGPT accounts](0033-chatgpt-plans-are-each-persons-own-decision.md). Everything that
[ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md) says about a Claude plan counts for each.

Claude Code keeps one login in one folder. So the agent daemon has a folder for each plan, called
`claude-plans/<ID of the login>`, with Claude Code's settings, a home folder, a folder to work in and
one for temporary files. In OpenCode, each plan is an AI provider of its own. Its login, models,
limit, problems, conversations and running programs belong only to that.

**Nothing moves from one plan to another by itself.** OpenCode can use several Claude accounts
too, but goes on with the next one when one reaches its limit. We don't use that part.

## The plan from before stays where it is

Until now there was one folder, `claude`, and one provider, `claude-agent`. Whoever has a login there
keeps it: the same folder, the same provider and the same messages between server and daemon. In
the database, `own_folder` is false for it, in `plan_logins`. Moving it would be tidier, but one mistake would cost
people their login. Once they sign out, the folder is gone, and the next plan gets one with an ID.

*Changed since:* a plan can have a login on several hosts, each with an ID of its own. What is said here about a
plan in a daemon counts for its login there. See [ADR 0075](0075-a-plan-has-a-login-on-each-computer.md).

## Limits never lead to another plan

At a limit, the session says until when, and waits. Its owner can choose an API key or a ChatGPT plan
for it, but no other Claude plan, not even by hand. The server refuses that, and the page doesn't
offer it. Without a limit, people can change the plan of a session as they like, as
[ADR 0041](0041-a-new-model-waits-for-the-next-prompt.md) says. Someone could change to an API key
first and to another plan after that, or start a new session. We can't tell why they do that.

## Only a finished login takes the place of an old one

When someone signs in again, Claude Code can delete the old login before it has saved the new one.
Its documentation says so for versions before 2.1.318. A sign-in can also end at any moment: its
owner cancels, or the host restarts. Then the old login was gone, or a new one counted
that nobody wanted any more.

So each sign-in runs in a new folder, `new/<ID of the login>-<random>`. Once Claude Code says that
it worked, and its file for the login is there and not empty, we rename that file to its place in the
folder of the plan. That is one step, so there is always either the old login or the new one. We don't
read the file, and Claude Code's settings and conversations stay as they are. The new folder is
deleted after that. If the sign-in was ended by force, it is deleted when someone signs in to this
plan again or signs out of it, or when the daemon starts, whichever comes first.

Only `.credentials.json` moves. `.claude.json` also has details of the account in it, next to
settings and what Claude Code knows about projects. Its documentation only needs these details to be
right for sessions in Anthropic's cloud, which we don't use. So we leave that file alone, and it can
name an account from before.

On Linux, `.claude.json` can also have the key of an account that pays for each use, from when such a
sign-in could still get into the folder of a plan. Claude Code could go on with that key. So before
a new login gets there, we ask `claude auth status`, and if it names such an account,
`claude auth logout` removes it, only in this folder. If someone stops it right after that, nobody is
signed in, but there was no plan to lose.

## What Claude Code writes elsewhere

We ran the real Claude Code 2.1.301 once, without a network and without a login. Outside its folder it
only wrote to the one for temporary files, which is `/tmp` unless `TMPDIR` says something else. So
each plan has its own. The path of that has to stay short, because Claude Code puts a socket there,
and Linux allows 107 characters for one. In the home folder it only looks for files.

## What OpenCode needs for this

These parts of OpenCode aren't documented, so an update can break them. The tests of the daemon use
the real OpenCode and Anthropic's real package, and notice each of these:

- **The provider and its models have to say that they stand for `claude-agent`.** Otherwise
  everything seems to work, but Claude Code never hears how hard it should think.
- **All hooks have to exist before the first plan.** A plan can arrive while a sandbox is open. If
  its hooks came only then, OpenCode's own would be first, and try to install a package for a
  provider that it doesn't know.
- **It has to hear whether someone is signed in to a plan,** and again after each change. Versions after
  2.6.7 only offer the models of a login that they know, and Claude Code keeps ours. So the daemon says
  it for each plan, and nobody can choose a model of a plan that is signed out. While Claude Code
  doesn't answer, or Anthropic refuses a login, this stays as it was, so that agents at work hear the reason.
- **Copies are made in a thread,** because Anthropic's package only finds the folder through
  the environment, which is the same for a whole process.

## Consequences

- A host has to have a worker with protocol 39 for a second plan. An older one would sign in over
  the login that is there, so the server refuses before anything starts. One plan still works there.
  If someone goes back to an older worker, plans with an ID wait until it is updated again, also to
  be signed out.
- Names can't be the same any more, also not as the name of a key. All plans were called "Your Claude
  plan". That stays for people with one. For others, the update adds the name of the host, and a
  number if that is taken.
- Someone can sign in to the same account twice. The two logins know nothing of each other here, and
  signing out deletes one. We don't tell people that they did this, because we would need
  their address from Claude Code for that. Whether Anthropic ends both when one signs out, only a
  real account can show.
- A daemon that starts asks each plan's Claude Code about its login, one after the other, because each
  needs memory. One that hangs holds up the others for five seconds at most.
- Another plan needs less than half a megabyte in the daemon. Claude Code runs for each session at
  work, and not for each plan.
- After a restore, the daemon says which logins it has. Those of plans that are newer than the backup
  are ended, as before.
- Claude Code may tell its model which folder it works in, and that has the ID of the login in it. The
  ID is random and opens nothing.
