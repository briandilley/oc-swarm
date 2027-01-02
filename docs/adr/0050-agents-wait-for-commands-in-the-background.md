# Agents wait for commands in the background

OpenCode moves a command that takes too long to the background, and wakes the agent once it ends. But a
command ends with its agent daemon and with its sandbox. Both used to stop after a while without
work, and took a long build or test with them. Nobody told the owner, or the agent.

## Such a command counts as work

The agent daemon tells the server about all commands in the background, also those of subagents, each
time that they change and each time that the server connects. The view `kept_commands` says which of
them count, and it is all that decides whether the daemon and the sandbox stay. So these two can't
differ.

- **A command that OpenCode moved there counts for a day,** because the agent goes on after it. One
  that never ends would hold a place for ever. After a day, the server stops the agent like its owner
  would, and the session names the command. An agent at work isn't interrupted: the stop waits until it
  is done, and until no command is left that isn't that old. The stop then ends everything in that
  session, also what the agent started on purpose.
- **One that the agent started there on purpose,** such as a development server, counts for as long as
  people can keep a sandbox running on that host, after the last other use. That is the same limit as for
  an opened port: someone may come back to it, but a forgotten one holds no place for days. If an
  administrator chose 0 hours, it doesn't count, and ends with its daemon after 15 minutes without work.
- That limit is also for sandboxes that never sleep with time alone. There, it only ends the daemon, and the command
  with it. If someone uses the sandbox later, the daemon doesn't start again for that.
- The server measures all of this, because the clock of a host may be wrong.
- A session whose agent waits for a command shows as working, and says what it waits for. One where
  only a command on purpose is left shows as ready, because it waits for a prompt, and says what still
  runs. Both can be stopped. Of several commands, the oldest is named, with how many more there are.
- People see the beginning of a command. The daemon removes keys before it cuts the rest off,
  because nobody recognizes half a key.

- When a command ends and that wakes the agent, the daemon says which one at the start of the turn. Nobody wrote a
  prompt there, so in OpenCode, this is the only thing that explains why the agent goes on.

## Owners hear which command was ended

An agent that only waits for a command isn't at work. So if its daemon or its host restarts, its memory runs
out, or its plan ends, nothing would say why it never goes on. Its session says so like for an agent at
work, and names the command.

If only a command on purpose ended, such as a development server, the agent was done. So nothing stopped it, and
others may go on with it. The session still says what ended and why, in the same place as for a sandbox that
fell asleep, until the next prompt. That is also so if the daemon stopped because nobody used it.

A shorter list of commands doesn't say whether one ended by itself or along with its daemon. So each daemon
sends an ID of its own with the list. If the list comes from another daemon than a command did, the command
ended with the old one.

While the server is away, a command may end by itself and its agent go on before anything stops them. So a
daemon that connects sends the list only after all that happened before. If the agent began another turn
there, the session names no command, because that would be wrong more often than right.

In a normal session of OpenCode, no answer is open while the agent waits for a command. So the plugin [adds the
reason](0042-remote-sessions-are-normal-sessions-in-opencode.md) there by itself.

## Agents hear how each command ended

An agent that believes that a command still runs waits for it, or doesn't start it again. OpenCode
leaves out two cases, and gets a third one wrong:

- If someone stops the agent, or its sandbox goes to sleep, the daemon ends the commands without
  waking the agent. OpenCode then says nothing about them, not even about the agent's own.
- If a subagent said in its report that a command still runs, only the subagent hears how it ended.
  If the daemon restarted, that never reaches the agent that got the report.
- If the daemon loses a command, such as one whose sandbox went away, OpenCode says that it completed, without
  an exit code. That may wake the agent before anyone else hears of the stop.

So the daemon says it itself, in the same form and with the same words as OpenCode. What an agent
believes comes from what it was told in its conversation, and not from the memory of the daemon or
the server's list. That is still right after a restart or a restore.

- "Command cancelled because the server restarted" is only for those that ended with an earlier daemon.
  After a stop, that would be untrue, so the agent reads "Command cancelled".
- It reads the same about a command that the daemon lost, also if OpenCode's notice woke it already. The daemon corrects
  that each time before a model reads the conversation. The command doesn't go on somewhere: the helper in the sandbox
  ends each one whose connection closes. If it had just ended by itself and only its exit code got lost, nobody can tell
  that apart.
- The message waits for the next prompt, wherever that comes from. It doesn't wake the agent, and
  doesn't count as use of the sandbox.
- No stop and no prompt fails because of this message, or waits longer than some seconds for it. What
  couldn't be said comes before the next prompt that works, unless the daemon restarts first.
