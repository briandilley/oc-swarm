-- Whether people may use their own Claude plan on this host, which an administrator decides.
ALTER TABLE hosts
    ADD COLUMN claude_plans boolean NOT NULL DEFAULT false,
    -- What the host said last about Claude Code, which it only downloads for that.
    ADD COLUMN claude_ready boolean NOT NULL DEFAULT false,
    ADD COLUMN claude_problem text NOT NULL DEFAULT '';

-- A person's own Claude plan is an AI connection too, but a login instead of a key. Only
-- Claude Code in their agent daemon on one host has that login. It never comes here.
ALTER TABLE ai_connections
    ADD COLUMN agent_id uuid REFERENCES agents ON DELETE CASCADE,
    ALTER COLUMN api_key DROP NOT NULL,
    DROP CONSTRAINT ai_connections_provider_check,
    ADD CONSTRAINT ai_connections_provider_check CHECK (
        provider IN ('anthropic', 'openai', 'openrouter', 'compatible', 'claude-plan')),
    ADD CONSTRAINT ai_connections_plan_check CHECK (
        (provider = 'claude-plan') = (agent_id IS NOT NULL)
        AND (provider = 'claude-plan') = (api_key IS NULL));

CREATE UNIQUE INDEX ai_connections_agent ON ai_connections (agent_id);
-- One person can have a plan on several hosts, and doesn't name them.
DROP INDEX ai_connections_name;
CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name))
    WHERE agent_id IS NULL;

-- What the agent daemon said last about the plan.
CREATE TABLE claude_plans (
    id uuid PRIMARY KEY REFERENCES ai_connections ON DELETE CASCADE,
    signed_in boolean NOT NULL DEFAULT false,
    -- Whether Claude Code has any login, also one that isn't a plan or doesn't work any more.
    -- Missing while nobody knows. The daemon is only deleted if there certainly is none.
    login boolean,
    -- With an ID and a name for each.
    models jsonb NOT NULL DEFAULT '[]',
    limited_until timestamptz,
    -- Why it can't be used, in words to show its owner.
    problem text NOT NULL DEFAULT '',
    -- The daemon has to delete the login. Then all of this goes.
    signing_out boolean NOT NULL DEFAULT false,
    -- The daemon runs until then, so that its owner can sign in.
    signing_in_until timestamptz
);

-- As before, but signing in and out need the daemon too.
CREATE OR REPLACE VIEW active_agents AS
SELECT agent_id AS id FROM active_sessions UNION SELECT agent_id FROM deleted_sessions
UNION SELECT agent_id FROM ai_connections JOIN claude_plans USING (id)
WHERE signing_out OR signing_in_until > now();

-- Whether each plan can be used right now.
CREATE VIEW usable_plans AS
SELECT p.id, c.owner_id, agent_id, host_id, c.created_at, claude_plans AS allowed, signed_in,
    signing_out, p.problem AS plan_problem,
    CASE WHEN limited_until > now() THEN limited_until END AS limited_until
FROM claude_plans p JOIN ai_connections c ON c.id = p.id JOIN agents a ON a.id = agent_id
    JOIN hosts h ON h.id = host_id;
