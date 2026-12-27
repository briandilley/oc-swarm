-- Why the swarm stopped an agent that was working, until its owner continues. NULL if its
-- owner stopped it, or if it just finished. A disconnected AI connection shows by itself.
ALTER TABLE sessions
    ADD COLUMN stopped_because text
        CHECK (stopped_because IN ('access', 'revoked', 'outage', 'restart')),
    -- Its host was away while its agent daemon ran, and the server hasn't caught up since. A
    -- command in the background may have woken the agent in the meantime.
    ADD COLUMN behind boolean NOT NULL DEFAULT false;

-- Keys of AI connections that ended while an agent used them. No agent gets one again. They
-- are only here to take them out of what that agent still has to tell.
--
-- Each stays until the server has everything from all sessions that had to stop in that
-- agent daemon. `deliver_stops` in `agents.rs` deletes it then, usually within seconds. While
-- the host is offline or disconnected by an administrator, it stays for as long as that
-- takes. It also goes along with the agent daemon, when its host is removed or its last
-- session is deleted, and with the person.
CREATE TABLE ended_ai_keys (
    -- Of the connection, which is gone.
    id uuid NOT NULL,
    agent_id uuid NOT NULL REFERENCES agents ON DELETE CASCADE,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- Encrypted, as before.
    api_key bytea NOT NULL,
    PRIMARY KEY (id, agent_id)
);

-- Sessions with something to stop, as far as the server knows.
CREATE VIEW working_sessions AS
SELECT id FROM sessions s
WHERE working OR helping
    OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND sent);

-- Sessions that a running agent daemon knows, or whose daemon may have more to tell. Any of
-- them may have left a command in the background, which wakes the agent once it ends.
CREATE VIEW open_sessions AS
SELECT s.id FROM sessions s JOIN agents a ON a.id = agent_id
WHERE NOT lost AND (reported = 'running' OR behind)
    AND EXISTS (SELECT 1 FROM session_entries e WHERE e.session_id = s.id AND source IS NOT NULL);

-- As before, but a session that has to stop also needs its agent daemon after losing its
-- machine, its sandbox or its AI connection. It only runs until it has stopped.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
    OR ai_connection_id IS NOT NULL AND clone IS DISTINCT FROM 'failed'
        AND EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
        AND wanted <> 'deleted'
        AND (working OR helping OR behind OR active_at > now() - interval '15 minutes'
            OR wanted = 'running'
                AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                    OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id))));
