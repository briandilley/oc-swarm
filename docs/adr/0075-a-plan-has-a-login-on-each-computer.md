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
has. Their names say nothing. Claude Code's details of the account are left alone, see ADR 0049. Each daemon makes its code for a ChatGPT
account with a number of its own, so two codes can't be compared.

## Consequences

- An agent daemon can still tell what was used with a login that is gone. `former_logins` keeps which plan it had, as long as that daemon exists.
  It has nothing about the account.
- OpenAI may not confirm that a login ended. Then its owner hears of that login, and not of the plan, which can go on elsewhere.
- After a restore, daemons end logins that are newer than the backup, as before. Nobody knows any more which plan such a login had. So it
  comes back with a plan of its own until it is gone.
- Requests about a login name one of its owner's machines there with `machineId`. Without that, the server only takes them if the plan has
  only one login, so that nobody signs out of the wrong one.
- Between server, worker and daemon, nothing changes. Older hosts and daemons don't notice.
