-- Which program the agent daemons on each host should run. Each has its own, so that a new one can
-- go to a single host first. Missing means the one that came with its worker.
ALTER TABLE hosts
    ADD COLUMN wanted_program bytea REFERENCES agent_programs,
    -- The checksum of the one that came with its worker. Missing until it says so.
    ADD COLUMN own_program_sum bytea;

ALTER TABLE agents
    -- What the host was told to run for this person. It follows the host's once nobody's work gets
    -- lost. Missing means the one that came with the worker.
    ADD COLUMN wanted_program bytea REFERENCES agent_programs,
    -- Since when a running daemon has to change, until its host says how that went.
    ADD COLUMN changing_since timestamptz,
    -- Since when new prompts of idle sessions wait, so that the others can finish.
    ADD COLUMN held_since timestamptz,
    -- The last one that didn't work with this person's files, and why. It isn't tried again by itself.
    ADD COLUMN failed_program bytea,
    ADD COLUMN program_problem text NOT NULL DEFAULT '',
    -- Rises when an administrator has it try again.
    ADD COLUMN program_asked bigint NOT NULL DEFAULT 0;

-- What the agents on each host should run in the end, and whether that can start now. Missing also
-- if the same came with its worker.
CREATE VIEW host_targets AS
SELECT h.id, p.sha256 AS program, coalesce(p.sha256, own_program_sum) AS runs_then,
    p.sha256 IS NULL OR EXISTS (SELECT 1 FROM host_programs s
        WHERE s.host_id = h.id AND s.sha256 = p.sha256 AND state = 'ready') AS ready
FROM hosts h LEFT JOIN agent_programs p ON p.sha256 = h.wanted_program
    AND NOT only_own_program AND p.label->>'source' IS DISTINCT FROM own_program->>'source'
-- Until it has said what it has since it connected, nobody knows.
WHERE tells_programs;

-- What keeps the daemon of each person from changing. Almost the same keeps a sandbox awake.
CREATE VIEW agent_ties AS
SELECT a.id,
    -- Over in a while, so that others can wait for it. An agent that is silent for a day counts as
    -- done.
    logins_unchecked OR after_restore IS NOT NULL
        OR EXISTS (SELECT 1 FROM deleted_sessions d WHERE d.agent_id = a.id)
        OR EXISTS (SELECT 1 FROM sessions s WHERE s.agent_id = a.id AND NOT lost
            AND (stopping OR active_at > now() - interval '1 day'
                AND (behind OR (working OR helping
                        OR EXISTS (SELECT 1 FROM session_prompts p
                            WHERE p.session_id = s.id AND sent))
                    AND NOT EXISTS (
                        SELECT 1 FROM session_questions q WHERE q.session_id = s.id)))) AS works,
    -- These can take a day, and nobody should wait that long.
    EXISTS (SELECT 1 FROM sessions s WHERE s.agent_id = a.id AND NOT lost
            -- A new daemon wouldn't know what was asked.
            AND (EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id
                    AND (answer IS NOT NULL OR asked_at > now() - interval '1 day'))
                OR EXISTS (SELECT 1 FROM kept_commands c WHERE c.session_id = s.id)))
        OR EXISTS (SELECT 1 FROM ai_connections c JOIN plans USING (id)
            WHERE c.agent_id = a.id AND (signing_out OR signing_in_until > now())) AS waits
FROM agents a;

-- Daemons whose prompts wait, but never for longer than 10 minutes: 7 for others to finish, and 3 for
-- the change itself, which takes seconds. After that, whatever runs gets them.
CREATE VIEW held_agents AS
SELECT id,
    -- Otherwise only sessions that do nothing wait.
    coalesce(changing_since > now() - interval '3 minutes', false) AS changing
FROM agents
WHERE changing_since > now() - interval '3 minutes'
    OR held_since > now() - interval '7 minutes';
