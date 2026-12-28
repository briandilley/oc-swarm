# One personal sandbox per person on each machine

Someone with more than one slot can add more of them since
[ADR 0036](0036-give-each-person-a-share-of-a-machine.md), each with a name of its own. The rest
still holds for each of them.

A person sets up a machine once, on its web page. That creates their personal sandbox there,
which stays until they reset it. All of their sessions on the machine work in it, each in a
folder of its own with its own copy of the code. Sign-ins such as `gh`, installed tools and
caches are then only set up once.

Before this, each session had a sandbox of its own, which kept projects apart but started
empty every time. One sandbox for each project would need the same sign-ins again and again,
and people would have to manage them.

**Folders keep work apart, but they don't protect it.** Everything in a sandbox runs as the
same user. Code from any project there can use every sign-in in it and change the files of
other sessions. The page where people start a session says so. For code that they don't trust,
they can still start a session in a new sandbox of its own.

## How it works

- The folder is `/workspace/` and the ID of the session, which the server chose. No name in
  there comes from a person or a model.
- A session keeps the ID of its sandbox and its folder. Sessions without a folder have their
  whole sandbox, as all did before. They keep working like that, and nothing is moved.
- A new session says which sandbox it wants, or none for a new one. Nothing counts on there
  being only one: a unique index in the database allows one for each person and machine, and is
  all that has to change for more.
- The machine sets the size of the sandbox, not the person.

## Consequences

- Stopping a session ends its own commands, also those in the background. Deleting one also
  deletes its folder. If the sandbox is stopped, the folder goes when it next runs. Deleting
  never follows a link out of the folder.
- A server that one session started in the background can be reached by the others, and ends
  with the session that started it.
- Stopping the sandbox ends the commands of all sessions in it. Losing access to the machine
  stops all of their work.
- Changes, `AGENTS.md` and skills only cover the session's folder.
- File tools ask before they leave that folder. OpenCode only compares names, so our daemon
  also looks where links lead. A command can change a link between that look and the use, which
  is one more reason why folders don't protect anything. In a sandbox of its own, a session may
  still use all files without asking, because nothing else is in there.
- Commands ask as before, with the whole command shown. They don't ask a second time when they
  leave the folder. After someone allows commands like `cat *` for a session, those can read
  sign-ins without another question.
- Resetting deletes the sandbox and makes a new one. The page first shows which sessions use it
  and what isn't committed or pushed there, as far as Git in the sandbox can tell. Code in the
  sandbox can lie about that. Files that Git ignores aren't counted, because folders such as
  `node_modules` would hide the rest. Some of them, such as `.env`, exist nowhere else, so the
  page always says that they go too. It says the same of everything outside the sessions'
  folders, such as sign-ins, installed tools and settings. The sessions stay readable, but can't
  go on, because their files are gone. Deleting the sandbox without a new one works the same way.
  Both name the sessions that the person saw, and the server refuses if there are others by now.
- A reset ends all work in the sandbox first. A prompt or an answer that arrives at the same
  moment is refused with the reason, or taken back.
- AI keys and Claude logins stay in the agent daemon, as in
  [ADR 0009](0009-send-ai-credentials-to-the-agent-daemon.md) and
  [ADR 0023](0023-claude-plans-stay-in-the-agent-daemon.md). Each session uses only the AI
  connection that was chosen for it, whichever sandbox it is in.
- Administrators see that a sandbox was created or deleted, as before, and nothing about
  sessions.
- OpenCode only offers machines that are set up. If there are none, or a new one, it says so
  and offers to open the web page. It always starts sessions in the personal sandbox.
