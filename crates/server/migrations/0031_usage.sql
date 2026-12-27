-- What agents used, added up for each day. The numbers come from people's own agent daemons,
-- so nobody may be limited by them.

-- Where each day begins. The server sets this when it starts, from SWARM_TIME_ZONE.
ALTER TABLE installation ADD COLUMN time_zone text NOT NULL DEFAULT 'UTC';

CREATE TABLE usage (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- Missing once the session is deleted. Its numbers then join those of others.
    session_id uuid REFERENCES sessions ON DELETE CASCADE,
    day date NOT NULL,
    -- Of the AI connection, which can be gone since. Both are missing if nobody knows any more.
    connection_id uuid,
    provider text,
    -- Missing if nobody knows, or if a session used too many.
    model text,
    -- Answers, titles and summaries.
    answers bigint NOT NULL,
    -- Answers that ended early. What they used isn't known.
    unfinished bigint NOT NULL,
    input bigint NOT NULL,
    output bigint NOT NULL,
    reasoning bigint NOT NULL,
    cache_read bigint NOT NULL,
    cache_write bigint NOT NULL,
    -- An estimate in US dollars, with the prices of that day. Missing if none is known.
    cost double precision,
    -- Whether some of this has no known price, so the cost leaves it out.
    unpriced boolean NOT NULL,
    UNIQUE NULLS NOT DISTINCT (user_id, day, session_id, connection_id, provider, model)
);

CREATE INDEX usage_session ON usage (session_id);

CREATE TABLE usage_activity (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    session_id uuid REFERENCES sessions ON DELETE CASCADE,
    day date NOT NULL,
    -- In milliseconds. Working includes waiting.
    worked bigint NOT NULL DEFAULT 0,
    waited bigint NOT NULL DEFAULT 0,
    tools_ran bigint NOT NULL DEFAULT 0,
    tools_failed bigint NOT NULL DEFAULT 0,
    tools_refused bigint NOT NULL DEFAULT 0,
    UNIQUE NULLS NOT DISTINCT (user_id, day, session_id)
);

CREATE INDEX usage_activity_session ON usage_activity (session_id);

-- How far each log of an agent daemon is counted. A session has one, and so has each of its
-- subagents. These outlive the session until its host has deleted it too.
CREATE TABLE usage_counted (
    session_id uuid NOT NULL,
    agent_id uuid NOT NULL REFERENCES agents ON DELETE CASCADE,
    log text NOT NULL,
    number bigint NOT NULL,
    PRIMARY KEY (session_id, log)
);

CREATE INDEX usage_counted_agent ON usage_counted (agent_id);

-- What the daemon of a deleted session may still have to say, before it deletes its part.
ALTER TABLE deleted_sessions
    ADD COLUMN uncounted boolean NOT NULL DEFAULT false,
    -- When the session began. Missing for those from before this.
    ADD COLUMN began_at timestamptz,
    -- Starts over when its host connects. After some minutes, it goes without being counted.
    ADD COLUMN waits_since timestamptz NOT NULL DEFAULT now();

-- Since when the agent waits for its owner's answer.
ALTER TABLE sessions ADD COLUMN waiting_since timestamptz;
UPDATE sessions s SET waiting_since = now() WHERE EXISTS (
    SELECT 1 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL);

-- Adds a time to each day that it touches.
CREATE FUNCTION days_between(since timestamptz, until timestamptz)
RETURNS TABLE (day date, milliseconds bigint) LANGUAGE sql STABLE AS $$
    SELECT start::date, (extract(epoch FROM
        least(until, (start + interval '1 day') AT TIME ZONE time_zone)
        - greatest(since, start AT TIME ZONE time_zone)) * 1000)::bigint
    FROM installation, generate_series(date_trunc('day', since AT TIME ZONE time_zone),
        until AT TIME ZONE time_zone, interval '1 day') AS start
    WHERE until > since
$$;
