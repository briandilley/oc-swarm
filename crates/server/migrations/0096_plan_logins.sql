-- A plan can have a login on each computer. What people see and name stays in `ai_connections`. What
-- the agent daemon of each host has for it is a login, with an ID of its own that the daemon knows.
-- Those from before keep theirs, which is also the ID of their plan, so nothing moves in any daemon
-- and nobody has to sign in again. This joins no plans, because nobody knows which are the same account.
ALTER TABLE plans RENAME TO plan_logins;
ALTER INDEX plans_pkey RENAME TO plan_logins_pkey;
ALTER TABLE plan_logins
    DROP CONSTRAINT claude_plans_id_fkey,
    ADD COLUMN plan_id uuid REFERENCES ai_connections ON DELETE CASCADE,
    ADD COLUMN agent_id uuid REFERENCES agents ON DELETE CASCADE,
    -- Only false for the Claude login from before people could have several. The daemon knows that
    -- one without an ID.
    ADD COLUMN own_folder boolean NOT NULL DEFAULT true,
    -- Nobody could tell whether it is for the same account as the plan's other logins, and the
    -- person hasn't said so yet.
    ADD COLUMN unsure boolean NOT NULL DEFAULT false,
    -- Someone began to sign in, and nobody knows yet that they did.
    ADD COLUMN new_sign_in boolean NOT NULL DEFAULT false,
    -- Its daemon runs until then, to say whose account it has.
    ADD COLUMN awake_until timestamptz;
UPDATE plan_logins l SET plan_id = c.id, agent_id = c.agent_id,
    own_folder = c.own_folder OR provider <> 'claude-plan'
FROM ai_connections c WHERE c.id = l.id;
ALTER TABLE plan_logins
    ALTER COLUMN plan_id SET NOT NULL,
    ALTER COLUMN agent_id SET NOT NULL,
    ADD CONSTRAINT plan_logins_place UNIQUE (plan_id, agent_id);
CREATE INDEX plan_logins_agent ON plan_logins (agent_id);
CREATE UNIQUE INDEX plan_logins_without_folder ON plan_logins (agent_id) WHERE NOT own_folder;

-- Each login, and whether it can be used right now. It has no column that is just called "id", so
-- that nobody takes a login for its plan.
DROP VIEW usable_plans;
CREATE VIEW usable_plans AS
SELECT l.id AS login_id, plan_id, c.owner_id, l.agent_id, host_id, signed_in, signing_out, login,
    l.problem AS plan_problem,
    CASE WHEN limited_until > now() THEN limited_until END AS limited_until,
    NOT signing_out AND coalesce(signing_in_until > now(), false) AS signing_in,
    signing_in_until,
    (claude_ready OR provider <> 'claude-plan') AND a.reported IS NOT DISTINCT FROM 'running' AND login IS NOT NULL AS prepared,
    CASE WHEN claude_ready THEN 100 ELSE claude_percent END AS percent,
    claude_problem, CASE WHEN a.reported = 'failed' THEN a.problem ELSE '' END AS agent_problem,
    provider, c.name AS plan_name, limited, l.own_folder,
    -- Whether someone ever signed in to it, also if it ended since.
    l.signed_in OR coalesce(l.login, false) OR l.models <> '[]' AS used,
    l.unsure AND l.signed_in AND NOT l.signing_out AND EXISTS (SELECT 1 FROM plan_logins o
        WHERE o.plan_id = l.plan_id AND o.id <> l.id AND NOT o.signing_out
            AND (o.signed_in OR coalesce(o.login, false) OR o.models <> '[]')) AS unsure
FROM plan_logins l JOIN ai_connections c ON c.id = plan_id JOIN agents a ON a.id = l.agent_id
    JOIN hosts h ON h.id = host_id;

-- As before.
CREATE OR REPLACE VIEW active_agents AS
SELECT agent_id AS id FROM active_sessions UNION SELECT agent_id FROM deleted_sessions
UNION SELECT agent_id FROM plan_logins WHERE signing_out OR signing_in_until > now()
    OR awake_until > now()
UNION SELECT id FROM agents WHERE logins_unchecked
UNION SELECT id FROM unheard_agents;

CREATE OR REPLACE VIEW agent_ties AS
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
        OR EXISTS (SELECT 1 FROM plan_logins l
            WHERE l.agent_id = a.id AND (signing_out OR signing_in_until > now())) AS waits
FROM agents a;

-- An AI connection doesn't belong to a host any more.
ALTER TABLE ai_connections
    DROP CONSTRAINT ai_connections_plan_check,
    DROP CONSTRAINT ai_connections_own_folder_check,
    DROP COLUMN agent_id,
    DROP COLUMN own_folder,
    ADD CONSTRAINT ai_connections_key_check CHECK (
        CASE WHEN provider IN ('claude-plan', 'chatgpt-plan', 'shared') THEN api_key IS NULL
            ELSE api_key IS NOT NULL OR provider = 'compatible' END);

-- Which plan a login had that is gone. An agent daemon can still tell what was used with it.
CREATE TABLE former_logins (
    id uuid PRIMARY KEY,
    -- Only that daemon can tell this, and everything with its owner goes along with it.
    agent_id uuid NOT NULL REFERENCES agents ON DELETE CASCADE,
    -- It may be gone.
    plan_id uuid NOT NULL,
    provider text NOT NULL
);
CREATE INDEX former_logins_agent ON former_logins (agent_id);

-- Without another login that someone signed in to, there is nothing to compare any more. Whoever signs
-- in next is asked about that one.
CREATE FUNCTION settle_plan(plan uuid) RETURNS void LANGUAGE sql AS $$
    UPDATE plan_logins l SET unsure = false WHERE plan_id = plan AND unsure AND NOT EXISTS (
        SELECT 1 FROM usable_plans o
        WHERE o.plan_id = plan AND o.login_id <> l.id AND o.used AND NOT o.signing_out)
$$;

-- Nothing on a host goes on with a plan after its login there is gone. The plan goes with its last
-- login, however that ends: also along with its host.
CREATE FUNCTION leave_plan() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- If two logins of a plan go at the same time, the second one waits here, and then sees that
    -- it is the last.
    PERFORM 1 FROM ai_connections WHERE id = OLD.plan_id FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    INSERT INTO former_logins (id, agent_id, plan_id, provider)
    SELECT OLD.id, a.id, c.id, provider FROM ai_connections c JOIN agents a ON a.id = OLD.agent_id
    WHERE c.id = OLD.plan_id
    -- After a restore, it may have gone before.
    ON CONFLICT (id) DO UPDATE SET agent_id = excluded.agent_id, plan_id = excluded.plan_id;
    -- Without a host, a session has no login either.
    DELETE FROM next_models n USING sessions s
    WHERE s.id = session_id AND n.ai_connection_id = OLD.plan_id
        AND (s.agent_id = OLD.agent_id OR s.agent_id IS NULL);
    UPDATE sessions SET ai_connection_id = NULL
    WHERE ai_connection_id = OLD.plan_id AND (agent_id = OLD.agent_id OR agent_id IS NULL);
    DELETE FROM ai_connections c WHERE id = OLD.plan_id
        AND NOT EXISTS (SELECT 1 FROM plan_logins l WHERE l.plan_id = c.id);
    PERFORM settle_plan(OLD.plan_id);
    RETURN NULL;
END $$;
CREATE TRIGGER leave_plan AFTER DELETE ON plan_logins
    FOR EACH ROW EXECUTE FUNCTION leave_plan();
