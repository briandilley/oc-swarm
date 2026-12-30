# A plan has a login on each computer

A Claude or ChatGPT plan was one login in one agent daemon. Someone whose machines are on two hosts had to sign in under two names, and
then choose between two entries for the same account. People don't think of it like that: they have one plan, and are signed in to it on
some of their computers.

**So a plan is one entry, with a login on each host where its owner signed in.** `ai_connections` has the plan: its name, its owner and the
service. `plan_logins` has what one agent daemon has for it: whether that works, its models, its limits and its problem. A plan has at most one
login on each host. What a login is, and that it never leaves its host, stays as
[ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md) and [ADR 0033](0033-chatgpt-plans-are-each-persons-own-decision.md) say.

## Each login has an ID of its own

The daemon knows its login by that ID: in the names of files and folders, of the provider in OpenCode, and of the terminal for Claude's
sign-in. People, pages and devices only know the plan's ID. The server translates in both directions.

We could have used the plan's ID in every daemon. But then a login that was just deleted and a new one there would have the same ID. A late
message, or a note that OpenAI didn't confirm a sign-out, could count for the wrong one.

Logins from before keep their ID, which is also the one of their plan. So no file moves, nobody signs in again, and agents that run notice
nothing. For new ones, the two always differ, also with only one login. Whoever mixes them up in the code then sees it at once.

## The computer of a session decides

A session never moves to another host. So its plan and its daemon together are one login or none, and every query that joins sessions with
plans needs both. If there is none, the session waits and says so. Nothing looks for a login elsewhere, and nothing says that there is one
because of a limit.

- **Signing out on one computer** ends the work that uses the plan there. What uses it on others goes on. Sessions there lose their
  connection, and their owner chooses again. After another sign-in there, nothing chooses the plan again by itself, because that could be
  another account.
- **A limit counts where it was reached.** Two logins of the same account hear of the same limit, each when it asks. The rule that a Claude
  session at its limit can't change to another Claude plan ([ADR 0049](0049-each-claude-plan-has-a-folder-of-its-own.md)) looks at the login
  on its own host.

## A plan goes with its last login

This has to work however a login goes: its owner signs out or loses their machines there, or an administrator removes the host. The database
deletes logins along with their host, so a trigger there, `leave_plan`, takes the plan along with the last one. It locks the plan first.
Otherwise, if two hosts are removed at the same time, each would still see the login of the other, and the plan would stay with none.

## Nothing is joined by itself

The update makes each entry from before a plan with one login, also if two of them are the same account. Nobody can tell from what the server
has. Their names say nothing. Claude Code's details of the account are left alone, see ADR 0049. The code
that a daemon saves for a ChatGPT account is made with a number of its own, so the server can't compare two of them.

**So people put two plans together themselves,** and choose which name stays. Only the owner's rows on the server change: logins, sessions, tasks and usage
belong to the other plan then. No login moves, so no daemon notices. For ChatGPT, both daemons have to be sure that it's the same account, and are
woken for that. For Claude, the page only says what to look out for. A plan has one login on each host, so two that meet on one can't become one.
The way back is the same step for a single login, which gets a plan of its own.

## Whether it is the same account

**ChatGPT: the daemons can tell.** One daemon gives its code and its number, and the server passes both to the other one. That makes the
same code from its number and OpenAI's ID of the person, and compares.

- **While someone signs in,** the daemon has that ID from OpenAI's signed answer. If it is another account, nothing is saved there, and the login
  ends at OpenAI at once.
- **For two logins that are there already,** the daemon reads the ID from its own access token, because nothing keeps it. OpenAI's documentation says
  that it is in there. The daemon only trusts it if it gives the code that was saved when they signed in. *This was only read there, and tried with our
  stand-in. Nobody has tried it with a real login.*
- **An idle daemon is woken for that.** They stop soon after their last session, so on the next day there would be nobody to ask. When someone starts to
  sign in, one that has a login of the plan runs for up to half an hour, if its host is online and has room.
- **Otherwise nobody knows,** such as with an older daemon, or one that is offline. "Can't tell" never counts as "the same". Then the person has to say it.

The code and the number are for this one comparison. Neither the server nor the other daemon keeps them, and they get into no log, audit entry
or message. They have no name and no email address in them, and nobody can sign in with them. But whoever already knows an account's ID at OpenAI could
check whether it is that one.

**Claude: nobody can tell.** ADR 0049 decided against looking at the account. So the person has to say it. If they are wrong, agents on that computer use
the other account's plan, and nothing else happens.

**The question stays until they answer it.** The server keeps with the login that nobody could tell (`unsure`), and nothing about the account. So a
reload or another device doesn't lose it. A login with an open question can't vouch for a third one. Until then the login works, because most people do use the same account. If it was another
one, they sign out there, or the login becomes a plan of its own. Its sessions, tasks and usage on that computer go along with it.

## Consequences

- An agent daemon can still tell what was used with a login that is gone. `former_logins` keeps which plan it had, as long as that daemon exists.
  It has nothing about the account.
- OpenAI may not confirm that a login ended. Then its owner hears of that login, and not of the plan, which can go on elsewhere.
- After a restore, daemons end logins that are newer than the backup, as before. Nobody knows any more which plan such a login had. So it
  comes back with a plan of its own until it is gone.
- Requests about a login name one of its owner's machines there with `machineId`. Without that, the server only takes them if the plan has
  only one login, so that nobody signs out of the wrong one.
- Someone who cancels a sign-in doesn't mean a login that works by now, such as from their phone. So that request says `ifUnused`, and the
  server decides.
- Between server, worker and daemon, only the question whose account it is is new. Older daemons don't know it, so the person is asked.
