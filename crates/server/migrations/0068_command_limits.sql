-- When a sandbox was used last, apart from what goes on there right now.
CREATE VIEW last_uses AS
SELECT b.id,
    greatest(b.used_at, (SELECT max(active_at) FROM sessions s WHERE s.sandbox_id = b.id)) AS last_used_at
FROM sandboxes b;

-- Those that an agent waits for. The server ends them after a day and says why, see `background.rs`.
-- They count for an hour more, or their daemon could stop before that.
CREATE OR REPLACE VIEW awaited_commands AS
SELECT session_id, id FROM session_commands
WHERE NOT on_purpose AND since > now() - interval '25 hours';

-- All that keep their agent daemon and their sandbox running. Those on purpose do so for as long after
-- the last use as people can keep a sandbox running on that host. Once a daemon has stopped, its
-- commands have ended, and must not start it again.
CREATE VIEW kept_commands AS
SELECT session_id, id FROM awaited_commands
UNION ALL
SELECT c.session_id, c.id
FROM session_commands c JOIN sessions s ON s.id = c.session_id
    JOIN agents a ON a.id = s.agent_id
    JOIN last_uses u ON u.id = s.sandbox_id
    JOIN machines m ON m.id = s.machine_id JOIN hosts h ON h.id = m.host_id
WHERE on_purpose AND a.reported IS DISTINCT FROM 'stopped'
    AND last_used_at + make_interval(hours => h.most_awake_hours) > now();

-- As before, with those on purpose.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
    OR clone IS DISTINCT FROM 'failed'
        AND EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
        AND wanted <> 'deleted'
        AND (working OR helping OR behind
            OR EXISTS (SELECT 1 FROM kept_commands c WHERE c.session_id = s.id)
            OR waits_since IS NULL AND (active_at > now() - interval '15 minutes'
                OR wanted = 'running'
                    AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                        OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id)))));

-- The same.
CREATE OR REPLACE VIEW sandbox_uses AS
SELECT b.id, last_used_at,
    EXISTS (SELECT 1 FROM sessions s
        WHERE s.sandbox_id = b.id AND NOT lost AND clone IS DISTINCT FROM 'failed'
            AND (EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id
                    AND (answer IS NOT NULL OR asked_at > now() - interval '1 day'))
                OR EXISTS (SELECT 1 FROM kept_commands c WHERE c.session_id = s.id)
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
FROM sandboxes b JOIN last_uses u ON u.id = b.id;

-- What ended along with the agent, if `stopped_because` is about that. The most important first.
ALTER TABLE sessions ADD COLUMN ended_commands text[];

-- Two are new since 0060. 'connection': the agent's AI connection was disconnected, see 0066.
-- 'command': a command ran for too long.
ALTER TABLE sessions
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox', 'unanswered', 'silent', 'plan',
            'connection', 'command'));
