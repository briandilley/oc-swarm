# Count usage from OpenCode's log

People want to see what their agents use: tokens, models, time and an estimated cost.
OpenCode already writes that down. So the agent daemon reads it there, and the server adds it
up for each day in its own database. Nothing leaves the server for this.

The source is the log that OpenCode keeps of each session, which its SDK offers as
`experimental.session.log`. The daemon already
[copies the history](0005-copy-session-history-to-the-server.md) with that. Nothing reads the
tables of OpenCode's database. Each answer has an event with its tokens and cost
(`session.step.ended`), and so has each title and summary (`session.usage.recorded`). A
subagent has a session and a log of its own. OpenCode also has a running total for each
session, but it has no days or models, and it can't be counted again after an outage.

The server asks each daemon, one session at a time. It says how far it has counted each log,
and the daemon answers with the next portion. The server saves the portion and the new
positions in one transaction. So nothing counts twice or gets lost, whichever of them starts
again, and it also works for sessions from before this.

## Consequences

- `experimental.session.log` may change with an update of OpenCode. The version is fixed.
  Tests compare what the server counted with what a stand-in for an AI service said, and fail
  if something we use changes.
- Some use isn't known to anyone here. When an answer ends early, the AI service never says
  what it used. We count those answers, and say so. A Claude plan only reports the input of the
  last request in each turn, so its input is really higher.
- OpenCode's log doesn't say which model wrote a title or a summary. The daemon remembers that
  while it runs. Otherwise, the model is unknown.
- Costs are estimates. They use the prices that are in OpenCode, also without the internet, or
  what the service itself said. They are saved as they were that day. OpenCode has the same 0 for
  models that are free and for those without a known price, so we show neither as a cost. Plans
  aren't billed for tokens, so they have no cost here either.
- Days begin in one time zone for the whole server. `./deploy/start` takes it from the computer.
- A person controls their own daemon, so they could fake their own numbers. Nothing may be
  limited by them, except for the [bot in Slack](0074-usage-limits-the-bot-in-slack.md), whose daemon belongs to nobody. The server checks that a daemon only counts for its own person's sessions, and
  limits how much it says at once, how often it is asked, and how many rows a session can fill.
- Deleting a session adds its numbers to the person's totals, without anything that points to it.
  Deleting a person deletes theirs. Before the daemon deletes its part, it says what it hadn't
  yet. Counting never holds up a deletion: after a failure or a few minutes, the rest is lost.
- Administrators see totals for each person by day, AI service and model. So they learn that
  someone works with agents, how much, and which AI services they use, which only that person knew
  before. This was decided on purpose. They never see sessions, how many there are, titles,
  repositories, machines, commands, times of day, or the names of AI connections. A service under
  someone's own address is only "Other service". Everyone sees on their own page exactly what
  administrators see about them.
- Administrators see a day once it is over in every time zone, so its numbers are final. If they
  could watch them grow, they would learn when someone works. The server's own midnight isn't
  enough: work from just before arrives after it, and someone could change the time zone during a
  day. So a day shows up at noon UTC on the next day.
