-- People can have several Claude plans in the same agent daemon. Each new one has a folder there
-- and an ID that the daemon knows. The one from before has neither, and stays as it is, so that
-- nobody has to sign in again. Workers before protocol 39 only know that kind.
ALTER TABLE ai_connections ADD COLUMN own_folder boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT ai_connections_own_folder_check
        CHECK (provider = 'claude-plan' OR NOT own_folder);
DROP INDEX ai_connections_claude;
CREATE UNIQUE INDEX ai_connections_claude ON ai_connections (agent_id)
    WHERE provider = 'claude-plan' AND NOT own_folder;

-- People name their Claude plans now, like everything else here, so names can't be the same any
-- more. All of them were called "Your Claude plan". That stays for whoever has only one. For
-- others, each gets the name of its host, within the 60 characters that a name can have. If a
-- name is taken already, there is a number after it.
DO $$
DECLARE
    plan record;
    wanted text;
    free text;
    number integer;
BEGIN
    FOR plan IN
        SELECT c.id, c.owner_id, c.name, h.name AS host,
            count(*) OVER (PARTITION BY c.owner_id) AS several
        FROM ai_connections c JOIN agents a ON a.id = agent_id JOIN hosts h ON h.id = host_id
        WHERE provider = 'claude-plan' ORDER BY c.owner_id, c.created_at, c.id
    LOOP
        wanted := CASE WHEN plan.several = 1 THEN plan.name
            ELSE plan.name || ' (' || rtrim(left(plan.host, 57 - length(plan.name))) || ')' END;
        free := wanted;
        number := 2;
        WHILE EXISTS (SELECT 1 FROM ai_connections
            WHERE owner_id = plan.owner_id AND id <> plan.id AND lower(name) = lower(free)
                -- These get another name themselves in a moment.
                AND NOT (plan.several > 1 AND provider = 'claude-plan' AND name = plan.name))
        LOOP
            free := left(wanted, 56) || ' ' || number;
            number := number + 1;
        END LOOP;
        UPDATE ai_connections SET name = free WHERE id = plan.id AND name <> free;
    END LOOP;
END $$;
DROP INDEX ai_connections_name;
CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name));

-- As before, but also says whether it has a folder.
CREATE OR REPLACE VIEW usable_plans AS
SELECT p.id, c.owner_id, agent_id, host_id, c.created_at, signed_in, signing_out, login,
    p.problem AS plan_problem,
    CASE WHEN limited_until > now() THEN limited_until END AS limited_until,
    NOT signing_out AND coalesce(signing_in_until > now(), false) AS signing_in,
    signing_in_until,
    (claude_ready OR provider <> 'claude-plan') AND a.reported IS NOT DISTINCT FROM 'running' AND login IS NOT NULL AS prepared,
    CASE WHEN claude_ready THEN 100 ELSE claude_percent END AS percent,
    claude_problem, CASE WHEN a.reported = 'failed' THEN a.problem ELSE '' END AS agent_problem,
    provider, c.name AS plan_name, limited, own_folder
FROM plans p JOIN ai_connections c ON c.id = p.id JOIN agents a ON a.id = agent_id
    JOIN hosts h ON h.id = host_id;
