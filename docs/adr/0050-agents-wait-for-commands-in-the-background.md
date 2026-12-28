# Agents wait for commands in the background

OpenCode moves a command that takes too long to the background, and wakes the agent once it ends. But a
command ends with its agent daemon and with its sandbox. Both used to stop after a while without
work, and took a long build or test with them. Nobody told the owner, or the agent.

## Such a command counts as work

The agent daemon tells the server about all commands in the background, also those of subagents, each
time that they change and each time that the server connects. The view `awaited_commands` says which of
them count, and it is all that decides whether the daemon and the sandbox stay. So these two can't
differ.

- A command that OpenCode moved there counts, because the agent goes on after it. For a day only,
  or one that never ends would hold a place for ever. The server measures that, because the clock of
  a host may be wrong.
- One that the agent started there on purpose, such as a development server, doesn't count.
- People see the beginning of a command. The daemon removes keys before it cuts the rest off,
  because nobody recognizes half a key.

## Agents hear how each command ended

An agent that believes that a command still runs waits for it, or doesn't start it again. OpenCode
leaves out two cases:

- If someone stops the agent, or its sandbox goes to sleep, the daemon ends the commands without
  waking the agent. OpenCode then says nothing about them, not even about the agent's own.
- If a subagent said in its report that a command still runs, only the subagent hears how it ended.
  If the daemon restarted, that never reaches the agent that got the report.

So the daemon says it itself, in the same form and with the same words as OpenCode. What an agent
believes comes from what it was told in its conversation, and not from the memory of the daemon or
the server's list. That is still right after a restart or a restore.

- "Command cancelled because the server restarted" is only for those that ended with an earlier daemon.
  After a stop, that would be untrue, so the agent reads "Command cancelled".
- The message waits for the next prompt, wherever that comes from. It doesn't wake the agent, and
  doesn't count as use of the sandbox.
- No stop and no prompt fails because of this message, or waits longer than some seconds for it. What
  couldn't be said comes before the next prompt that works, unless the daemon restarts first.
