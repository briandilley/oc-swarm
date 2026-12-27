-- Why the swarm stopped an agent that was working, until its owner continues. NULL if its
-- owner stopped it, or if it just finished.
ALTER TABLE sessions
    ADD COLUMN stopped_because text
        CHECK (stopped_because IN ('access', 'revoked', 'outage', 'restart'));

-- Keys of AI connections that ended while an agent used them. No agent gets one again. They
-- are only here to take them out of what that agent still has to tell, and go once it has.
CREATE TABLE ended_ai_keys (
    -- Of the connection, which is gone.
    id uuid NOT NULL,
    agent_id uuid NOT NULL REFERENCES agents ON DELETE CASCADE,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- Encrypted, as before.
    api_key bytea NOT NULL,
    PRIMARY KEY (id, agent_id)
);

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
        AND (working OR helping OR active_at > now() - interval '15 minutes'
            OR wanted = 'running'
                AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                    OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id))));
