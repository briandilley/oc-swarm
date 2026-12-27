-- The Git repository that a session starts from, if any. Its address has no secrets.
ALTER TABLE sessions
    ADD COLUMN repository text,
    -- Missing for the repository's own default.
    ADD COLUMN branch text,
    -- The agent gets its prompts once this is done, and never if it failed.
    ADD COLUMN clone text CHECK (clone IN ('waiting', 'done', 'failed')),
    ADD COLUMN clone_problem text NOT NULL DEFAULT '',
    -- How often a lost connection interrupted it. It starts over by itself, but not forever.
    ADD COLUMN clone_tries integer NOT NULL DEFAULT 0,
    ADD CHECK ((repository IS NULL) = (clone IS NULL));

-- As before, but not for a session that has nothing to work with.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s JOIN runners r ON r.machine_id = s.machine_id AND r.user_id = s.owner_id
    JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND ai_connection_id IS NOT NULL AND clone IS DISTINCT FROM 'failed'
    AND (working OR helping OR stopping OR active_at > now() - interval '15 minutes'
        OR wanted = 'running'
            AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id)));
