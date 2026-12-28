-- Commands that agents left in the background, as their daemon says. Such a command ends with the
-- daemon or the sandbox, so both stay for those that an agent waits for.
CREATE TABLE session_commands (
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    -- Chosen by the agent daemon. Later ones sort after earlier ones.
    id text NOT NULL,
    -- Only the beginning, without keys.
    command text NOT NULL,
    -- Whether the agent wanted it in the background, such as a server. Otherwise it only took too
    -- long, and the agent goes on once it ends.
    on_purpose boolean NOT NULL,
    -- When the server heard of it. The clock of a host may be wrong.
    since timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (session_id, id)
);

-- Those that count as work, which is all that decides what stays for them. One that never ends
-- would keep a sandbox for ever, so each counts for a day.
CREATE VIEW awaited_commands AS
SELECT session_id, id FROM session_commands
WHERE NOT on_purpose AND since > now() - interval '1 day';

-- As before, but it also stays for these commands.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
    OR clone IS DISTINCT FROM 'failed'
        AND EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
        AND wanted <> 'deleted'
        AND (working OR helping OR behind
            OR EXISTS (SELECT 1 FROM awaited_commands c WHERE c.session_id = s.id)
            OR waits_since IS NULL AND (active_at > now() - interval '15 minutes'
                OR wanted = 'running'
                    AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                        OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id)))));

-- As before, with the same commands.
CREATE OR REPLACE VIEW sandbox_uses AS
SELECT b.id,
    greatest(b.used_at, (SELECT max(active_at) FROM sessions s WHERE s.sandbox_id = b.id)) AS last_used_at,
    EXISTS (SELECT 1 FROM sessions s
        WHERE s.sandbox_id = b.id AND NOT lost AND clone IS DISTINCT FROM 'failed'
            AND (EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id
                    AND (answer IS NOT NULL OR asked_at > now() - interval '1 day'))
                OR EXISTS (SELECT 1 FROM awaited_commands c WHERE c.session_id = s.id)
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
