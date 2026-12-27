-- People decide themselves where they use their Claude plans, without an administrator. The logins
-- on hosts where that was off are still there, and work again.
DROP VIEW usable_plans;
ALTER TABLE hosts
    DROP COLUMN claude_plans,
    -- How much of Claude Code has arrived, while the host downloads it.
    ADD COLUMN claude_percent smallint NOT NULL DEFAULT 0;

-- Each plan, and how far signing in to it is.
CREATE VIEW usable_plans AS
SELECT p.id, c.owner_id, agent_id, host_id, c.created_at, signed_in, signing_out, login,
    p.problem AS plan_problem,
    CASE WHEN limited_until > now() THEN limited_until END AS limited_until,
    NOT signing_out AND coalesce(signing_in_until > now(), false) AS signing_in,
    signing_in_until,
    claude_ready AND a.reported IS NOT DISTINCT FROM 'running' AND login IS NOT NULL AS prepared,
    CASE WHEN claude_ready THEN 100 ELSE claude_percent END AS percent,
    claude_problem, CASE WHEN a.reported = 'failed' THEN a.problem ELSE '' END AS agent_problem
FROM claude_plans p JOIN ai_connections c ON c.id = p.id JOIN agents a ON a.id = agent_id
    JOIN hosts h ON h.id = host_id;
