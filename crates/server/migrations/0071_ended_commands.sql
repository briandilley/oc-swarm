-- Which run of the agent daemon a command belongs to. If a later one says what still runs, those from
-- before ended with their daemon. Older daemons don't say.
ALTER TABLE session_commands ADD COLUMN daemon text;

-- What ended `ended_commands`, in the words of `stopped_because`, and 'unused' if nobody needed their
-- daemon any more. An agent that didn't wait for them wasn't stopped, but its owner still hears it.
ALTER TABLE sessions ADD COLUMN ended_by text;

-- Sessions whose agents would still do something if nobody stopped them. One that waits for a command
-- goes on after it, although there is no work to stop right now.
CREATE VIEW unfinished_sessions AS
SELECT id FROM working_sessions
UNION
SELECT session_id FROM session_commands WHERE NOT on_purpose;
