-- Not everything in a session comes from the agent's own log any more, so the server
-- numbers entries itself. `source` is the number in that log, if there is one.
ALTER TABLE session_entries ADD COLUMN source bigint;
UPDATE session_entries SET source = number;
CREATE UNIQUE INDEX session_entries_source ON session_entries (session_id, source);

-- What agents wait for their owners to answer. Each goes once the agent has its answer,
-- or doesn't need one any more.
CREATE TABLE session_questions (
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    -- Chosen by the agent daemon.
    id text NOT NULL,
    -- Missing until the owner answers.
    answer text CHECK (answer IN ('once', 'session', 'refuse')),
    reason text NOT NULL DEFAULT '',
    PRIMARY KEY (session_id, id)
);

-- The owner stopped the agent, but its daemon doesn't know yet.
ALTER TABLE sessions ADD COLUMN stopping boolean NOT NULL DEFAULT false;

-- Whether subagents work, which they may do longer than the agent itself.
ALTER TABLE sessions ADD COLUMN helping boolean NOT NULL DEFAULT false;

-- Whether the agent daemon may have a prompt. Those from before may have been sent.
ALTER TABLE session_prompts ADD COLUMN sent boolean NOT NULL DEFAULT true;
ALTER TABLE session_prompts ALTER COLUMN sent SET DEFAULT false;

-- As before, but it also stays for an agent that waits for an answer, however long that
-- takes, for subagents, and to hear that it should stop.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s JOIN runners r ON r.machine_id = s.machine_id AND r.user_id = s.owner_id
    JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND ai_connection_id IS NOT NULL
    AND (working OR helping OR stopping OR active_at > now() - interval '15 minutes'
        OR wanted = 'running'
            AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id)));
