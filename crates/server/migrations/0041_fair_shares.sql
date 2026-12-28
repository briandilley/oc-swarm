-- How many sandboxes may exist on a machine, running or not. NULL means no limit.
ALTER TABLE machines
    ADD COLUMN max_sandboxes integer CHECK (max_sandboxes >= 0),
    ADD CHECK (max_running <= max_sandboxes);

-- How many of them each person may have, and run at once. Everyone starts with this: room for
-- a separate sandbox for code that they don't trust, next to their personal one.
ALTER TABLE machines
    ADD COLUMN person_sandboxes integer NOT NULL DEFAULT 2, ADD COLUMN person_running integer NOT NULL DEFAULT 1,
    ADD CHECK (person_running BETWEEN 0 AND person_sandboxes);

-- How many agents may work at once in one sandbox. NULL means no limit, as before. New machines
-- start with a number.
ALTER TABLE machines ADD COLUMN sandbox_agents integer CHECK (sandbox_agents > 0);
ALTER TABLE machines ALTER COLUMN sandbox_agents SET DEFAULT 4;

-- People who may have more or less than that. It stays when they lose access.
CREATE TABLE machine_exceptions (
    machine_id uuid NOT NULL REFERENCES machines ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    sandboxes integer NOT NULL,
    running integer NOT NULL CHECK (running BETWEEN 0 AND sandboxes),
    PRIMARY KEY (machine_id, user_id)
);

CREATE INDEX machine_exceptions_user ON machine_exceptions (user_id);

-- Whoever has more by now may keep it, and run all of it as before.
INSERT INTO machine_exceptions
SELECT m.id, owner_id, greatest(count(*), person_sandboxes), greatest(count(*), person_running)
FROM sandboxes s JOIN machines m ON m.id = machine_id
WHERE wanted <> 'deleted'
GROUP BY m.id, owner_id
HAVING count(*) > least(person_sandboxes, person_running);

-- What the agent daemon of each person may use. `agents` has what each of them has by now.
ALTER TABLE hosts
    ADD COLUMN agent_cpu_millis integer NOT NULL DEFAULT 1000 CHECK (agent_cpu_millis > 0),
    ADD COLUMN agent_memory_mb integer NOT NULL DEFAULT 1024 CHECK (agent_memory_mb > 0);

-- A person may have more than one long-lived sandbox on a machine, as long as they can tell them
-- apart.
DROP INDEX sandboxes_personal;
CREATE UNIQUE INDEX sandboxes_personal ON sandboxes (machine_id, owner_id, lower(name))
    WHERE personal AND wanted <> 'deleted';

-- Made by a reset, so it takes the slot and the storage of the one before it.
ALTER TABLE sandboxes ADD COLUMN replaces boolean NOT NULL DEFAULT false;

-- Since when a session waits for a place on its machine, and for what. Its prompts are saved, and
-- it goes on by itself.
--
-- 'owner' and 'sandbox' belong to 0044, which existing servers may have run before this. Both have
-- to allow all reasons, or the last one would refuse those of the other.
ALTER TABLE sessions
    ADD COLUMN waits_since timestamptz,
    ADD COLUMN waits_for text CHECK (waits_for IN ('share', 'room', 'draining', 'agents')),
    ADD CHECK ((waits_since IS NULL) = (waits_for IS NULL)),
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox'));

CREATE INDEX sessions_waiting ON sessions (waits_since) WHERE waits_since IS NOT NULL;

-- As before, but a session that waits for a place doesn't need its agent daemon yet.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
    OR clone IS DISTINCT FROM 'failed'
        AND EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
        AND wanted <> 'deleted'
        AND (working OR helping OR behind
            OR waits_since IS NULL AND (active_at > now() - interval '15 minutes'
                OR wanted = 'running'
                    AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                        OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id)))));

-- Sessions with an agent that is at work or about to be. One that waits for its owner's answer
-- isn't.
CREATE VIEW busy_sessions AS
SELECT s.id, sandbox_id
FROM sessions s
WHERE NOT lost AND waits_since IS NULL AND clone IS DISTINCT FROM 'failed'
    AND (working OR helping OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))
    AND NOT EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL);
