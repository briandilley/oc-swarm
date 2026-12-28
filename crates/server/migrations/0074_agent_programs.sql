-- Hosts get the program of their agent daemons from here, so that a new OpenCode doesn't need
-- someone at each of them. See ADR 0055.
CREATE TABLE agent_programs (
    -- Of the unpacked file.
    sha256 bytea PRIMARY KEY CHECK (length(sha256) = 32),
    -- What it says about itself in its first line, see `agent/label.mjs`.
    label jsonb NOT NULL,
    -- With gzip.
    packed bytea NOT NULL,
    size bigint NOT NULL CHECK (size > 0),
    -- Whether it came with this server, and since when. One of them at most.
    own boolean NOT NULL,
    own_since timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX agent_programs_own ON agent_programs (own) WHERE own;
-- Nothing makes it smaller.
ALTER TABLE agent_programs ALTER COLUMN packed SET STORAGE EXTERNAL;

-- How far each host is with a program that it should have.
CREATE TABLE host_programs (
    host_id uuid NOT NULL REFERENCES hosts ON DELETE CASCADE,
    sha256 bytea NOT NULL REFERENCES agent_programs ON DELETE CASCADE,
    state text NOT NULL CHECK (state IN ('waiting', 'fetching', 'checking', 'ready', 'failed')),
    percent integer NOT NULL CHECK (percent BETWEEN 0 AND 100),
    problem text NOT NULL,
    -- Rises when an administrator has it try again.
    asked bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (host_id, sha256)
);

ALTER TABLE hosts
    -- What its worker speaks. Missing until it connects.
    ADD COLUMN protocol integer,
    -- Whether it has said since then which programs it has.
    ADD COLUMN tells_programs boolean NOT NULL DEFAULT false,
    -- The label of the one that came with its worker. Missing if that has none.
    ADD COLUMN own_program jsonb,
    -- It takes no others.
    ADD COLUMN only_own_program boolean NOT NULL DEFAULT false;
-- The least that they must be. Hosts say it again as soon as they connect.
UPDATE hosts SET protocol = CASE WHEN agents_use_models THEN 38 WHEN tells_sessions THEN 35 END;

-- What the daemon runs, or ran last. Missing, or not one of ours, means the one that came with the
-- worker.
ALTER TABLE agents ADD COLUMN program bytea;

-- What the agent daemon of a person on a host knows. That can be more or less than its worker
-- does. Missing until the host connects.
CREATE FUNCTION daemon_protocol(host uuid, person uuid) RETURNS integer LANGUAGE sql STABLE AS $$
    SELECT coalesce((
        SELECT (label->>'protocol')::integer
        FROM agents a JOIN agent_programs p ON p.sha256 = a.program
        WHERE a.host_id = h.id AND a.owner_id = person), protocol)
    FROM hosts h WHERE h.id = host
$$;

-- As before: those that still have to say something, and can. That is `SESSIONS_SINCE`.
CREATE OR REPLACE VIEW unheard_agents AS
SELECT id FROM agents WHERE after_restore IS NOT NULL AND daemon_protocol(host_id, owner_id) >= 35;

-- These were about daemons, and are in the function now.
ALTER TABLE hosts DROP COLUMN tells_sessions, DROP COLUMN agents_use_models;
