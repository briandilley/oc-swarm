-- People can have several plans in the same agent daemon, also of the same AI service. What is
-- saved about Claude plans stays as it is.
ALTER TABLE claude_plans RENAME TO plans;
ALTER INDEX claude_plans_pkey RENAME TO plans_pkey;

ALTER TABLE ai_connections
    DROP CONSTRAINT ai_connections_provider_check,
    ADD CONSTRAINT ai_connections_provider_check CHECK (
        provider IN ('anthropic', 'openai', 'openrouter', 'compatible', 'claude-plan',
            'chatgpt-plan')),
    DROP CONSTRAINT ai_connections_plan_check,
    ADD CONSTRAINT ai_connections_plan_check CHECK (
        (provider IN ('claude-plan', 'chatgpt-plan')) = (agent_id IS NOT NULL)
        AND (provider IN ('claude-plan', 'chatgpt-plan')) = (api_key IS NULL));

DROP INDEX ai_connections_agent;
CREATE INDEX ai_connections_agent ON ai_connections (agent_id);
-- A daemon has only one Claude Code, and that has only one login.
CREATE UNIQUE INDEX ai_connections_claude ON ai_connections (agent_id)
    WHERE provider = 'claude-plan';
-- People name all others themselves, to tell them apart.
DROP INDEX ai_connections_name;
CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name))
    WHERE provider <> 'claude-plan';

-- A ChatGPT plan reached a limit and hasn't answered since. OpenAI doesn't say until when, so only
-- the next answer shows that it is over. This never keeps anyone from asking.
ALTER TABLE plans ADD COLUMN limited boolean NOT NULL DEFAULT false;

-- Logins that are deleted here, but of which OpenAI didn't confirm that they ended. Their owner
-- hears of each until they say that they took care of it.
CREATE TABLE unconfirmed_sign_outs (
    -- Of the plan that was there.
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL,
    at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX unconfirmed_sign_outs_owner ON unconfirmed_sign_outs (owner_id);

-- As before, but also says of which service each plan is, and its name. Only Claude's needs a
-- program.
CREATE OR REPLACE VIEW usable_plans AS
SELECT p.id, c.owner_id, agent_id, host_id, c.created_at, signed_in, signing_out, login,
    p.problem AS plan_problem,
    CASE WHEN limited_until > now() THEN limited_until END AS limited_until,
    NOT signing_out AND coalesce(signing_in_until > now(), false) AS signing_in,
    signing_in_until,
    (claude_ready OR provider <> 'claude-plan') AND a.reported IS NOT DISTINCT FROM 'running' AND login IS NOT NULL AS prepared,
    CASE WHEN claude_ready THEN 100 ELSE claude_percent END AS percent,
    claude_problem, CASE WHEN a.reported = 'failed' THEN a.problem ELSE '' END AS agent_problem,
    provider, c.name AS plan_name, limited
FROM plans p JOIN ai_connections c ON c.id = p.id JOIN agents a ON a.id = agent_id
    JOIN hosts h ON h.id = host_id;
