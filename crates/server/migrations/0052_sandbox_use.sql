-- When someone last did something in a sandbox themselves, such as looking at its files. What
-- agents do there is in `sessions`, and what people do in terminals is only in the sandbox.
ALTER TABLE sandboxes ADD COLUMN used_at timestamptz NOT NULL DEFAULT now();

-- A question that nobody answers doesn't count for ever.
ALTER TABLE session_questions ADD COLUMN asked_at timestamptz NOT NULL DEFAULT now();

-- Whether anything goes on in each sandbox, and otherwise since when nothing does. Terminals
-- come on top of that.
--
-- An agent that asked something still counts as working. So once a question is too old, only
-- something else can keep the sandbox in use. Until the server has caught up with a session, it
-- can't know what its agent does. If nothing was heard of an agent for a day, such as because its
-- daemon can't start, it doesn't count either, or it would keep the sandbox for ever.
CREATE VIEW sandbox_uses AS
SELECT b.id,
    greatest(b.used_at, (SELECT max(active_at) FROM sessions s WHERE s.sandbox_id = b.id)) AS last_used_at,
    EXISTS (SELECT 1 FROM sessions s
        WHERE s.sandbox_id = b.id AND NOT lost AND clone IS DISTINCT FROM 'failed'
            AND (EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id
                    AND (answer IS NOT NULL OR asked_at > now() - interval '1 day'))
                OR active_at > now() - interval '1 day'
                    AND (behind OR clone = 'waiting'
                        OR (working OR helping
                                OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id
                                    -- No agent can begin with it before its owner did something.
                                    AND (sent OR ai_connection_id IS NOT NULL
                                        OR EXISTS (SELECT 1 FROM next_models n
                                            WHERE n.session_id = s.id))))
                            AND NOT EXISTS (
                                SELECT 1 FROM session_questions q WHERE q.session_id = s.id)))) AS in_use
FROM sandboxes b;
